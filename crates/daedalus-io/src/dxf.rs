use crate::weld::Welder;
use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{Context, Definition, Instance, Layer, Scene, Xform, LAYER0};
use daedalus_core::units::Units;
use daedalus_core::Mesh;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

/// DXF, ASCII or binary. Reads `3DFACE`, polyface meshes, `LINE`, `ARC`, `CIRCLE`, `LWPOLYLINE` and `POLYLINE` (2D and 3D,
/// with bulges), and `BLOCK`s placed by `INSERT` (with scale and rotation) as components; the `$INSUNITS` header gives the
/// units. Arcs and circles are drawn as straight segments, which `daedalus_core::curve` takes for one arc or circle again.
/// Every entity goes on the layer it names (the scene's layers; `0`, or `Layer0` in any case, is Layer0), and an `INSERT` too;
/// a layer the LAYER table freezes or switches off (negative colour) comes in switched off. Every other entity is named in
/// [`Read::skipped`]. Writes `3DFACE` entities, each on its face's layer, and loose lines as `LINE`s (see [`write`]).
pub struct Dxf;

/// What [`read`] makes of a DXF file.
pub struct Read {
    pub scene: Scene,
    /// The drawing units the file names (`$INSUNITS`) when Daedalus shows them: inches, feet, millimetres, centimetres, metres.
    pub units: Option<Units>,
    /// What is in the file but was not read, with how many ("3 SPLINE"); empty when all was.
    pub skipped: Vec<String>,
    /// What was noted on the way; none now (layers are kept as layers).
    pub notes: Vec<String>,
}

type Pairs = Vec<(i32, String)>;

const BINARY_SENTINEL: &[u8] = b"AutoCAD Binary DXF";

/// The (group code, value) pairs of an ASCII file.
fn ascii_pairs(bytes: &[u8]) -> Pairs {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let mut out = Vec::new();
    while let (Some(c), Some(v)) = (lines.next(), lines.next()) {
        if let Ok(code) = c.trim().parse::<i32>() {
            out.push((code, v.trim().to_string()));
        }
    }
    out
}

/// The (group code, value) pairs of a binary file: a code (one byte, or 255 and two more, up to R12; always two bytes from
/// R13 on), then a value whose type the code gives: text ending in a zero byte, a 64-bit float, a 16, 32 or 64-bit integer,
/// a flag byte, or a counted chunk of bytes.
fn binary_pairs(bytes: &[u8]) -> Result<Pairs, IoError> {
    let cut = || IoError::Parse("binary DXF ends in the middle of a value".into());
    let mut at = BINARY_SENTINEL.len();
    while bytes.get(at).is_some_and(|&b| b != 0) {
        at += 1; // the rest of the sentinel line (CR LF, then Ctrl-Z)
    }
    at += 1;
    // the file starts with code 0 (SECTION): one zero byte and then the text up to R12, two zero bytes from R13 on
    let wide = bytes.get(at..at + 2) == Some(&[0, 0]);
    let mut out = Vec::new();
    while at < bytes.len() {
        let mut code = bytes[at] as i32;
        at += 1;
        if wide {
            let b = *bytes.get(at).ok_or_else(cut)?;
            code = u16::from_le_bytes([bytes[at - 1], b]) as i32;
            at += 1;
        } else if code == 255 {
            let b = bytes.get(at..at + 2).ok_or_else(cut)?;
            code = u16::from_le_bytes([b[0], b[1]]) as i32;
            at += 2;
        }
        let mut take = |n: usize| -> Result<&[u8], IoError> {
            let b = bytes.get(at..at + n).ok_or_else(cut)?;
            at += n;
            Ok(b)
        };
        let value = match code {
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => f64::from_le_bytes(take(8)?.try_into().unwrap()).to_string(),
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => {
                i16::from_le_bytes(take(2)?.try_into().unwrap()).to_string()
            }
            90..=99 | 420..=429 | 440..=459 | 1071 => i32::from_le_bytes(take(4)?.try_into().unwrap()).to_string(),
            160..=169 => i64::from_le_bytes(take(8)?.try_into().unwrap()).to_string(),
            290..=299 => take(1)?[0].to_string(),
            310..=319 => {
                let n = take(1)?[0] as usize;
                take(n)?;
                continue;
            }
            _ => {
                let rest = &bytes[at..];
                let n = rest.iter().position(|&b| b == 0).ok_or_else(cut)?;
                let text = String::from_utf8_lossy(&rest[..n]).trim().to_string();
                at += n + 1;
                text
            }
        };
        out.push((code, value));
    }
    Ok(out)
}

/// One entity: its name and its group codes.
struct Ent {
    name: String,
    data: Pairs,
}

impl Ent {
    fn f(&self, code: i32) -> Option<f64> {
        self.data.iter().find(|d| d.0 == code).and_then(|d| d.1.parse().ok())
    }

    fn or(&self, code: i32, default: f64) -> f64 {
        self.f(code).unwrap_or(default)
    }

    fn s(&self, code: i32) -> Option<&str> {
        self.data.iter().find(|d| d.0 == code).map(|d| d.1.as_str())
    }

    fn flags(&self) -> i32 {
        self.or(70, 0.0) as i32
    }

    /// The point at group codes `c`, `c + 10`, `c + 20`.
    fn point(&self, c: i32) -> [f64; 3] {
        [self.or(c, 0.0), self.or(c + 10, 0.0), self.or(c + 20, 0.0)]
    }

    /// The extrusion direction (210, 220, 230), `[0, 0, 1]` unless given.
    fn normal(&self) -> [f64; 3] {
        [self.or(210, 0.0), self.or(220, 0.0), self.or(230, 1.0)]
    }
}

struct Block {
    base: [f64; 3],
    ents: Vec<Ent>,
}

struct File {
    insunits: i32,
    /// The layers the LAYER table switches off (frozen, or with a negative colour), by lower-case name.
    off: HashSet<String>,
    model: Vec<Ent>,
    blocks: HashMap<String, Block>,
}

/// Sorts a file's pairs into the `$INSUNITS` header, the LAYER table's switched-off layers, the BLOCKS and the ENTITIES.
fn sections(pairs: Pairs) -> File {
    let mut file = File { insunits: 0, off: HashSet::new(), model: Vec::new(), blocks: HashMap::new() };
    let mut section = String::new();
    let mut open: Option<String> = None; // the block being read
    let mut i = 0;
    while i < pairs.len() {
        let (code, val) = &pairs[i];
        i += 1;
        if *code == 0 && val == "SECTION" {
            section = pairs.get(i).filter(|p| p.0 == 2).map(|p| p.1.clone()).unwrap_or_default();
            continue;
        }
        if *code == 0 && val == "ENDSEC" {
            section.clear();
            continue;
        }
        if section == "HEADER" {
            if *code == 9 && val == "$INSUNITS" {
                file.insunits = pairs.get(i).and_then(|p| p.1.parse().ok()).unwrap_or(0);
            }
            continue;
        }
        if section == "TABLES" {
            // a layer table entry: frozen (bit 1 of the flags) or off (the colour is negative) is a layer off in the model
            if *code == 0 && val == "LAYER" {
                let end = pairs[i..].iter().position(|p| p.0 == 0).map_or(pairs.len(), |n| i + n);
                let entry = Ent { name: val.clone(), data: pairs[i..end].to_vec() };
                i = end;
                if let Some(name) = entry.s(2).map(str::trim) {
                    if entry.flags() & 1 != 0 || entry.or(62, 0.0) < 0.0 {
                        file.off.insert(name.to_lowercase());
                    }
                }
            }
            continue;
        }
        if section != "ENTITIES" && section != "BLOCKS" {
            continue;
        }
        if *code != 0 {
            continue;
        }
        // an entity: its codes run to the next 0
        let end = pairs[i..].iter().position(|p| p.0 == 0).map_or(pairs.len(), |n| i + n);
        let ent = Ent { name: val.clone(), data: pairs[i..end].to_vec() };
        i = end;
        if section == "ENTITIES" {
            file.model.push(ent);
        } else if ent.name == "BLOCK" {
            let name = ent.s(2).unwrap_or_default().to_string();
            file.blocks.insert(name.clone(), Block { base: ent.point(10), ents: Vec::new() });
            open = Some(name);
        } else if ent.name == "ENDBLK" {
            open = None;
        } else if let Some(b) = open.as_ref().and_then(|n| file.blocks.get_mut(n)) {
            b.ents.push(ent);
        }
    }
    file
}

/// Metres in one drawing unit, by `$INSUNITS` (0: unitless, taken as metres as Daedalus writes DXF).
fn unit_metres(code: i32) -> f64 {
    match code {
        1 => 0.0254,
        2 => 0.3048,
        3 => 1609.344,
        4 => 0.001,
        5 => 0.01,
        7 => 1000.0,
        8 => 2.54e-8,
        9 => 2.54e-5,
        10 => 0.9144,
        11 => 1e-10,
        12 => 1e-9,
        13 => 1e-6,
        14 => 0.1,
        15 => 10.0,
        16 => 100.0,
        17 => 1e9,
        18 => 1.495_978_707e11,
        19 => 9.4607e15,
        20 => 3.0857e16,
        _ => 1.0,
    }
}

fn shown_units(code: i32) -> Option<Units> {
    match code {
        1 => Some(Units::Inches),
        2 => Some(Units::FeetInches),
        4 => Some(Units::Millimetres),
        5 => Some(Units::Centimetres),
        6 => Some(Units::Metres),
        _ => None,
    }
}

/// An entity's own coordinate system (OCS), from its extrusion direction, by the DXF "arbitrary axis" rule.
struct Ocs([[f64; 3]; 3]);

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l > 0.0 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        [0.0, 0.0, 1.0]
    }
}

impl Ocs {
    const WORLD: Ocs = Ocs([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    fn of(normal: [f64; 3]) -> Ocs {
        let az = unit(normal);
        let ax = if az[0].abs() < 1.0 / 64.0 && az[1].abs() < 1.0 / 64.0 {
            unit(cross([0.0, 1.0, 0.0], az))
        } else {
            unit(cross([0.0, 0.0, 1.0], az))
        };
        Ocs([ax, cross(az, ax), az])
    }

    fn world(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        [0, 1, 2].map(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2])
    }
}

/// Segments in a full circle: 7.5 degrees each, and at least three to an arc, so a drawn arc is one arc again.
const CIRCLE_SEGMENTS: f64 = 48.0;

/// How deep blocks may be placed inside blocks (INSERTs in a BLOCK): a file nested deeper is refused, as reading it would
/// run out of stack.
const MAX_BLOCK_DEPTH: usize = 64;

/// Points along an arc from angle `a0` turning `sweep` (radians, either way, at most one whole turn) round `centre`, ends
/// included.
fn arc_points(centre: [f64; 3], r: f64, a0: f64, sweep: f64) -> Vec<[f64; 3]> {
    // more than a whole turn (or not a number) would ask for any number of points: never more than a circle's
    let turn = sweep.abs().min(std::f64::consts::TAU);
    let n = ((turn / (std::f64::consts::TAU / CIRCLE_SEGMENTS)).ceil() as usize).max(3);
    (0..=n)
        .map(|k| {
            let a = a0 + sweep * k as f64 / n as f64;
            [centre[0] + r * a.cos(), centre[1] + r * a.sin(), centre[2]]
        })
        .collect()
}

/// A polyline segment from `p` to `q` with a DXF bulge (tan of a quarter of the arc's angle; 0 is straight): its points.
fn bulge_points(p: [f64; 3], q: [f64; 3], bulge: f64) -> Vec<[f64; 3]> {
    let chord = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt();
    if bulge == 0.0 || chord == 0.0 {
        return vec![p, q];
    }
    let left = [-(q[1] - p[1]) / chord, (q[0] - p[0]) / chord];
    let off = chord / 2.0 * (1.0 - bulge * bulge) / (2.0 * bulge);
    let centre = [(p[0] + q[0]) / 2.0 + left[0] * off, (p[1] + q[1]) / 2.0 + left[1] * off, p[2]];
    let r = ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2)).sqrt();
    let a0 = (p[1] - centre[1]).atan2(p[0] - centre[0]);
    let mut pts = arc_points(centre, r, a0, 4.0 * bulge.atan());
    let last = pts.len() - 1;
    pts[0] = p;
    pts[last] = q;
    pts
}

/// Reads blocks and entities into a scene.
struct Builder<'a> {
    blocks: &'a HashMap<String, Block>,
    /// A block's definition once built; `None` while it is being built (an INSERT of it inside itself).
    built: HashMap<String, Option<usize>>,
    defs: Vec<Definition>,
    skipped: BTreeMap<String, usize>,
    /// The layers met besides "0", in the order met: layer `i + 1` of the scene.
    layers: Vec<String>,
    /// How many blocks are being built inside one another now.
    depth: usize,
}

impl<'a> Builder<'a> {
    fn skip(&mut self, what: String) {
        *self.skipped.entry(what).or_default() += 1;
    }

    /// The scene's layer for the layer an entity names (group code 8): "0" (or none), or "Layer0" in any case, is the model's
    /// own Layer0, any other name a layer of its own, made when first met. DXF takes the case of layer names as no difference.
    fn layer_of(&mut self, e: &Ent) -> u16 {
        let Some(name) = e.s(8).map(str::trim).filter(|n| !n.is_empty() && *n != "0" && !n.eq_ignore_ascii_case(LAYER0)) else {
            return 0;
        };
        if let Some(i) = self.layers.iter().position(|l| l.eq_ignore_ascii_case(name)) {
            return (i + 1) as u16;
        }
        if self.layers.len() >= u16::MAX as usize - 1 {
            return 0;
        }
        self.layers.push(name.to_string());
        self.layers.len() as u16
    }

    fn context(&mut self, ents: &[Ent]) -> Result<Context, IoError> {
        let mut mesh = Mesh::new();
        let mut w = Welder::default();
        let mut instances = Vec::new();
        let mut i = 0;
        while i < ents.len() {
            let e = &ents[i];
            i += 1;
            // a POLYLINE's vertices follow it, to its SEQEND
            let mut verts: &[Ent] = &[];
            if e.name == "POLYLINE" {
                let n = ents[i..].iter().take_while(|v| v.name == "VERTEX").count();
                verts = &ents[i..i + n];
                i += n;
                if ents.get(i).is_some_and(|s| s.name == "SEQEND") {
                    i += 1;
                }
            }
            if matches!(e.name.as_str(), "VERTEX" | "SEQEND") {
                continue;
            }
            if e.or(67, 0.0) == 1.0 {
                self.skip(format!("{} in paper space", e.name));
                continue;
            }
            let layer = self.layer_of(e);
            let (faces_before, lines_before) = (mesh.faces.len(), mesh.lines.len());
            match e.name.as_str() {
                "3DFACE" => face(&mut mesh, &mut w, e),
                "LINE" => {
                    let (a, b) = (w.vertex(&mut mesh, e.point(10)), w.vertex(&mut mesh, e.point(11)));
                    add_line(&mut mesh, a, b);
                }
                "CIRCLE" | "ARC" => {
                    let (c, r) = (e.point(10), e.or(40, 0.0));
                    let (a0, sweep) = if e.name == "CIRCLE" {
                        (0.0, std::f64::consts::TAU)
                    } else {
                        let (a0, a1) = (e.or(50, 0.0).to_radians(), e.or(51, 360.0).to_radians());
                        if !a0.is_finite() || !a1.is_finite() {
                            self.skip("ARC with an angle that is not a finite number".into());
                            continue;
                        }
                        // any number of whole turns either way is the same angle: counter-clockwise from the start to the
                        // end, less than a turn (the same angle twice is a whole circle)
                        let (a0, mut a1) = (a0.rem_euclid(std::f64::consts::TAU), a1.rem_euclid(std::f64::consts::TAU));
                        if a1 <= a0 {
                            a1 += std::f64::consts::TAU;
                        }
                        (a0, a1 - a0)
                    };
                    let mut pts = arc_points(c, r, a0, sweep);
                    if e.name == "CIRCLE" {
                        pts.pop(); // the last point is the first
                    }
                    let ocs = Ocs::of(e.normal());
                    let ids: Vec<u32> = pts.iter().map(|&p| w.vertex(&mut mesh, ocs.world(p))).collect();
                    chain(&mut mesh, &ids, e.name == "CIRCLE");
                }
                "LWPOLYLINE" => {
                    let z = e.or(38, 0.0);
                    let mut pts: Vec<([f64; 3], f64)> = Vec::new();
                    for &(code, ref v) in &e.data {
                        match code {
                            10 => pts.push(([v.parse().unwrap_or(0.0), 0.0, z], 0.0)),
                            20 => {
                                if let Some(p) = pts.last_mut() {
                                    p.0[1] = v.parse().unwrap_or(0.0);
                                }
                            }
                            42 => {
                                if let Some(p) = pts.last_mut() {
                                    p.1 = v.parse().unwrap_or(0.0);
                                }
                            }
                            _ => {}
                        }
                    }
                    trace(&mut mesh, &mut w, &pts, e.flags() & 1 != 0, &Ocs::of(e.normal()));
                }
                "POLYLINE" => {
                    let flags = e.flags();
                    if flags & 64 != 0 {
                        polyface(&mut mesh, &mut w, verts);
                    } else if flags & 16 != 0 {
                        self.skip("POLYLINE (polygon mesh)".into());
                    } else {
                        let three_d = flags & 8 != 0;
                        let elevation = e.or(30, 0.0);
                        let pts: Vec<([f64; 3], f64)> = verts
                            .iter()
                            .filter(|v| v.flags() & 16 == 0) // spline frame control points
                            .map(|v| {
                                let mut p = v.point(10);
                                if !three_d && v.f(30).is_none() {
                                    p[2] = elevation;
                                }
                                (p, v.or(42, 0.0))
                            })
                            .collect();
                        let ocs = if three_d { Ocs::WORLD } else { Ocs::of(e.normal()) };
                        trace(&mut mesh, &mut w, &pts, flags & 1 != 0, &ocs);
                    }
                }
                "INSERT" => {
                    if let Some(inst) = self.insert(e)? {
                        instances.push(Instance { layer, ..inst });
                    }
                }
                other => self.skip(other.to_string()),
            }
            put_on_layer(&mut mesh, faces_before, lines_before, layer);
        }
        Ok(Context { mesh, instances })
    }

    /// An INSERT: its block's definition (built the first time it is needed) placed with the insertion point, scale and
    /// rotation. A block that places itself, or one that is missing, is named in the skipped list; blocks nested deeper than
    /// [`MAX_BLOCK_DEPTH`] refuse the file.
    fn insert(&mut self, e: &Ent) -> Result<Option<Instance>, IoError> {
        let name = e.s(2).unwrap_or_default().to_string();
        if e.f(70).is_some_and(|c| c > 1.0) || e.f(71).is_some_and(|r| r > 1.0) {
            self.skip("MINSERT (an array of a block)".into());
            return Ok(None);
        }
        let blocks: &'a HashMap<String, Block> = self.blocks;
        let Some(block) = blocks.get(&name) else {
            self.skip(format!("INSERT of the missing block {name}"));
            return Ok(None);
        };
        let def = match self.built.get(&name) {
            Some(Some(d)) => *d,
            Some(None) => {
                self.skip(format!("INSERT of block {name} inside itself"));
                return Ok(None);
            }
            None => {
                if self.depth >= MAX_BLOCK_DEPTH {
                    return Err(IoError::Parse(format!("DXF blocks are placed inside each other more than {MAX_BLOCK_DEPTH} deep")));
                }
                self.built.insert(name.clone(), None);
                self.depth += 1;
                let ctx = self.context(&block.ents);
                self.depth -= 1;
                let ctx = ctx?;
                self.defs.push(Definition {
                    name: name.clone(),
                    component: true,
                    glue: false,
                    cut: false,
                    attributes: Vec::new(),
                    part: None,
                    ctx,
                });
                let d = self.defs.len() - 1;
                self.built.insert(name, Some(d));
                d
            }
        };
        let (sx, sy, sz) = (e.or(41, 1.0), e.or(42, 1.0), e.or(43, 1.0));
        let (sin, cos) = e.or(50, 0.0).to_radians().sin_cos();
        let ocs = Ocs::of(e.normal());
        let base = block.base;
        // p' = OCS * (Rz * S * (p - base) + insertion)
        let to = Xform::from_fn(|p| {
            let q = [(p[0] - base[0]) * sx, (p[1] - base[1]) * sy, (p[2] - base[2]) * sz];
            let r = [q[0] * cos - q[1] * sin, q[0] * sin + q[1] * cos, q[2]];
            let ins = e.point(10);
            ocs.world([r[0] + ins[0], r[1] + ins[1], r[2] + ins[2]])
        });
        Ok(Some(Instance { def, xf: to, hidden: false, layer: 0 }))
    }
}

/// Puts what an entity just added (the faces after `faces`, the lines after `lines`) on `layer`, with the edges of those faces
/// that no earlier entity put on a layer.
fn put_on_layer(mesh: &mut Mesh, faces: usize, lines: usize, layer: u16) {
    if layer == 0 {
        return;
    }
    for f in faces..mesh.faces.len() {
        mesh.set_layer(f, layer);
        let ring = mesh.faces[f].clone();
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            if mesh.edge_layer(a, b) == 0 {
                mesh.set_edge_layer(a, b, layer);
            }
        }
    }
    for i in lines..mesh.lines.len() {
        let [a, b] = mesh.lines[i];
        mesh.set_edge_layer(a, b, layer);
    }
}

fn add_line(mesh: &mut Mesh, a: u32, b: u32) {
    if a != b {
        mesh.lines.push([a, b]);
    }
}

/// Loose lines joining the vertices in order (and the last to the first when `closed`).
fn chain(mesh: &mut Mesh, ids: &[u32], closed: bool) {
    for k in 1..ids.len() {
        add_line(mesh, ids[k - 1], ids[k]);
    }
    if closed && ids.len() > 2 {
        add_line(mesh, ids[ids.len() - 1], ids[0]);
    }
}

/// A polyline's segments as loose lines: straight, or arcs where a vertex has a bulge. Points are in the entity's own system.
fn trace(mesh: &mut Mesh, w: &mut Welder, pts: &[([f64; 3], f64)], closed: bool, ocs: &Ocs) {
    let segments = if closed { pts.len() } else { pts.len().saturating_sub(1) };
    for k in 0..segments {
        let (p, bulge) = pts[k];
        let q = pts[(k + 1) % pts.len()].0;
        let ids: Vec<u32> = bulge_points(p, q, bulge).into_iter().map(|c| w.vertex(mesh, ocs.world(c))).collect();
        chain(mesh, &ids, false);
    }
}

fn face(mesh: &mut Mesh, w: &mut Welder, e: &Ent) {
    let mut idx: Vec<u32> = Vec::new();
    for k in 0..4 {
        let i = w.vertex(mesh, [e.or(10 + k, 0.0), e.or(20 + k, 0.0), e.or(30 + k, 0.0)]);
        if idx.last() != Some(&i) {
            idx.push(i);
        }
    }
    if idx.len() > 1 && idx.first() == idx.last() {
        idx.pop();
    }
    if idx.len() >= 3 {
        mesh.add_face(idx);
    }
}

/// A polyface mesh: vertex records, then face records that number them from 1 (a negative number marks an invisible edge;
/// the vertex is still used).
fn polyface(mesh: &mut Mesh, w: &mut Welder, verts: &[Ent]) {
    let mut points = Vec::new();
    let mut faces: Vec<Vec<i32>> = Vec::new();
    for v in verts {
        let flags = v.flags();
        if flags & 128 != 0 && flags & 64 == 0 {
            let f: Vec<i32> =
                v.data.iter().filter(|d| (71..=74).contains(&d.0)).filter_map(|d| d.1.parse().ok()).filter(|&i| i != 0).collect();
            faces.push(f);
        } else {
            points.push(v.point(10));
        }
    }
    let base: Vec<u32> = points.iter().map(|&p| w.vertex(mesh, p)).collect();
    for f in faces {
        let idx: Vec<u32> = f.iter().filter_map(|&i| base.get(i.unsigned_abs() as usize - 1).copied()).collect();
        if idx.len() >= 3 {
            mesh.add_face(idx);
        }
    }
}

fn scale_context(c: &mut Context, k: f64) {
    for p in &mut c.mesh.positions {
        *p = p.map(|x| x * k);
    }
    for i in &mut c.instances {
        for row in &mut i.xf.0 {
            row[3] *= k;
        }
    }
}

/// Reads a DXF file (ASCII or binary) as a scene: loose geometry at the top, blocks as components. What it does not read is
/// listed in [`Read::skipped`].
pub fn read(bytes: &[u8]) -> Result<Read, IoError> {
    let r = read_any(bytes)?;
    crate::finite_read(&r.scene)?;
    Ok(r)
}

fn read_any(bytes: &[u8]) -> Result<Read, IoError> {
    let pairs = if bytes.starts_with(BINARY_SENTINEL) { binary_pairs(bytes)? } else { ascii_pairs(bytes) };
    let file = sections(pairs);
    let mut b =
        Builder { blocks: &file.blocks, built: HashMap::new(), defs: Vec::new(), skipped: BTreeMap::new(), layers: Vec::new(), depth: 0 };
    let root = b.context(&file.model)?;
    let mut scene = Scene { root, defs: b.defs, ..Scene::default() };
    scene.layers.extend(b.layers.iter().map(|name| Layer { name: name.clone(), visible: !file.off.contains(&name.to_lowercase()) }));
    scene.layers[0].visible = !(file.off.contains("0") || file.off.contains(&LAYER0.to_lowercase()));
    scene.sync_layers();
    let skipped: Vec<String> = b.skipped.iter().map(|(n, k)| format!("{k} {n}")).collect();
    let empty = scene.root.mesh.faces.is_empty() && scene.root.mesh.lines.is_empty() && scene.root.instances.is_empty();
    if empty {
        let said = if skipped.is_empty() { String::new() } else { format!(" (not read: {})", skipped.join(", ")) };
        return Err(IoError::Parse(format!("DXF contains no geometry Daedalus reads{said}")));
    }
    scene.check_placed().map_err(IoError::Parse)?;
    let k = unit_metres(file.insunits);
    if k != 1.0 {
        scale_context(&mut scene.root, k);
        for d in &mut scene.defs {
            scale_context(&mut d.ctx, k);
        }
    }
    Ok(Read { scene, units: shown_units(file.insunits), skipped, notes: Vec::new() })
}

impl MeshImporter for Dxf {
    fn extensions(&self) -> &'static [&'static str] {
        &["dxf"]
    }

    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        Ok(read(bytes)?.scene.flatten())
    }
}

impl MeshExporter for Dxf {
    fn extensions(&self) -> &'static [&'static str] {
        &["dxf"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        Ok(write(mesh, &[]).into_bytes())
    }
}

/// A layer's name as a DXF file can hold it: not empty, and none of the characters DXF forbids in one.
fn layer_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || "<>/\\\":;?*|=`".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "_".into()
    } else {
        clean.to_string()
    }
}

/// Writes `mesh` as `3DFACE`s, each on its face's layer, and its loose lines as `LINE`s on theirs. `names` are the scene's layers by number (`Scene::layers`): layer 0 is
/// always "0", and a layer without a name here is written as `Layer<number>`. A layer table is written when a layer besides
/// "0" is used, so other programs know its name.
pub fn write(mesh: &Mesh, names: &[String]) -> String {
    write_body(mesh, names, String::new())
}

/// [`write`] in the units `units` (feet and inches as feet), named in a `$INSUNITS` header so a reader, Daedalus too,
/// scales it back: a DXF opened in inches and saved stays in inches.
pub fn write_in(mesh: &Mesh, names: &[String], units: Units) -> String {
    let code = match units {
        Units::Inches => 1,
        Units::FeetInches => 2,
        Units::Millimetres => 4,
        Units::Centimetres => 5,
        Units::Metres => 6,
    };
    let k = unit_metres(code);
    let mut scaled = mesh.clone();
    for p in &mut scaled.positions {
        *p = p.map(|c| c / k);
    }
    write_body(&scaled, names, format!("0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{code}\n0\nENDSEC\n"))
}

/// The file after `head` (a header section, or nothing).
fn write_body(mesh: &Mesh, names: &[String], head: String) -> String {
    let name_of = |l: u16| match (l, names.get(l as usize)) {
        (0, _) => "0".to_string(),
        (_, Some(n)) => layer_name(n),
        (_, None) => format!("Layer{l}"),
    };
    let mut s = head;
    let line_layer = |&[a, b]: &[u32; 2]| mesh.edge_layer(a, b);
    let used: BTreeSet<u16> = (0..mesh.faces.len()).map(|f| mesh.layer_of(f)).chain(mesh.lines.iter().map(line_layer)).collect();
    if used.iter().any(|&l| l != 0) {
        let mut table: Vec<String> = std::iter::once("0".to_string()).chain(used.iter().map(|&l| name_of(l))).collect();
        table.sort_by_key(|n| n.to_lowercase());
        table.dedup_by_key(|n| n.to_lowercase());
        let _ = write!(s, "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n{}\n", table.len());
        for n in &table {
            let _ = write!(s, "0\nLAYER\n2\n{n}\n70\n0\n62\n7\n6\nCONTINUOUS\n");
        }
        s.push_str("0\nENDTAB\n0\nENDSEC\n");
    }
    s.push_str("0\nSECTION\n2\nENTITIES\n");
    for f in 0..mesh.faces.len() {
        let layer = name_of(mesh.layer_of(f));
        for t in mesh.triangulate_face(f) {
            let p: Vec<[f64; 3]> = t.iter().map(|&i| mesh.positions[i as usize]).collect();
            let _ = write!(s, "0\n3DFACE\n8\n{layer}\n");
            // The fourth corner repeats the third, which DXF uses to mean a triangle.
            for (k, pt) in [p[0], p[1], p[2], p[2]].iter().enumerate() {
                let _ = write!(s, "{}\n{}\n{}\n{}\n{}\n{}\n", 10 + k, pt[0], 20 + k, pt[1], 30 + k, pt[2]);
            }
        }
    }
    for l in &mesh.lines {
        let (p, q) = (mesh.positions[l[0] as usize], mesh.positions[l[1] as usize]);
        let _ = write!(s, "0\nLINE\n8\n{}\n", name_of(line_layer(l)));
        for (k, pt) in [p, q].iter().enumerate() {
            let _ = write!(s, "{}\n{}\n{}\n{}\n{}\n{}\n", 10 + k, pt[0], 20 + k, pt[1], 30 + k, pt[2]);
        }
    }
    s.push_str("0\nENDSEC\n0\nEOF\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_3dface() {
        let mut m = Mesh::new();
        let a = m.add_vertex([0.0, 0.0, 0.0]);
        let b = m.add_vertex([1.0, 0.0, 0.0]);
        let c = m.add_vertex([0.0, 1.0, 0.0]);
        m.add_face(vec![a, b, c]);
        let back = Dxf.import(&Dxf.export(&m).unwrap()).unwrap();
        assert_eq!(back.faces.len(), 1);
        assert_eq!(back.faces[0].len(), 3);
        assert_eq!(back.positions.len(), 3);
    }

    fn entities(body: &str) -> String {
        format!("0\nSECTION\n2\nENTITIES\n{body}0\nENDSEC\n0\nEOF\n")
    }

    fn near(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn line() {
        let r = read(entities("0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n3\n21\n4\n31\n0\n").as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.len(), 1);
        assert_eq!(m.positions[m.lines[0][1] as usize], [3.0, 4.0, 0.0]);
        assert!(r.skipped.is_empty() && r.notes.is_empty());
    }

    #[test]
    fn circle_is_one_circle_again() {
        let r = read(entities("0\nCIRCLE\n10\n1\n20\n2\n30\n0\n40\n5\n").as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.len(), 48);
        assert!(m.positions.iter().all(|p| (((p[0] - 1.0).powi(2) + (p[1] - 2.0).powi(2)).sqrt() - 5.0).abs() < 1e-9));
        let c = daedalus_core::curve::curve_through(m, m.lines[0][0], m.lines[0][1]).expect("recognised as a circle");
        assert_eq!(c.segments(), 48);
    }

    #[test]
    fn arc_runs_counter_clockwise_from_start_to_end() {
        // 90 to 180 degrees about the origin: from (0, 2) to (-2, 0)
        let r = read(entities("0\nARC\n10\n0\n20\n0\n30\n0\n40\n2\n50\n90\n51\n180\n").as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.len(), 12);
        assert!(near(m.positions[0], [0.0, 2.0, 0.0]));
        assert!(near(*m.positions.last().unwrap(), [-2.0, 0.0, 0.0]));
        // an arc that wraps past 360 degrees
        let r = read(entities("0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n270\n51\n90\n").as_bytes()).unwrap();
        assert_eq!(r.scene.root.mesh.lines.len(), 24);
    }

    #[test]
    fn arc_in_a_flipped_system_is_mirrored() {
        // extrusion direction -Z: the system's X runs the other way, so the point at angle 0 is at world x = -1
        let r = read(entities("0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n0\n51\n90\n210\n0\n220\n0\n230\n-1\n").as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert!(near(m.positions[0], [-1.0, 0.0, 0.0]));
        assert!(near(*m.positions.last().unwrap(), [0.0, 1.0, 0.0]));
    }

    #[test]
    fn lwpolyline_with_a_bulge_and_closed() {
        // a square, 2 wide, whose first side bulges into a semicircle (bulge 1), closed
        let src = "0\nLWPOLYLINE\n90\n4\n70\n1\n38\n7\n10\n0\n20\n0\n42\n1\n10\n2\n20\n0\n10\n2\n20\n2\n10\n0\n20\n2\n";
        let m = read(entities(src).as_bytes()).unwrap().scene.root.mesh;
        // 3 straight sides, and a semicircle of 24 segments
        assert_eq!(m.lines.len(), 3 + 24);
        assert!(m.positions.iter().all(|p| p[2] == 7.0));
        // the semicircle bulges to the right of the way it is drawn (below the first side)
        assert!(m.positions.iter().any(|p| (p[1] + 1.0).abs() < 1e-9 && (p[0] - 1.0).abs() < 1e-9));
        // open: no closing side
        let open = src.replace("70\n1\n", "70\n0\n");
        assert_eq!(read(entities(&open).as_bytes()).unwrap().scene.root.mesh.lines.len(), 2 + 24);
    }

    #[test]
    fn polyline_3d_and_2d() {
        let v = |x: i32, y: i32, z: i32| format!("0\nVERTEX\n10\n{x}\n20\n{y}\n30\n{z}\n");
        let three = format!("0\nPOLYLINE\n70\n8\n{}{}{}0\nSEQEND\n", v(0, 0, 0), v(1, 0, 5), v(1, 1, 9));
        let m = read(entities(&three).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 2);
        assert!(m.positions.iter().any(|p| p[2] == 9.0));
        // a closed 2D polyline at an elevation
        let two = format!(
            "0\nPOLYLINE\n70\n1\n30\n4\n{}{}{}0\nSEQEND\n",
            v(0, 0, 0).replace("30\n0\n", ""),
            v(1, 0, 0).replace("30\n0\n", ""),
            v(1, 1, 0).replace("30\n0\n", "")
        );
        let m = read(entities(&two).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 3);
        assert!(m.positions.iter().all(|p| p[2] == 4.0));
    }

    #[test]
    fn insert_places_a_block_with_scale_and_rotation() {
        let src = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nBAR\n10\n1\n20\n0\n30\n0\n\
0\nLINE\n10\n1\n20\n0\n30\n0\n11\n2\n21\n0\n31\n0\n0\nENDBLK\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nBAR\n10\n10\n20\n20\n30\n0\n41\n3\n42\n3\n43\n3\n50\n90\n\
0\nINSERT\n2\nBAR\n10\n0\n20\n0\n30\n0\n0\nENDSEC\n0\nEOF\n";
        let r = read(src.as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), 1, "one definition, shared");
        assert!(r.scene.defs[0].component);
        assert_eq!(r.scene.root.instances.len(), 2);
        // the block's own point (2, 0) is 1 from its base, x3 = 3, turned a quarter = (0, 3), then moved to (10, 20)
        assert!(near(r.scene.root.instances[0].xf.apply([2.0, 0.0, 0.0]), [10.0, 23.0, 0.0]));
        assert!(near(r.scene.root.instances[1].xf.apply([1.0, 0.0, 0.0]), [0.0, 0.0, 0.0]));
        assert_eq!(r.scene.flatten().lines.len(), 2);
    }

    #[test]
    fn a_block_that_places_itself_is_named_not_followed() {
        let src = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nLOOP\n0\nLINE\n11\n1\n0\nINSERT\n2\nLOOP\n0\nENDBLK\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nLOOP\n0\nINSERT\n2\nGONE\n0\nENDSEC\n";
        let r = read(src.as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 INSERT of block LOOP inside itself", "1 INSERT of the missing block GONE"]);
        assert_eq!(r.scene.flatten().lines.len(), 1);
    }

    #[test]
    fn a_dxf_arc_with_a_huge_angle_is_read_or_refused() {
        let arc = |a0: &str, a1: &str| format!("0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n{a0}\n51\n{a1}\n");
        // whole turns either way are the same angle: one arc of at most a circle's segments, not an endless count
        for (a0, a1) in [("1e300", "90"), ("0", "1e300"), ("-1e300", "1e300"), ("1e308", "-1e308"), ("-720", "90")] {
            let r = read(entities(&arc(a0, a1)).as_bytes()).unwrap();
            let m = &r.scene.root.mesh;
            assert!(m.lines.len() <= 48, "{a0} to {a1}: {} lines", m.lines.len());
            assert!(m.positions.iter().all(|p| p.iter().all(|c| c.is_finite())));
        }
        // -720 to 90 degrees is 0 to 90: a quarter
        assert_eq!(read(entities(&arc("-720", "90")).as_bytes()).unwrap().scene.root.mesh.lines.len(), 12);
        // an angle that is not a finite number is named, and the rest still read
        let line = "0\nLINE\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n";
        for (a0, a1) in [("inf", "90"), ("0", "nan"), ("1e400", "0")] {
            let r = read(entities(&format!("{}{line}", arc(a0, a1))).as_bytes()).unwrap();
            assert_eq!(r.skipped, vec!["1 ARC with an angle that is not a finite number"]);
            assert_eq!(r.scene.root.mesh.lines.len(), 1);
        }
        // and alone, the file is refused naming it
        let Err(IoError::Parse(e)) = read(entities(&arc("inf", "90")).as_bytes()) else { panic!("nothing to read") };
        assert!(e.contains("ARC with an angle that is not a finite number"), "{e}");
        // a polyline bulge that is not a finite number is no endless arc either: read as at most a circle, or refused as a
        // point that is not a finite number
        for bulge in ["inf", "nan", "1e308"] {
            let src = format!("0\nLWPOLYLINE\n90\n2\n10\n0\n20\n0\n42\n{bulge}\n10\n1\n20\n0\n");
            match read(entities(&src).as_bytes()) {
                Ok(r) => assert!(r.scene.root.mesh.lines.len() <= 48, "{bulge}"),
                Err(e) => assert!(e.to_string().contains("not a finite number"), "{bulge}: {e}"),
            }
        }
    }

    /// Blocks B0 .. B(n - 1), each placing the next `copies` times, the last holding one line; the model places B0.
    fn nested_blocks(n: usize, copies: usize) -> String {
        let mut s = String::from("0\nSECTION\n2\nBLOCKS\n");
        for k in 0..n {
            let _ = write!(s, "0\nBLOCK\n2\nB{k}\n10\n0\n20\n0\n30\n0\n");
            if k + 1 == n {
                s.push_str("0\nLINE\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n");
            } else {
                for c in 0..copies {
                    let _ = write!(s, "0\nINSERT\n2\nB{}\n10\n{c}\n20\n0\n30\n0\n", k + 1);
                }
            }
            s.push_str("0\nENDBLK\n");
        }
        s.push_str("0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nB0\n10\n0\n20\n0\n30\n0\n0\nENDSEC\n0\nEOF\n");
        s
    }

    #[test]
    fn a_deep_chain_of_dxf_blocks_is_refused_without_overflowing_the_stack() {
        // on a small stack (1 MiB): blocks as deep as allowed are read, deeper ones refused, neither runs out of stack
        let on_small_stack = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(|| {
                let r = read(nested_blocks(MAX_BLOCK_DEPTH, 1).as_bytes()).unwrap();
                assert_eq!(r.scene.defs.len(), MAX_BLOCK_DEPTH);
                assert_eq!(r.scene.flatten().lines.len(), 1);
                let Err(IoError::Parse(e)) = read(nested_blocks(MAX_BLOCK_DEPTH + 1, 1).as_bytes()) else {
                    panic!("one deeper is refused");
                };
                assert!(e.contains("deep"), "{e}");
                let Err(IoError::Parse(e)) = read(nested_blocks(10_000, 1).as_bytes()) else { panic!("far deeper is refused") };
                assert!(e.contains("deep"), "{e}");
            })
            .unwrap();
        on_small_stack.join().unwrap();
    }

    #[test]
    fn dxf_blocks_of_copies_inside_copies_are_refused_within_the_copy_budget() {
        let r = read(nested_blocks(8, 2).as_bytes()).unwrap();
        assert_eq!(r.scene.flatten().lines.len(), 128);
        // 40 levels of two copies each: 2^39 lines once placed
        let Err(IoError::Parse(e)) = read(nested_blocks(40, 2).as_bytes()) else { panic!("2^39 copies are refused") };
        assert!(e.contains("copies"), "{e}");
    }

    #[test]
    fn insunits_sets_the_scale_and_the_units() {
        let head = |u: i32| format!("0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{u}\n0\nENDSEC\n");
        let line = "0\nLINE\n10\n0\n20\n0\n30\n0\n11\n10\n21\n0\n31\n0\n";
        let end = |r: &Read| r.scene.root.mesh.positions[1][0];
        let mm = read((head(4) + &entities(line)).as_bytes()).unwrap();
        assert!((end(&mm) - 0.01).abs() < 1e-12);
        assert_eq!(mm.units, Some(Units::Millimetres));
        let inch = read((head(1) + &entities(line)).as_bytes()).unwrap();
        assert!((end(&inch) - 0.254).abs() < 1e-12);
        assert_eq!(inch.units, Some(Units::Inches));
        // scaled blocks land scaled too
        let blk = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n0\nLINE\n11\n1\n0\nENDBLK\n0\nENDSEC\n";
        let ent = "0\nINSERT\n2\nB\n10\n100\n";
        let r = read((head(4) + blk + &entities(ent)).as_bytes()).unwrap();
        assert!(near(r.scene.root.instances[0].xf.origin(), [0.1, 0.0, 0.0]));
        // unitless: plain numbers, as Daedalus writes them
        let none = read(entities(line).as_bytes()).unwrap();
        assert_eq!((end(&none), none.units), (10.0, None));
    }

    /// DAE-22: each entity stays on the layer it names, as a layer of the model, and a DXF written from the model names them.
    #[test]
    fn each_entity_is_kept_on_its_own_layer() {
        let tri = |layer: &str, x: i32| {
            format!(
                "0\n3DFACE\n8\n{layer}\n10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n",
                x + 1
            )
        };
        let line = |layer: &str, y: i32| format!("0\nLINE\n8\n{layer}\n10\n0\n20\n{y}\n30\n5\n11\n3\n21\n{y}\n31\n5\n");
        let blk = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n0\nLINE\n8\nInner\n11\n1\n0\nENDBLK\n0\nENDSEC\n";
        let ents = format!(
            "{}{}{}{}{}0\nINSERT\n8\nFurniture\n2\nB\n10\n50\n",
            tri("0", 0),
            tri("Walls", 10),
            tri("walls", 20), // the same layer: DXF takes case as no difference
            line("Doors", 7),
            line("0", 9)
        );
        let r = read(format!("{}{}", blk, entities(&ents)).as_bytes()).unwrap();
        let names: Vec<&str> = r.scene.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            ["Layer0", "Walls", "Doors", "Furniture", "Inner"],
            "Layer0, then layers in the order met (the block's own last)"
        );
        assert!(r.scene.layers.iter().all(|l| l.visible));
        let m = &r.scene.root.mesh;
        assert_eq!((0..3).map(|f| m.layer_of(f)).collect::<Vec<_>>(), [0, 1, 1]);
        // a face's edges go with it; a loose line carries its layer, and Layer0's line none
        let on = |l: u16| m.edge_layers.iter().filter(|(_, e)| *e == l).count();
        assert_eq!(on(1), 6, "two triangles: three edges each");
        let doors = m.lines.iter().find(|&&[a, _]| m.positions[a as usize][1] == 7.0).unwrap();
        assert_eq!(m.edge_layer(doors[0], doors[1]), 2);
        let plain = m.lines.iter().find(|&&[a, _]| m.positions[a as usize][1] == 9.0).unwrap();
        assert_eq!(m.edge_layer(plain[0], plain[1]), 0);
        // an INSERT is on its own layer, and the block's contents on theirs
        assert_eq!(r.scene.root.instances[0].layer, 3);
        let inner = &r.scene.defs[0].ctx.mesh;
        assert_eq!(inner.edge_layer(inner.lines[0][0], inner.lines[0][1]), 4);
        // the layer being off hides what is on it, the way Hide does
        let mut s = r.scene.clone();
        s.layers[1].visible = false;
        s.sync_layers();
        assert_eq!(s.flatten().faces.len(), 1, "only the face on Layer0 is left");
        // writing it back: each 3DFACE on its layer, with a layer table (and the layers a mesh alone lacks the names of)
        let text = write(&r.scene.flatten(), &names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert!(text.contains("2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n4\n0\nLAYER\n2\n0\n") && text.contains("\nLAYER\n2\nWalls\n"), "{text}");
        let again = read(text.as_bytes()).unwrap();
        let (back, flat) = (&again.scene.root.mesh, r.scene.flatten());
        assert_eq!(
            again.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            ["Layer0", "Walls", "Doors", "Inner"],
            "the faces' layers, then the loose lines'"
        );
        // the loose lines came back as lines, each on its layer (DAE-22)
        assert_eq!(back.lines.len(), flat.lines.len());
        let line_layers = |m: &Mesh| {
            let mut v: Vec<u16> = m.lines.iter().map(|&[a, b]| m.edge_layer(a, b)).collect();
            v.sort();
            v
        };
        assert_eq!(line_layers(back), [0, 2, 3]);
        assert_eq!(text.matches("0\nLINE\n8\n").count(), 3);
        assert_eq!(back.faces.len(), 3);
        assert_eq!(
            (0..3).map(|f| back.layer_of(f)).collect::<Vec<_>>(),
            (0..3).map(|f| u16::from(flat.layer_of(f) != 0)).collect::<Vec<_>>()
        );
        let nameless = write(&flat, &[]);
        assert!(nameless.contains("\n8\nLayer1\n"), "a layer with no name is written as its number");
        // a model with only Layer0 is written as before: no layer table
        assert!(!write(&square(), &[]).contains("TABLES"));
        // names DXF cannot hold
        assert_eq!(layer_name("Roof: \"north\"/2"), "Roof_ _north__2");
        assert_eq!(layer_name("  "), "_");
    }

    /// DAE-22: the LAYER table's frozen and off layers come in switched off; what is on them is hidden.
    #[test]
    fn frozen_and_off_layers_come_in_hidden() {
        let tri = |layer: &str, x: i32| {
            format!(
                "0\n3DFACE\n8\n{layer}\n10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n",
                x + 1
            )
        };
        let entry = |name: &str, flags: i32, colour: i32| format!("0\nLAYER\n2\n{name}\n70\n{flags}\n62\n{colour}\n6\nCONTINUOUS\n");
        let table = format!(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n5\n{}{}{}{}{}0\nENDTAB\n0\nENDSEC\n",
            entry("Shown", 0, 7),
            entry("Frozen", 1, 7),
            entry("Off", 0, -7),
            entry("LOCKED", 4, 7),
            entry("0", 1, 7)
        );
        let ents = format!("{}{}{}{}{}", tri("Shown", 0), tri("frozen", 10), tri("Off", 20), tri("Locked", 30), tri("0", 40));
        let r = read(format!("{table}{}", entities(&ents)).as_bytes()).unwrap();
        let visible: Vec<(&str, bool)> = r.scene.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(visible, [("Layer0", false), ("Shown", true), ("frozen", false), ("Off", false), ("Locked", true)]);
        // the model hides what is on them, the way Hide does
        assert_eq!(r.scene.root.mesh.faces.len(), 5);
        assert_eq!(r.scene.flatten().faces.len(), 2, "only Shown and Locked are left");
        // a file with no table, or with every layer on, shows everything
        let plain = read(entities(&tri("Shown", 0)).as_bytes()).unwrap();
        assert!(plain.scene.layers.iter().all(|l| l.visible));
    }

    /// DAE-22: a layer named Layer0 (any case) is the model's own Layer0, not a second one.
    #[test]
    fn a_layer_named_layer0_is_the_models_layer0() {
        let line = |layer: &str, y: i32| format!("0\nLINE\n8\n{layer}\n10\n0\n20\n{y}\n30\n0\n11\n3\n21\n{y}\n31\n0\n");
        let ents = format!("{}{}{}{}{}", line("Layer0", 0), line("LAYER0", 1), line("layer0", 2), line("0", 3), line("Other", 4));
        let r = read(entities(&ents).as_bytes()).unwrap();
        assert_eq!(r.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer0", "Other"]);
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.iter().map(|&[a, b]| m.edge_layer(a, b)).collect::<Vec<_>>(), [0, 0, 0, 0, 1]);
        // and the table's Layer0 entry switches Layer0 off
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n1\n0\nLAYER\n2\nLAYER0\n70\n0\n62\n-7\n0\nENDTAB\n0\nENDSEC\n";
        let off = read(format!("{table}{}", entities(&ents)).as_bytes()).unwrap();
        assert!(!off.scene.layers[0].visible && off.scene.layers[1].visible);
    }

    /// DAE-22: loose lines are written as LINE entities on their layers, and come back as lines.
    #[test]
    fn loose_lines_are_written_as_line_entities_on_their_layers() {
        let mut m = Mesh::new();
        let (a, b, c) = (m.add_vertex([0.0, 0.0, 0.0]), m.add_vertex([1.0, 2.0, 3.0]), m.add_vertex([4.0, 5.0, 6.0]));
        m.lines.push([a, b]);
        m.lines.push([b, c]);
        m.set_edge_layer(b, c, 1);
        let text = write(&m, &["Layer0".to_string(), "Guides".to_string()]);
        assert!(text.contains("0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n2\n31\n3\n"), "{text}");
        assert!(text.contains("0\nLINE\n8\nGuides\n10\n1\n20\n2\n30\n3\n11\n4\n21\n5\n31\n6\n"), "{text}");
        assert!(text.contains("\nLAYER\n2\nGuides\n"), "a layer only a line uses is in the table");
        let back = read(text.as_bytes()).unwrap();
        let (bm, names) = (&back.scene.root.mesh, back.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>());
        assert_eq!(names, ["Layer0", "Guides"]);
        assert_eq!(bm.lines.len(), 2);
        assert_eq!(bm.faces.len(), 0);
        let mut on: Vec<u16> = bm.lines.iter().map(|&[p, q]| bm.edge_layer(p, q)).collect();
        on.sort();
        assert_eq!(on, [0, 1]);
        // lines alone on Layer0 write no layer table
        let mut plain = Mesh::new();
        let (p, q) = (plain.add_vertex([0.0; 3]), plain.add_vertex([1.0, 0.0, 0.0]));
        plain.lines.push([p, q]);
        assert!(!write(&plain, &[]).contains("TABLES"));
    }

    fn square() -> Mesh {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m
    }

    #[test]
    fn unsupported_entities_are_named_with_counts() {
        let src = entities("0\nLINE\n11\n1\n0\nSPLINE\n0\nTEXT\n0\nSPLINE\n0\nLINE\n8\nWALLS\n11\n2\n0\nLINE\n11\n3\n67\n1\n");
        let r = read(src.as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 LINE in paper space", "2 SPLINE", "1 TEXT"]);
        assert!(r.notes.is_empty(), "layers are kept now");
        assert_eq!(r.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer0", "WALLS"]);
        // only unsupported entities: refused, saying what
        let e = read(entities("0\nHATCH\n").as_bytes()).err().unwrap().to_string();
        assert!(e.contains("1 HATCH"), "{e}");
    }

    /// One record of a binary file: its code in one byte (up to R12) or two (R13 on).
    fn rec(out: &mut Vec<u8>, code: u8, value: &[u8], wide: bool) {
        out.push(code);
        if wide {
            out.push(0);
        }
        out.extend_from_slice(value);
    }

    fn text(out: &mut Vec<u8>, code: u8, s: &str, wide: bool) {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        rec(out, code, &v, wide);
    }

    #[test]
    fn binary_dxf() {
        // R12 (one-byte codes) and R13 on (two-byte codes) read alike
        for wide in [false, true] {
            let mut b = b"AutoCAD Binary DXF\r\n\x1a\0".to_vec();
            let text = |b: &mut Vec<u8>, c: u8, s: &str| text(b, c, s, wide);
            text(&mut b, 0, "SECTION");
            text(&mut b, 2, "HEADER");
            text(&mut b, 9, "$INSUNITS");
            rec(&mut b, 70, &4i16.to_le_bytes(), wide);
            text(&mut b, 0, "ENDSEC");
            text(&mut b, 0, "SECTION");
            text(&mut b, 2, "ENTITIES");
            text(&mut b, 0, "LINE");
            text(&mut b, 8, "0");
            for (c, v) in [(10u8, 0.0f64), (20, 0.0), (30, 0.0), (11, 250.0), (21, 0.0), (31, 0.0)] {
                rec(&mut b, c, &v.to_le_bytes(), wide);
            }
            text(&mut b, 0, "ENDSEC");
            text(&mut b, 0, "EOF");
            let r = read(&b).unwrap();
            assert_eq!(r.units, Some(Units::Millimetres), "wide codes: {wide}");
            assert!(near(r.scene.root.mesh.positions[1], [0.25, 0.0, 0.0]), "wide codes: {wide}");
        }
        // a value cut short
        let mut cut = b"AutoCAD Binary DXF\r\n\x1a\0".to_vec();
        text(&mut cut, 0, "LINE", false);
        rec(&mut cut, 10, &[0, 0, 0, 0], false);
        assert!(read(&cut).is_err());
    }

    #[test]
    fn polyface_mesh() {
        let src = "0\nSECTION\n2\nENTITIES\n\
0\nPOLYLINE\n70\n64\n\
0\nVERTEX\n10\n0\n20\n0\n30\n0\n70\n192\n\
0\nVERTEX\n10\n1\n20\n0\n30\n0\n70\n192\n\
0\nVERTEX\n10\n0\n20\n1\n30\n0\n70\n192\n\
0\nVERTEX\n70\n128\n71\n1\n72\n2\n73\n-3\n\
0\nSEQEND\n0\nENDSEC\n0\nEOF\n";
        let m = Dxf.import(src.as_bytes()).unwrap();
        assert_eq!(m.positions.len(), 3);
        assert_eq!(m.faces, vec![vec![0, 1, 2]]);
    }
}
