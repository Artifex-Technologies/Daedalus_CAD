use crate::weld::Welder;
use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{
    layer_color, Context, Definition, Dimension, Guide, Instance, Label, Layer, Scene, Xform, LAYER0, MAX_PLACED_COPIES,
};
use daedalus_core::units::Units;
use daedalus_core::{Mesh, Paint};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

mod shapes;

/// DXF, ASCII or binary. Reads `3DFACE`, polyface and polygon meshes, `SOLID` and `TRACE`, `HATCH` boundaries (as faces, with
/// their islands as holes), `LINE`, `ARC`, `CIRCLE`, `ELLIPSE`, `SPLINE`, `LWPOLYLINE` and `POLYLINE` (2D and 3D, with bulges),
/// and `BLOCK`s placed by `INSERT` (with scale and rotation, and as a grid of copies) as components (anonymous ones, `*`, as
/// groups); `TEXT`, `MTEXT` and `ATTRIB` as text, linear and aligned `DIMENSION`s as dimensions (other kinds drawn from their
/// block), `POINT` as a guide point and `XLINE` and `RAY` as guide lines; the `$INSUNITS` header gives the units, or when it
/// names none `$MEASUREMENT` (inches or millimetres). Curves are drawn as straight segments, which `daedalus_core::curve` takes
/// for one arc or circle again where they are one; points closer than [`weld_tolerance`] are one.
/// Every entity goes on the layer it names (the scene's layers; `0`, or `Layer0` in any case, is Layer0), and an `INSERT` too;
/// a layer the LAYER table freezes or switches off (negative colour) comes in switched off. Faces and lines take the colour of
/// what draws them (see [`Builder::colour`]; a polyface mesh's face record may give its face its own); a block's copies are
/// painted the colour they give it (see [`Built`]). Every other entity is named in [`Read::skipped`]. Faces are joined again
/// across the edges `3DFACE`s and polyface meshes mark invisible ([`join_invisible`]).
/// Writes faces, loose arcs, circles and lines (in their colours), groups and components as blocks, text and dimensions (see
/// [`write_scene`]).
pub struct Dxf;

/// What [`read`] makes of a DXF file.
pub struct Read {
    pub scene: Scene,
    /// The drawing units the file names (`$INSUNITS`) when Daedalus shows them: inches, feet, millimetres, centimetres, metres.
    pub units: Option<Units>,
    /// What is in the file but was not read, with how many ("3 SPLINE"); empty when all was.
    pub skipped: Vec<String>,
    /// What was noted on the way: lines on top of lines on another layer, read once; blocks opened as one component for each
    /// set of colours their copies take, and copies of one shown in another's colours (past [`MAX_RECOLOURED`]); a drawing
    /// that names no units.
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
    /// The header's `$INSUNITS` and `$MEASUREMENT`, when it has them.
    insunits: Option<i32>,
    measurement: Option<i32>,
    /// The layers the LAYER table switches off (frozen, or with a negative colour), by lower-case name.
    off: HashSet<String>,
    /// The colour of each layer the LAYER table names, by lower-case name.
    colours: HashMap<String, Colour>,
    model: Vec<Ent>,
    blocks: HashMap<String, Block>,
}

/// Sorts a file's pairs into the units in the header, the LAYER table's switched-off layers and colours, the BLOCKS and the
/// ENTITIES.
fn sections(pairs: Pairs) -> File {
    let mut file =
        File { insunits: None, measurement: None, off: HashSet::new(), colours: HashMap::new(), model: Vec::new(), blocks: HashMap::new() };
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
            if *code == 9 {
                let value = pairs.get(i).and_then(|p| p.1.parse().ok());
                match val.as_str() {
                    "$INSUNITS" => file.insunits = value,
                    "$MEASUREMENT" => file.measurement = value,
                    _ => {}
                }
            }
            continue;
        }
        if section == "TABLES" {
            // a layer table entry: frozen (bit 1 of the flags) or off (the colour is negative) is a layer off in the model; its
            // colour is its true colour, else its colour number's
            if *code == 0 && val == "LAYER" {
                let end = pairs[i..].iter().position(|p| p.0 == 0).map_or(pairs.len(), |n| i + n);
                let entry = Ent { name: val.clone(), data: pairs[i..end].to_vec() };
                i = end;
                if let Some(name) = entry.s(2).map(str::trim) {
                    if entry.flags() & 1 != 0 || entry.or(62, 0.0) < 0.0 {
                        file.off.insert(name.to_lowercase());
                    }
                    let number = entry.f(62).filter(|c| c.is_finite()).map_or(7, |c| c.abs() as u32);
                    file.colours.insert(name.to_lowercase(), true_colour(&entry).or_else(|| aci(number)));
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

/// Metres in one drawing unit, by `$INSUNITS` (codes it does not know as metres).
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

/// A face's or a line's colour as read: none is the model's default material, or the default edge colour.
type Colour = Option<[u8; 3]>;

/// An entity's true colour (group code 420, 0xRRGGBB), when it has one.
fn true_colour(e: &Ent) -> Option<[u8; 3]> {
    let v = e.f(420).filter(|v| v.is_finite())? as i64 as u32;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Whether entity `e` gives itself a colour: a true colour (420), or a colour number (62) besides BYBLOCK (0) and BYLAYER
/// (256, or none given).
fn coloured_itself(e: &Ent) -> bool {
    true_colour(e).is_some() || !matches!(e.f(62).filter(|c| c.is_finite()).map_or(256, |c| c as i64), 0 | 256)
}

/// The colour of AutoCAD Colour Index number `n`: 1 to 9 the basic colours; 10 to 249 a wheel of 24 hues 15 degrees apart,
/// each in five shades from full to dark, every other one half-way to white; 250 to 255 greys.
fn aci_rgb(n: u32) -> Option<[u8; 3]> {
    const BASIC: [[u8; 3]; 9] = [
        [255, 0, 0],
        [255, 255, 0],
        [0, 255, 0],
        [0, 255, 255],
        [0, 0, 255],
        [255, 0, 255],
        [255, 255, 255],
        [128, 128, 128],
        [192, 192, 192],
    ];
    const SHADES: [u32; 5] = [255, 165, 127, 76, 38];
    const GREYS: [u8; 6] = [51, 91, 132, 173, 214, 255];
    match n {
        1..=9 => Some(BASIC[n as usize - 1]),
        10..=249 => {
            let (hue, shade) = ((n - 10) / 10, (n - 10) % 10);
            // round the wheel from red: one channel full, one rising or falling, a quarter of the way each step
            let (up, down) = (255 * (hue % 4) / 4, 255 * (4 - hue % 4) / 4);
            let full = match hue / 4 {
                0 => [255, up, 0],
                1 => [down, 255, 0],
                2 => [0, 255, up],
                3 => [0, down, 255],
                4 => [up, 0, 255],
                _ => [255, 0, down],
            };
            let level = SHADES[shade as usize / 2];
            Some(full.map(|c| {
                let c = if shade % 2 == 1 { (c + 255) / 2 } else { c };
                ((c * level + 127) / 255) as u8
            }))
        }
        250..=255 => Some([GREYS[n as usize - 250]; 3]),
        _ => None,
    }
}

/// Colour number `n` as a face's or a line's colour: 7 (white or black, by the background) is none, as is a number with no
/// colour.
fn aci(n: u32) -> Colour {
    if n == 7 {
        None
    } else {
        aci_rgb(n)
    }
}

/// The colour number nearest `rgb` (7 aside: it is white or black by the background); a grey, black and white too, takes the
/// nearest grey (8, 9, 250 to 255), so it keeps no hue: black is 250, not the dark red nearer it.
fn nearest_aci(rgb: [u8; 3]) -> u32 {
    let far = |n: u32| aci_rgb(n).map_or(u32::MAX, |c| (0..3).map(|i| (i32::from(c[i]) - i32::from(rgb[i])).pow(2) as u32).sum());
    let grey = |c: [u8; 3]| c[0] == c[1] && c[1] == c[2];
    (1..=255).filter(|&n| n != 7 && (!grey(rgb) || aci_rgb(n).is_some_and(grey))).min_by_key(|&n| far(n)).unwrap_or(1)
}

/// The colours an entity in a block takes from the INSERT that places it.
#[derive(Clone, Copy, Default, PartialEq)]
struct Inherited {
    /// BYBLOCK: the INSERT's own colour.
    block: Colour,
    /// BYLAYER on layer 0: the colour of the INSERT's layer.
    layer0: Colour,
}

/// Which of the [`Inherited`] colours were taken: BYBLOCK's, layer 0's.
type Took = [bool; 2];

impl Inherited {
    /// Those of these colours a block that takes `took` of them shows: what its definitions in colours are told apart by.
    fn taken(self, took: Took) -> (Colour, Colour) {
        (if took[0] { self.block } else { None }, if took[1] { self.layer0 } else { None })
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

/// Segments in a full circle: 7.5 degrees each, and at least three to an arc ([`arc_segments`]), so a drawn arc is one arc again.
const CIRCLE_SEGMENTS: f64 = 48.0;

/// How deep blocks may be placed inside blocks (INSERTs in a BLOCK): a file nested deeper is refused, as reading it would
/// run out of stack.
const MAX_BLOCK_DEPTH: usize = 64;

/// How many segments an arc turning `sweep` (radians, either way) is drawn with: one every 7.5 degrees (a sweep over a whole
/// number of them by no more than rounding leaves, a billionth of one, is that many), and at least three, the fewest
/// `daedalus_core::curve` takes for an arc: so an arc of 22.5 degrees or less is three, as one drawn with three is written.
fn arc_segments(sweep: f64) -> usize {
    // more than a whole turn (or not a number) would ask for any number of points: never more than a circle's
    let turn = sweep.abs().min(std::f64::consts::TAU);
    ((turn / (std::f64::consts::TAU / CIRCLE_SEGMENTS) - 1e-9).ceil() as usize).max(3)
}

/// Points along an arc from angle `a0` turning `sweep` (radians, either way, at most one whole turn) round `centre`, ends
/// included.
fn arc_points(centre: [f64; 3], r: f64, a0: f64, sweep: f64) -> Vec<[f64; 3]> {
    let n = arc_segments(sweep);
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

/// The most text, dimensions and guide points and lines read from one file, copies placed by blocks included: a block of
/// text placed in a grid of blocks would otherwise make any number of them.
const MAX_MARKS: usize = 100_000;

/// The most vertices, faces, lines and copies placed in them the definitions built again for copies of blocks in colours of
/// their own may hold in all (a block whose copies its shared definition cannot show is built once for each set of colours,
/// see [`Built`]): past it, a copy shows the first such definition of its block, and the notes say so. A small file could
/// otherwise ask for its largest block in every colour.
const MAX_RECOLOURED: usize = 1_000_000;

/// What a context holds besides geometry: text, dimensions and guides, in its own coordinates. The scene keeps these for the
/// whole model only, so a block's are placed with each copy of it.
#[derive(Default, Clone)]
struct Marks {
    labels: Vec<Label>,
    dims: Vec<Dimension>,
    guides: Vec<Guide>,
}

impl Marks {
    fn len(&self) -> usize {
        self.labels.len() + self.dims.len() + self.guides.len()
    }

    /// Each moved by `f` (a point) and `v` (a direction or an offset).
    fn map(&self, f: impl Fn([f64; 3]) -> [f64; 3], v: impl Fn([f64; 3]) -> [f64; 3]) -> Marks {
        Marks {
            labels: self.labels.iter().map(|l| Label { point: f(l.point), at: f(l.at), text: l.text.clone() }).collect(),
            dims: self.dims.iter().map(|d| Dimension { a: f(d.a), b: f(d.b), offset: v(d.offset) }).collect(),
            guides: self
                .guides
                .iter()
                .map(|g| match *g {
                    Guide::Point(p) => Guide::Point(f(p)),
                    Guide::Line(p, d) => Guide::Line(f(p), unit(v(d))),
                })
                .collect(),
        }
    }

    fn placed(&self, xf: &Xform) -> Marks {
        let o = xf.apply([0.0; 3]);
        self.map(
            |p| xf.apply(p),
            |d| {
                let q = xf.apply(d);
                [q[0] - o[0], q[1] - o[1], q[2] - o[2]]
            },
        )
    }

    fn append(&mut self, other: Marks) {
        self.labels.extend(other.labels);
        self.dims.extend(other.dims);
        self.guides.extend(other.guides);
    }
}

fn finite(p: [f64; 3]) -> bool {
    p.iter().all(|c| c.is_finite())
}

/// How near two points of one block (or of the model) are taken for one: a billionth of the size of what its lines and faces
/// span, and at least what rounding leaves at their distance from the origin (a hundred-billionth of it). So the end a reader
/// works out from an arc's centre, radius and angle is the corner of the line drawn to it, and two arcs end to end share their
/// end. Only the points they are drawn through count (an arc's and an ellipse's reach round their centre too, in their own
/// system), not text, blocks placed, directions or a polyline's and hatch's elevation point (0, 0, z), which would stretch it
/// to the origin.
fn weld_tolerance(ents: &[Ent]) -> f64 {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for e in ents {
        if e.or(67, 0.0) == 1.0 {
            continue; // in paper space: not read
        }
        // the code of each point's x (y ten on, z twenty on), and how far round it the entity reaches
        let (codes, r): (&[i32], f64) = match e.name.as_str() {
            "LINE" | "SPLINE" | "HATCH" => (&[10, 11], 0.0),
            "3DFACE" | "SOLID" | "TRACE" => (&[10, 11, 12, 13], 0.0),
            "ARC" | "CIRCLE" => (&[10], e.or(40, 0.0).abs()),
            "ELLIPSE" => (&[10], norm(e.point(11))),
            "LWPOLYLINE" => (&[10], 0.0),
            // a polyface mesh's face records hold no point
            "VERTEX" if e.flags() & 128 == 0 || e.flags() & 64 != 0 => (&[10], 0.0),
            _ => continue,
        };
        // a hatch's boundary starts at its count of loops (91), after its elevation point (its ellipse edges' axes, at 11,
        // count as points); a spline's tangents (12, 13) are not points
        let from = if e.name == "HATCH" { e.data.iter().position(|d| d.0 == 91).unwrap_or(e.data.len()) } else { 0 };
        for (code, v) in &e.data[from..] {
            let Some(axis) = codes.iter().find_map(|&c| [c, c + 10, c + 20].iter().position(|k| k == code)) else { continue };
            let Ok(x) = v.trim().parse::<f64>() else { continue };
            if (x - r).is_finite() && (x + r).is_finite() {
                lo[axis] = lo[axis].min(x - r);
                hi[axis] = hi[axis].max(x + r);
            }
        }
    }
    let (mut size, mut reach) = (0.0, 0.0f64);
    for a in 0..3 {
        if lo[a] <= hi[a] {
            size += (hi[a] - lo[a]).powi(2);
            reach = reach.max(lo[a].abs()).max(hi[a].abs());
        }
    }
    (size.sqrt() * 1e-9).max(reach * 1e-11)
}

/// A block's definitions, once it is built. A copy of a block is shown as SketchUp shows a painted component: its colour
/// from the INSERT (BYBLOCK's, or its layer's for BYLAYER on layer 0) is the copy's paint, which the faces and lines of the
/// block with no colour of their own show, so its copies are one component. Where a copy's colours do not come down to one
/// (it takes two different ones), or the block also holds what has no colour (colour 7, or a layer with none) and so would
/// show the paint too, the copy is a definition built in its colours instead, one for each set of them.
struct Built {
    /// The definition its copies share, built with no colour taken from an INSERT: what takes one has none, and shows the
    /// copy's paint. None when no copy can be shown so: a copy placed in the block takes two different colours, one of them
    /// from the block's own copy (that colour cannot be built into it); that definition is then placed nowhere, and
    /// dropped once the file is read.
    shared: Option<usize>,
    /// Which colours of its INSERT the block takes (BYBLOCK's, layer 0's).
    took: Took,
    /// Whether it holds what has no colour and takes none from what places it, which a copy's paint would cover.
    plain: bool,
    /// Its definitions built in the colours of an INSERT, by those colours where the block takes them (none where not, see
    /// [`Inherited::taken`]); each with whether it holds what has no colour (see `plain`).
    by_colours: HashMap<(Colour, Colour), (usize, bool)>,
    /// The first of those: what a copy shows past [`MAX_RECOLOURED`].
    first: Option<(usize, bool)>,
    /// Its vertices, faces, lines and copies placed: what one more definition in other colours holds.
    size: usize,
    /// Its text, dimensions and guides, in its own coordinates: placed with each copy.
    marks: Rc<Marks>,
    /// Why it was built in the colours of an INSERT (see [`Why`]).
    split: [bool; 3],
}

/// Why a block is built in the colours of an INSERT (see [`Built`]): a copy takes two different colours; the block holds what
/// has none, which a copy's paint would cover; a copy in it takes two different colours, one from what places the block.
#[derive(Clone, Copy)]
enum Why {
    TwoColours,
    NoColour,
    CopyInside,
}

impl Why {
    /// Why, as a note says it.
    fn words(self) -> &'static str {
        match self {
            Why::TwoColours => "its copies take two different colours from what places them (BYBLOCK's and layer 0's)",
            Why::NoColour => {
                "beside what takes the colour of what places it, it holds lines or faces of no colour, which a copy's paint \
                 would cover"
            }
            Why::CopyInside => "a copy of a block in it takes two different colours, one of them from what places it",
        }
    }
}

/// What the context being built has taken from the copy that places it, and what it holds.
#[derive(Clone, Copy, Default)]
struct Noted {
    /// Which colours of the INSERT placing it it takes (BYBLOCK's, layer 0's).
    took: Took,
    /// Whether it holds faces, lines or copies with no colour that take none from that INSERT (see [`Built::plain`]).
    plain: bool,
    /// Whether a copy placed in it takes two different colours, one of them from that INSERT (see [`Built::shared`]).
    mixed: bool,
}

/// How a copy of a block is shown: the definition it places (None: nothing is placed, only its text, while the block being
/// built cannot be shared, see [`Noted::mixed`]) and the colour it is painted.
#[derive(Clone, Copy)]
struct Shown {
    def: Option<usize>,
    paint: Colour,
}

impl Shown {
    /// The copy placed by `xf` on `layer`, when there is a definition to place.
    fn copy(self, xf: Xform, layer: u16) -> Option<Instance> {
        Some(Instance { def: self.def?, xf, hidden: false, layer, paint: self.paint.map(Paint::from), id: 0 })
    }
}

/// Reads blocks and entities into a scene.
struct Builder<'a> {
    blocks: &'a HashMap<String, Block>,
    /// The LAYER table's colours, by lower-case name.
    colours: &'a HashMap<String, Colour>,
    /// Each block's definitions once built: the one its copies share, and those built in the colours of a copy (see
    /// [`Built`]).
    built: HashMap<String, Built>,
    /// The blocks being built now, inside one another: an INSERT of one of them is of a block inside itself.
    building: Vec<String>,
    /// Whether the block being built now is built again, in other colours: what it holds was counted the first time
    /// (entities skipped, lines on lines, text, dimensions and guides, which it shares with the first definition).
    again: bool,
    /// Whether the block being built now is built as its shared definition (see [`Built`]).
    sharing: bool,
    /// What the context being built has taken from what places it, and holds, so far.
    noted: Noted,
    /// INSERTs of a block in colours of their own once the copies built in theirs hold [`MAX_RECOLOURED`]: shown in the
    /// colours of the first one built so.
    recoloured: usize,
    /// The vertices, faces, lines and copies placed of the definitions built again for copies in colours of their own.
    recoloured_size: usize,
    /// The definitions, each named after its block (`number_names` tells those of one block apart at the end).
    defs: Vec<Definition>,
    skipped: BTreeMap<String, usize>,
    /// The layers met besides "0", in the order met: layer `i + 1` of the scene.
    layers: Vec<String>,
    /// How many text, dimensions and guides have been made, copies included (at most [`MAX_MARKS`]).
    marks_made: usize,
    /// Lines that lay on a line already read on another layer: read once, on the first one's layer.
    overlaps: usize,
    /// How many INSERT copies have been made in all, so a file of many large grids is refused before they are all made
    /// (copies inside copies are counted once the scene is built, by `Scene::check_placed`).
    copies: usize,
}

impl<'a> Builder<'a> {
    fn skip(&mut self, what: String) {
        if !self.again {
            *self.skipped.entry(what).or_default() += 1;
        }
    }

    /// Adds `more` to `marks`, within [`MAX_MARKS`] for the whole file; what is past it is named. Nothing while a block is
    /// built again (`again`): its definition has the first one's.
    fn add_marks(&mut self, marks: &mut Marks, more: Marks) {
        let n = more.len();
        if n == 0 || self.again {
            return;
        }
        if self.marks_made + n > MAX_MARKS {
            *self.skipped.entry(format!("text, dimensions and guides past the first {MAX_MARKS}")).or_default() += n;
            return;
        }
        self.marks_made += n;
        marks.append(more);
    }

    /// The text, dimensions and guides of block `name`, placed by `xf`, added to `marks`; counted before they are copied, so a
    /// block of text placed many times is never copied past [`MAX_MARKS`].
    fn place_marks(&mut self, marks: &mut Marks, name: &str, xf: &Xform) {
        let Some(b) = self.built.get(name) else { return };
        let n = b.marks.len();
        if n == 0 || self.again {
            return;
        }
        if self.marks_made + n > MAX_MARKS {
            *self.skipped.entry(format!("text, dimensions and guides past the first {MAX_MARKS}")).or_default() += n;
            return;
        }
        let placed = b.marks.placed(xf);
        self.add_marks(marks, placed);
    }

    /// Text at `at` (if it is a finite point and the text not empty after cleaning).
    fn label(&mut self, marks: &mut Marks, name: &str, at: [f64; 3], text: String) {
        if text.trim().is_empty() {
            return;
        }
        if !finite(at) {
            self.skip(format!("{name} at a point that is not a finite number"));
            return;
        }
        self.add_marks(marks, Marks { labels: vec![Label { point: at, at, text }], ..Marks::default() });
    }

    fn guide(&mut self, marks: &mut Marks, name: &str, g: Guide) {
        let ok = match g {
            Guide::Point(p) => finite(p),
            Guide::Line(p, d) => finite(p) && finite(d) && d != [0.0; 3],
        };
        if !ok {
            self.skip(format!("{name} that is not a finite point or direction"));
            return;
        }
        let g = match g {
            Guide::Line(p, d) => Guide::Line(p, unit(d)),
            point => point,
        };
        self.add_marks(marks, Marks { guides: vec![g], ..Marks::default() });
    }

    /// A DIMENSION: linear ones measured along the line between their points (aligned, or rotated to that line) become
    /// dimensions; any other kind, and one with its own text, is drawn from the block the file draws it with (its name, and
    /// how it is shown).
    fn dimension(&mut self, marks: &mut Marks, e: &Ent, inherited: Inherited) -> Result<Option<(String, Shown)>, IoError> {
        const KINDS: [&str; 7] = ["rotated", "aligned", "angular", "diameter", "radius", "angular", "ordinate"];
        let kind = (e.flags() & 7) as usize;
        let (a, b, line) = (e.point(13), e.point(14), e.point(10));
        let own_text = e.s(1).map(str::trim).is_some_and(|t| !t.is_empty() && t != "<>");
        let along = sub(b, a);
        let len = dot(along, along).sqrt();
        let measured_between = match kind {
            1 => true,
            0 => {
                // rotated: measured along its angle (in its own system); a dimension when that is the line between the points
                let (s, c) = e.or(50, 0.0).to_radians().sin_cos();
                let dir = Ocs::of(e.normal()).world([c, s, 0.0]);
                len > 0.0 && (dot(along, dir).abs() / len - 1.0).abs() < 1e-9
            }
            _ => false,
        };
        if measured_between && !own_text && len > 0.0 && finite(a) && finite(b) && finite(line) {
            let d = [along[0] / len, along[1] / len, along[2] / len];
            let v = sub(line, a);
            let offset = sub(v, d.map(|x| x * dot(v, d)));
            self.add_marks(marks, Marks { dims: vec![Dimension { a, b, offset }], ..Marks::default() });
            return Ok(None);
        }
        let name = e.s(2).unwrap_or_default().trim().to_string();
        if name.is_empty() || !self.blocks.contains_key(&name) {
            self.skip(format!("DIMENSION ({}) without its block", KINDS.get(kind).unwrap_or(&"of no known kind")));
            return Ok(None);
        }
        Ok(self.placed(e, &name, inherited)?.map(|shown| (name, shown)))
    }

    /// The colour of the layer entity `e` is on, and which inherited colour that took: layer 0's inside a block is the layer
    /// of the INSERT that places it.
    fn layer_colour(&self, e: &Ent, inherited: Inherited) -> (Colour, Took) {
        match e.s(8).map(str::trim).filter(|n| !n.is_empty() && *n != "0") {
            None => (inherited.layer0, [false, true]),
            Some(name) => (self.colours.get(&name.to_lowercase()).copied().flatten(), [false; 2]),
        }
    }

    /// The colour entity `e` is drawn in, and which inherited colour that took: its true colour (420), else its colour number
    /// (62): BYLAYER (256, or none given) its layer's, BYBLOCK (0) the INSERT's that places its block.
    fn colour(&self, e: &Ent, inherited: Inherited) -> (Colour, Took) {
        if let Some(rgb) = true_colour(e) {
            return (Some(rgb), [false; 2]);
        }
        match e.f(62).filter(|c| c.is_finite()).map_or(256, |c| c as i64) {
            0 => (inherited.block, [true, false]),
            256 => self.layer_colour(e, inherited),
            n => (aci(u32::try_from(n.unsigned_abs()).unwrap_or(0)), [false; 2]),
        }
    }

    /// The colour a polyface mesh's face record gives its face, when it gives one of its own: its true colour, or a colour
    /// number other than BYLAYER (256, the mesh's layer: its face is on the mesh's layer anyway); else its face takes the
    /// mesh's colour.
    fn own_colour(&self, record: &Ent, inherited: Inherited) -> Option<(Colour, Took)> {
        let numbered = record.f(62).is_some_and(|c| c.is_finite() && c as i64 != 256);
        (true_colour(record).is_some() || numbered).then(|| self.colour(record, inherited))
    }

    fn take(&mut self, took: Took) {
        let t = &mut self.noted.took;
        *t = [t[0] || took[0], t[1] || took[1]];
    }

    /// Notes the colour a face or line was given, and which inherited colour that took: in a shared definition (see
    /// [`Built`]) one taken from the copy is left to the copy's paint; no colour otherwise stays none, which no paint may
    /// cover (see [`Noted::plain`]).
    fn note(&mut self, colour: Colour, took: Took) {
        self.take(took);
        if colour.is_none() && !(self.sharing && took != [false; 2]) {
            self.noted.plain = true;
        }
    }

    /// How a copy of block `name` placed by `e` (an INSERT or DIMENSION) in a context that inherits `inherited` is shown: the
    /// block takes `e`'s colour for BYBLOCK and `e`'s layer's for BYLAYER on layer 0. Where what it takes comes down to one
    /// colour, the copy is its shared definition painted that colour (or, in a shared definition being built, left to show
    /// the paint of the copy around it when that is where the colour comes from); where not, a definition built in its
    /// colours (see [`Built`]). A block that takes no colour and holds nothing of none is painted `e`'s own colour (a true
    /// colour or a number, not BYBLOCK's or its layer's), which nothing in it shows: the paint Daedalus writes for a copy
    /// of a component whose faces and lines all have a colour. None (and named in the skipped list) when the block is
    /// missing or places itself.
    fn placed(&mut self, e: &Ent, name: &str, inherited: Inherited) -> Result<Option<Shown>, IoError> {
        let (block, through_block) = self.colour(e, inherited);
        let (layer0, through_layer) = self.layer_colour(e, inherited);
        match self.known(name) {
            None => return Ok(None),
            Some(false) => {
                let (d, marks, noted) = self.read_block(name, Inherited::default(), true)?;
                self.shared(name, d, marks, noted);
            }
            Some(true) => {}
        }
        let b = &self.built[name];
        let (shared, took, plain) = (b.shared, b.took, b.plain);
        // each colour the block takes: what it is, and whether it is the colour of the copy being built around it (in a
        // shared definition, where it is that copy's paint), with which colour of that copy it is
        let around = |through: Took| self.sharing && through != [false; 2];
        let taken: Vec<(Colour, bool, Took)> = [(took[0], block, through_block), (took[1], layer0, through_layer)]
            .into_iter()
            .filter(|t| t.0)
            .map(|(_, c, through)| (c, around(through), through))
            .collect();
        let one = taken.windows(2).all(|w| (w[0].0, w[0].1) == (w[1].0, w[1].1));
        let from_around = taken.iter().filter(|t| t.1).fold([false; 2], |a, t| [a[0] || t.2[0], a[1] || t.2[1]]);
        let shown = match (one, taken.first().map(|t| (t.0, t.1)), shared) {
            // nothing taken: shared, painted the INSERT's own colour when it holds nothing of no colour (nothing shows the
            // paint then), else showing what is around it
            (true, None, Some(d)) => {
                self.noted.plain |= plain;
                Shown { def: Some(d), paint: if plain || !coloured_itself(e) { None } else { block } }
            }
            // only the paint of the copy around: shared, showing it
            (true, Some((_, true)), Some(d)) => {
                self.take(from_around);
                self.noted.plain |= plain;
                Shown { def: Some(d), paint: None }
            }
            // one colour: shared, painted it, unless the block holds what has no colour (which would show it too)
            (true, Some((Some(c), false)), Some(d)) if !plain => Shown { def: Some(d), paint: Some(c) },
            // no colour: shared, what takes one showing what is around it, so the context holds what has none
            (true, Some((None, false)), Some(d)) => {
                self.noted.plain = true;
                Shown { def: Some(d), paint: None }
            }
            // the paint of the copy around and another colour: no definition can be built for it here
            _ if from_around != [false; 2] => {
                self.take(from_around);
                self.noted.mixed = true;
                Shown { def: None, paint: None }
            }
            _ => {
                let inherited = Inherited { block, layer0 };
                let why = match (one, shared) {
                    (false, _) => Why::TwoColours,
                    (true, Some(_)) => Why::NoColour,
                    (true, None) => Why::CopyInside,
                };
                let made = match self.in_colours(name, inherited, why) {
                    Some(made) => made,
                    None => {
                        let (d, _, noted) = self.read_block(name, inherited, false)?;
                        self.baked(name, inherited, (d, noted.plain));
                        (d, noted.plain)
                    }
                };
                self.noted.plain |= made.1;
                Shown { def: Some(made.0), paint: None }
            }
        };
        Ok(Some(shown))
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

    /// The geometry, blocks placed, text, dimensions and guides of `ents` (a block's, or the model's), in a context that
    /// takes `inherited` from the INSERT that places it.
    fn context(&mut self, ents: &[Ent], inherited: Inherited) -> Result<(Context, Marks), IoError> {
        let mut mesh = Mesh::new();
        let mut w = Welder::within(weld_tolerance(ents));
        let mut instances = Vec::new();
        let mut marks = Marks::default();
        // each loose line read so far, by its ends, with its layer
        let mut seen: HashMap<[u32; 2], u16> = HashMap::new();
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
            // VERTEX and SEQEND belong to the POLYLINE or INSERT before them; ATTDEF is a block's attribute template, shown
            // through the ATTRIB of each INSERT, unless it is constant (the same in every copy)
            if matches!(e.name.as_str(), "VERTEX" | "SEQEND") || (e.name == "ATTDEF" && e.flags() & 2 == 0) {
                continue;
            }
            // an attribute that is not shown
            if matches!(e.name.as_str(), "ATTRIB" | "ATTDEF") && e.flags() & 1 != 0 {
                continue;
            }
            if e.or(67, 0.0) == 1.0 {
                self.skip(format!("{} in paper space", e.name));
                continue;
            }
            let layer = self.layer_of(e);
            let (faces_before, lines_before) = (mesh.faces.len(), mesh.lines.len());
            // faces given a colour of their own (a polyface mesh's face records), after the one the entity gives
            let mut own: Vec<(usize, Colour)> = Vec::new();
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
                        // any number of whole turns either way is the same angle: counter-clockwise from the start to the
                        // end, less than a turn (the same angle twice is a whole circle)
                        let Some(s) = shapes::sweep(e.or(50, 0.0).to_radians(), e.or(51, 360.0).to_radians()) else {
                            self.skip("ARC with an angle that is not a finite number".into());
                            continue;
                        };
                        s
                    };
                    let mut pts = arc_points(c, r, a0, sweep);
                    if e.name == "CIRCLE" {
                        pts.pop(); // the last point is the first
                    }
                    let ocs = Ocs::of(e.normal());
                    let ids: Vec<u32> = pts.iter().map(|&p| w.computed(&mut mesh, ocs.world(p))).collect();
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
                        for (f, record) in (faces_before..).zip(polyface(&mut mesh, &mut w, verts)) {
                            if let Some((colour, took)) = self.own_colour(record, inherited) {
                                self.note(colour, took);
                                own.push((f, colour));
                            }
                        }
                    } else if flags & 16 != 0 {
                        if !polygon_mesh(&mut mesh, &mut w, e, verts) {
                            self.skip("POLYLINE (polygon mesh) whose vertices do not fill its rows and columns".into());
                        }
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
                    if let Some((name, shown, xfs)) = self.insert(e, inherited)? {
                        for xf in xfs {
                            self.place_marks(&mut marks, &name, &xf);
                            instances.extend(shown.copy(xf, layer));
                        }
                    }
                }
                "DIMENSION" => {
                    if let Some((name, shown)) = self.dimension(&mut marks, e, inherited)? {
                        self.place_marks(&mut marks, &name, &Xform::IDENTITY);
                        instances.extend(shown.copy(Xform::IDENTITY, layer));
                    }
                }
                "ELLIPSE" => match shapes::ellipse(e) {
                    Some((pts, whole)) => {
                        let ids: Vec<u32> = pts.iter().map(|&p| w.computed(&mut mesh, p)).collect();
                        chain(&mut mesh, &ids, whole);
                    }
                    None => self.skip("ELLIPSE with no size or an angle that is not a finite number".into()),
                },
                "SPLINE" => match shapes::spline(e) {
                    Some((pts, closed)) => {
                        let ids: Vec<u32> = pts.iter().map(|&p| w.computed(&mut mesh, p)).collect();
                        chain(&mut mesh, &ids, closed && ids.first() != ids.last());
                    }
                    None => self.skip("SPLINE whose knots, control points or fit points make no curve".into()),
                },
                "SOLID" | "TRACE" => {
                    // corners 1, 2, 4, 3 in order round (a triangle when the fourth is the third), in its own system
                    let ocs = Ocs::of(e.normal());
                    let corners = [10, 11, 13, 12].map(|c| ocs.world(e.point(c)));
                    add_corners(&mut mesh, &mut w, &corners);
                }
                "HATCH" => match shapes::hatch_loops(e) {
                    Some(loops) => hatch(&mut mesh, &mut w, e, loops),
                    None => self.skip("HATCH whose boundary cannot be read".into()),
                },
                "TEXT" | "ATTRIB" | "ATTDEF" => {
                    // aligned or fitted text is placed by its second point
                    let justified = e.or(72, 0.0) != 0.0 || e.or(73, 0.0) != 0.0 || (e.name != "TEXT" && e.or(74, 0.0) != 0.0);
                    let at = if justified && e.f(11).is_some() { e.point(11) } else { e.point(10) };
                    let at = Ocs::of(e.normal()).world(at);
                    let text = shapes::plain_text(e.s(1).unwrap_or_default());
                    let name = e.name.clone();
                    self.label(&mut marks, &name, at, text);
                }
                "MTEXT" => {
                    let raw: String = e.data.iter().filter(|d| d.0 == 3 || d.0 == 1).map(|d| d.1.as_str()).collect();
                    self.label(&mut marks, "MTEXT", e.point(10), shapes::mtext(&raw));
                }
                "POINT" => self.guide(&mut marks, "POINT", Guide::Point(e.point(10))),
                "XLINE" | "RAY" => {
                    let name = e.name.clone();
                    self.guide(&mut marks, &name, Guide::Line(e.point(10), e.point(11)))
                }
                other => self.skip(other.to_string()),
            }
            let overlaps = drop_repeated_lines(&mut mesh, lines_before, layer, &mut seen);
            if !self.again {
                self.overlaps += overlaps;
            }
            put_on_layer(&mut mesh, faces_before, lines_before, layer);
            if mesh.faces.len() > faces_before || mesh.lines.len() > lines_before {
                let (colour, took) = self.colour(e, inherited);
                // what shows the entity's colour: its lines, and its faces with none of their own
                if mesh.lines.len() > lines_before || mesh.faces.len() - faces_before > own.len() {
                    self.note(colour, took);
                }
                for f in faces_before..mesh.faces.len() {
                    mesh.set_color(f, colour.map(Paint::from));
                }
                for (f, colour) in own {
                    mesh.set_color(f, colour.map(Paint::from));
                }
                // each line new (one on a line read before was taken out above), so listed as it is
                if let Some(rgb) = colour {
                    mesh.edge_colors.extend(mesh.lines[lines_before..].iter().map(|&[a, b]| ([a.min(b), a.max(b)], rgb)));
                }
            }
        }
        Ok((Context { mesh, instances }, marks))
    }

    /// Whether block `name`'s shared definition (see [`Built`]) is built yet; None (and named in the skipped list) when the
    /// block is missing or places itself.
    fn known(&mut self, name: &str) -> Option<bool> {
        if !self.blocks.contains_key(name) {
            self.skip(format!("INSERT of the missing block {name}"));
            return None;
        }
        if self.building.iter().any(|b| b == name) {
            self.skip(format!("INSERT of block {name} inside itself"));
            return None;
        }
        Some(self.built.contains_key(name))
    }

    /// Notes definition `d`, block `name` read to be shared (see [`Built`]), with its text, dimensions and guides, and what
    /// it took and holds: it is not shared when a copy in it took two different colours (see [`Noted::mixed`]).
    fn shared(&mut self, name: &str, d: usize, marks: Marks, noted: Noted) {
        let c = &self.defs[d].ctx;
        let size = c.mesh.positions.len() + c.mesh.faces.len() + c.mesh.lines.len() + c.instances.len();
        let b = Built {
            shared: (!noted.mixed).then_some(d),
            took: noted.took,
            plain: noted.plain,
            by_colours: HashMap::new(),
            first: None,
            size,
            marks: Rc::new(marks),
            split: [false; 3],
        };
        self.built.insert(name.to_string(), b);
    }

    /// Block `name`'s definition already built in the colours `inherited` gives it where it takes them, for a copy its shared
    /// one cannot show (`why`), with whether it holds what has no colour. None when there is none yet and one may be built:
    /// the first always, the others until they hold [`MAX_RECOLOURED`]; past that, the first (counted in `recoloured`).
    fn in_colours(&mut self, name: &str, inherited: Inherited, why: Why) -> Option<(usize, bool)> {
        let b = self.built.get_mut(name).expect("a block's shared definition is read before a copy of it in its colours");
        b.split[why as usize] = true;
        if let Some(&made) = b.by_colours.get(&inherited.taken(b.took)) {
            return Some(made);
        }
        let first = b.first?;
        if self.recoloured_size + b.size > MAX_RECOLOURED {
            self.recoloured += 1;
            return Some(first);
        }
        self.recoloured_size += b.size;
        None
    }

    /// Notes definition `made` (with whether it holds what has no colour), block `name` read in the colours `inherited`
    /// gives it, among its definitions by colours.
    fn baked(&mut self, name: &str, inherited: Inherited, made: (usize, bool)) {
        let b = self.built.get_mut(name).expect("a block's shared definition is read before a copy of it in its colours");
        b.by_colours.insert(inherited.taken(b.took), made);
        b.first.get_or_insert(made);
    }

    /// Block `name` read in a context that takes `inherited` from what places it, to be shared (`sharing`, see [`Built`]) or
    /// in the colours of a copy, and added to the definitions: its number, its text, dimensions and guides, and what it took
    /// and holds. Read in the colours of a copy, it is read again (see [`Builder::again`]). Blocks nested deeper than
    /// [`MAX_BLOCK_DEPTH`] refuse the file.
    fn read_block(&mut self, name: &str, inherited: Inherited, sharing: bool) -> Result<(usize, Marks, Noted), IoError> {
        if self.building.len() >= MAX_BLOCK_DEPTH {
            return Err(IoError::Parse(format!("DXF blocks are placed inside each other more than {MAX_BLOCK_DEPTH} deep")));
        }
        let blocks: &'a HashMap<String, Block> = self.blocks;
        self.building.push(name.to_string());
        let outer =
            (std::mem::take(&mut self.noted), std::mem::replace(&mut self.again, !sharing), std::mem::replace(&mut self.sharing, sharing));
        let made = self.context(&blocks[name].ents, inherited);
        let noted = std::mem::replace(&mut self.noted, outer.0);
        self.again = outer.1;
        self.sharing = outer.2;
        self.building.pop();
        self.define(name, made, noted)
    }

    /// Block `name`'s definition, of what [`Builder::context`] `made` of it, added to the definitions: its number, its text,
    /// dimensions and guides, and `noted`. Kept out of `read_block`, so a definition being made takes no room on the stack
    /// of every block read inside another.
    fn define(&mut self, name: &str, made: Result<(Context, Marks), IoError>, noted: Noted) -> Result<(usize, Marks, Noted), IoError> {
        let (ctx, marks) = made?;
        self.defs.push(Definition {
            name: name.to_string(),
            // an anonymous block (a name starting with *: a dimension's or a hatch's drawing, a dynamic block's copy) is
            // one thing drawn, not a part to reuse: a group
            component: !name.starts_with('*'),
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx,
        });
        Ok((self.defs.len() - 1, marks, noted))
    }

    /// An INSERT: its block (its name, and how a copy is shown) placed with the insertion point, scale and rotation; with
    /// columns and rows (what AutoCAD calls MINSERT), one copy in each place of the grid, the grid turned with the block. A
    /// block that places itself, or one that is missing, is named in the skipped list; a grid of more copies than a model may
    /// hold refuses the file.
    fn insert(&mut self, e: &Ent, inherited: Inherited) -> Result<Option<(String, Shown, Vec<Xform>)>, IoError> {
        let count = |code: i32| {
            let n = e.or(code, 1.0);
            if n.is_finite() && n >= 1.0 {
                n.min(1e12) as usize
            } else {
                1
            }
        };
        let (cols, rows) = (count(70), count(71));
        let grid = cols.saturating_mul(rows);
        if grid > MAX_PLACED_COPIES {
            return Err(IoError::Parse(format!(
                "a DXF INSERT asks for {cols} x {rows} copies of a block, more than the {MAX_PLACED_COPIES} a model may hold"
            )));
        }
        self.copies += grid;
        if self.copies > MAX_PLACED_COPIES {
            return Err(IoError::Parse(format!("the DXF places more than the {MAX_PLACED_COPIES} copies of blocks a model may hold")));
        }
        let name = e.s(2).unwrap_or_default().to_string();
        let Some(shown) = self.placed(e, &name, inherited)? else { return Ok(None) };
        let base = self.blocks[&name].base;
        let (sx, sy, sz) = (e.or(41, 1.0), e.or(42, 1.0), e.or(43, 1.0));
        let (sin, cos) = e.or(50, 0.0).to_radians().sin_cos();
        let (dx, dy) = (e.or(44, 0.0), e.or(45, 0.0));
        let ins = e.point(10);
        let normal = e.normal();
        let mut out = Vec::with_capacity(cols * rows);
        for r in 0..rows {
            for c in 0..cols {
                let ocs = Ocs::of(normal);
                let (gx, gy) = (c as f64 * dx, r as f64 * dy);
                // p' = OCS * (Rz * (S * (p - base) + grid) + insertion)
                let to = Xform::from_fn(|p| {
                    let q = [(p[0] - base[0]) * sx + gx, (p[1] - base[1]) * sy + gy, (p[2] - base[2]) * sz];
                    let rot = [q[0] * cos - q[1] * sin, q[0] * sin + q[1] * cos, q[2]];
                    ocs.world([rot[0] + ins[0], rot[1] + ins[1], rot[2] + ins[2]])
                });
                out.push(to);
            }
        }
        Ok(Some((name, shown, out)))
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

/// Takes out the loose lines an entity just added (those after `lines`) that lie on a line read before, by their ends; one on
/// another layer than the first is counted (the number returned), as it is read once, on the first one's layer.
fn drop_repeated_lines(mesh: &mut Mesh, lines: usize, layer: u16, seen: &mut HashMap<[u32; 2], u16>) -> usize {
    let mut overlaps = 0;
    let new: Vec<[u32; 2]> = mesh.lines.drain(lines..).collect();
    for l in new {
        let key = if l[0] < l[1] { l } else { [l[1], l[0]] };
        match seen.get(&key) {
            Some(&first) => {
                if first != layer {
                    overlaps += 1;
                }
            }
            None => {
                seen.insert(key, layer);
                mesh.lines.push(l);
            }
        }
    }
    overlaps
}

/// A face through `corners` (welded, a corner repeated taken out): split in two along its first diagonal when the four do
/// not lie in one plane.
fn add_corners(mesh: &mut Mesh, w: &mut Welder, corners: &[[f64; 3]]) {
    let mut idx: Vec<u32> = Vec::new();
    for &p in corners {
        let i = w.vertex(mesh, p);
        if idx.last() != Some(&i) && !(idx.len() >= 2 && idx[0] == i) {
            idx.push(i);
        }
    }
    if idx.len() > 1 && idx.first() == idx.last() {
        idx.pop();
    }
    if idx.len() == 4 {
        let p: [[f64; 3]; 4] = [0, 1, 2, 3].map(|k| mesh.positions[idx[k] as usize]);
        let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        let size = dot(sub(p[2], p[0]), sub(p[2], p[0])).sqrt().max(1e-12);
        let nl = dot(n, n).sqrt();
        if nl == 0.0 || (dot(sub(p[3], p[0]), n) / nl).abs() > 1e-9 * size.max(1.0) {
            mesh.add_face(vec![idx[0], idx[1], idx[2]]);
            mesh.add_face(vec![idx[0], idx[2], idx[3]]);
            return;
        }
    }
    if idx.len() >= 3 {
        mesh.add_face(idx);
    }
}

/// A polygon mesh POLYLINE: M rows of N vertices (codes 71 and 72; a smoothed one by its fitted vertices, 73 by 74), closed
/// across its rows and columns by flags 1 and 32, as four-sided faces. Whether its vertices fill the grid.
fn polygon_mesh(mesh: &mut Mesh, w: &mut Welder, e: &Ent, verts: &[Ent]) -> bool {
    let dim = |c: i32| {
        let n = e.or(c, 0.0);
        if n.is_finite() && n >= 0.0 {
            n.min(1e9) as usize
        } else {
            0
        }
    };
    let (m, n) = (dim(71), dim(72));
    let (ms, ns) = (dim(73), dim(74));
    let fitted: Vec<&Ent> = verts.iter().filter(|v| v.flags() & 16 == 0).collect();
    let all: Vec<&Ent> = verts.iter().collect();
    let (pts, m, n) = if m.saturating_mul(n) == all.len() {
        (all, m, n)
    } else if m.saturating_mul(n) == fitted.len() {
        (fitted, m, n)
    } else if ms >= 2 && ns >= 2 && ms.saturating_mul(ns) == fitted.len() {
        (fitted, ms, ns)
    } else {
        return false;
    };
    if m < 2 || n < 2 {
        return false;
    }
    let flags = e.flags();
    let (wrap_m, wrap_n) = (flags & 1 != 0, flags & 32 != 0);
    let ids: Vec<[f64; 3]> = pts.iter().map(|v| v.point(10)).collect();
    let at = |i: usize, j: usize| ids[(i % m) * n + (j % n)];
    for i in 0..(if wrap_m { m } else { m - 1 }) {
        for j in 0..(if wrap_n { n } else { n - 1 }) {
            add_corners(mesh, w, &[at(i, j), at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)]);
        }
    }
    true
}

/// A HATCH: each outline among its boundary loops a face, with the loops inside it as holes, in the hatch's own system at its
/// elevation; outlines run counter-clockwise round its extrusion direction and holes the other way.
fn hatch(mesh: &mut Mesh, w: &mut Welder, e: &Ent, loops: Vec<Vec<[f64; 3]>>) {
    let loops: Vec<Vec<[f64; 3]>> = loops.into_iter().filter(|l| l.len() >= 3 && shapes::area(l).abs() > 0.0).collect();
    let ocs = Ocs::of(e.normal());
    let z = e.or(30, 0.0);
    let ring = |mesh: &mut Mesh, w: &mut Welder, l: &[[f64; 3]], ccw: bool| -> Vec<u32> {
        let mut pts = l.to_vec();
        if (shapes::area(&pts) > 0.0) != ccw {
            pts.reverse();
        }
        let mut ids: Vec<u32> = Vec::new();
        for p in pts {
            let i = w.vertex(mesh, ocs.world([p[0], p[1], z]));
            if ids.last() != Some(&i) {
                ids.push(i);
            }
        }
        if ids.len() > 1 && ids.first() == ids.last() {
            ids.pop();
        }
        ids
    };
    for (o, holes) in shapes::outlines(&loops) {
        let outline = ring(mesh, w, &loops[o], true);
        if outline.len() < 3 {
            continue;
        }
        let holes: Vec<Vec<u32>> = holes.iter().map(|&h| ring(mesh, w, &loops[h], false)).filter(|h| h.len() >= 3).collect();
        mesh.add_face(outline);
        if !holes.is_empty() {
            let f = mesh.faces.len() - 1;
            mesh.set_holes(f, holes);
        }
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

/// A polyline's segments as loose lines: straight, or arcs where a vertex has a bulge (the corners between its ends worked
/// out). Points are in the entity's own system.
fn trace(mesh: &mut Mesh, w: &mut Welder, pts: &[([f64; 3], f64)], closed: bool, ocs: &Ocs) {
    let segments = if closed { pts.len() } else { pts.len().saturating_sub(1) };
    for k in 0..segments {
        let (p, bulge) = pts[k];
        let q = pts[(k + 1) % pts.len()].0;
        let along = bulge_points(p, q, bulge);
        let last = along.len() - 1;
        let ids: Vec<u32> = along
            .into_iter()
            .enumerate()
            .map(|(i, c)| if i == 0 || i == last { w.vertex(mesh, ocs.world(c)) } else { w.computed(mesh, ocs.world(c)) })
            .collect();
        chain(mesh, &ids, false);
    }
}

/// A `3DFACE`: three or four corners (a triangle repeats one). Bit `1 << k` of its flags (group code 70) hides the edge from
/// corner `k` to the next; such an edge is noted in the mesh's seams, for [`join_invisible`] to settle.
fn face(mesh: &mut Mesh, w: &mut Welder, e: &Ent) {
    let corners: Vec<u32> = (0..4).map(|k| w.vertex(mesh, [e.or(10 + k, 0.0), e.or(20 + k, 0.0), e.or(30 + k, 0.0)])).collect();
    let mut idx: Vec<u32> = Vec::new();
    for &i in &corners {
        if idx.last() != Some(&i) {
            idx.push(i);
        }
    }
    if idx.len() > 1 && idx.first() == idx.last() {
        idx.pop();
    }
    if idx.len() >= 3 {
        let flags = e.flags();
        for k in 0..4 {
            let (a, b) = (corners[k], corners[(k + 1) % 4]);
            if a != b && flags & (1 << k) != 0 {
                mesh.seams.push([a, b]);
            }
        }
        mesh.add_face(idx);
    }
}

/// A polyface mesh: vertex records, then face records that number them from 1 (a negative number marks the edge that starts
/// at that vertex invisible; the vertex is still used). Invisible edges are noted in the mesh's seams, as [`face`] does.
/// Returns the face record of each face made, in order (a record may give its face a colour of its own).
fn polyface<'e>(mesh: &mut Mesh, w: &mut Welder, verts: &'e [Ent]) -> Vec<&'e Ent> {
    let mut points = Vec::new();
    let mut faces: Vec<(Vec<i32>, &Ent)> = Vec::new();
    for v in verts {
        let flags = v.flags();
        if flags & 128 != 0 && flags & 64 == 0 {
            let f: Vec<i32> =
                v.data.iter().filter(|d| (71..=74).contains(&d.0)).filter_map(|d| d.1.parse().ok()).filter(|&i| i != 0).collect();
            faces.push((f, v));
        } else {
            points.push(v.point(10));
        }
    }
    let base: Vec<u32> = points.iter().map(|&p| w.vertex(mesh, p)).collect();
    let mut made = Vec::new();
    for (f, record) in faces {
        let idx: Vec<(u32, bool)> = f.iter().filter_map(|&i| base.get(i.unsigned_abs() as usize - 1).map(|&v| (v, i < 0))).collect();
        if idx.len() >= 3 {
            for k in 0..idx.len() {
                let ((a, hide), b) = (idx[k], idx[(k + 1) % idx.len()].0);
                if hide && a != b {
                    mesh.seams.push([a, b]);
                }
            }
            mesh.add_face(idx.iter().map(|p| p.0).collect());
            made.push(record);
        }
    }
    made
}

/// Settles the invisible edges [`face`] and [`polyface`] noted (once per face that hides one): an edge between two faces that
/// both hide it is a seam, any other is drawn (a face's own border, or an edge another face draws). Faces in one plane are
/// then joined across their seams, so a face written as triangles is one face again (with its holes); a seam between faces
/// at an angle stays, a soft edge. The layers of the edges joined away go too.
fn join_invisible(mesh: &mut Mesh) {
    if mesh.seams.is_empty() {
        return;
    }
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut marks: HashMap<(u32, u32), usize> = HashMap::new();
    for &[a, b] in &mesh.seams {
        *marks.entry(key(a, b)).or_default() += 1;
    }
    let mut uses: HashMap<(u32, u32), usize> = HashMap::new();
    for (_, a, b) in mesh.face_edges() {
        if marks.contains_key(&key(a, b)) {
            *uses.entry(key(a, b)).or_default() += 1;
        }
    }
    let mut seams: Vec<[u32; 2]> =
        marks.iter().filter(|(e, &n)| uses.get(e).is_some_and(|&u| u >= 2 && n >= u)).map(|(&(a, b), _)| [a, b]).collect();
    seams.sort_unstable();
    mesh.seams = seams;
    mesh.join_seamed_faces();
    let edges: HashSet<(u32, u32)> = mesh.edges().into_iter().chain(mesh.lines.iter().map(|&[a, b]| key(a, b))).collect();
    mesh.edge_layers.retain(|&([a, b], _)| edges.contains(&key(a, b)));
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

/// Drops the definitions nothing placed in `scene` places (a block's shared definition whose copies were all built in their
/// own colours, see [`Built`]), numbering the rest again in their order.
fn keep_placed(scene: &mut Scene) {
    let mut kept = vec![false; scene.defs.len()];
    let mut waiting: Vec<usize> = scene.root.instances.iter().map(|i| i.def).collect();
    while let Some(d) = waiting.pop() {
        if !std::mem::replace(&mut kept[d], true) {
            waiting.extend(scene.defs[d].ctx.instances.iter().map(|i| i.def));
        }
    }
    let mut number = vec![0; kept.len()];
    let mut n = 0;
    for (d, &k) in kept.iter().enumerate() {
        number[d] = n;
        n += usize::from(k);
    }
    let defs = std::mem::take(&mut scene.defs);
    scene.defs = defs.into_iter().zip(&kept).filter(|(_, k)| **k).map(|(d, _)| d).collect();
    for c in std::iter::once(&mut scene.root).chain(scene.defs.iter_mut().map(|d| &mut d.ctx)) {
        for i in &mut c.instances {
            i.def = number[i.def];
        }
    }
}

/// A note for each block that opens as more than one component (see [`Built`]), saying why, by the block's name; before
/// [`number_names`] tells its definitions apart.
fn split_notes(built: &HashMap<String, Built>, scene: &Scene) -> Vec<String> {
    let mut defs: HashMap<&str, usize> = HashMap::new();
    for d in &scene.defs {
        *defs.entry(d.name.as_str()).or_default() += 1;
    }
    let mut split: Vec<(&String, [bool; 3])> = built.iter().filter(|(_, b)| b.split != [false; 3]).map(|(n, b)| (n, b.split)).collect();
    split.sort();
    split
        .into_iter()
        .filter_map(|(name, split)| {
            let n = defs.get(name.as_str()).copied().unwrap_or(0);
            let why: Vec<&str> =
                [Why::TwoColours, Why::NoColour, Why::CopyInside].into_iter().filter(|&w| split[w as usize]).map(Why::words).collect();
            (n > 1)
                .then(|| format!("block {name} opens as {n} components, one for each set of colours its copies show: {}", why.join("; ")))
        })
        .collect()
}

/// Tells the definitions of one block apart: the first keeps the block's name, the others are named as SketchUp names a copy
/// of a component made unique (`B#2`, `B#3`), past the names of the file's blocks.
fn number_names(scene: &mut Scene, blocks: &HashMap<String, Block>) {
    let mut next: HashMap<String, usize> = HashMap::new();
    for d in &mut scene.defs {
        match next.get_mut(&d.name) {
            None => {
                next.insert(d.name.clone(), 2);
            }
            Some(n) => {
                while blocks.contains_key(&format!("{}#{n}", d.name)) {
                    *n += 1;
                }
                d.name = format!("{}#{n}", d.name);
                *n += 1;
            }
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
    let mut b = Builder {
        blocks: &file.blocks,
        colours: &file.colours,
        built: HashMap::new(),
        building: Vec::new(),
        again: false,
        sharing: false,
        noted: Noted::default(),
        recoloured: 0,
        recoloured_size: 0,
        defs: Vec::new(),
        skipped: BTreeMap::new(),
        layers: Vec::new(),
        marks_made: 0,
        overlaps: 0,
        copies: 0,
    };
    // outside a block, BYBLOCK is white or black (no colour), and layer 0 has its own colour
    let model = Inherited { block: None, layer0: file.colours.get("0").copied().flatten() };
    let (root, marks) = b.context(&file.model, model)?;
    let mut scene = Scene { root, defs: b.defs, ..Scene::default() };
    keep_placed(&mut scene);
    let split = split_notes(&b.built, &scene);
    number_names(&mut scene, &file.blocks);
    for c in std::iter::once(&mut scene.root).chain(scene.defs.iter_mut().map(|d| &mut d.ctx)) {
        join_invisible(&mut c.mesh);
    }
    for name in &b.layers {
        let mut layer = Layer::new(name.clone(), !file.off.contains(&name.to_lowercase()), scene.layers.len());
        if let Some(rgb) = file.colours.get(&name.to_lowercase()).copied().flatten() {
            layer.color = rgb;
        }
        scene.layers.push(layer);
    }
    let zero = ["0".to_string(), LAYER0.to_lowercase()];
    scene.layers[0].visible = !zero.iter().any(|n| file.off.contains(n));
    if let Some(rgb) = zero.iter().find_map(|n| file.colours.get(n).copied().flatten()) {
        scene.layers[0].color = rgb;
    }
    scene.sync_layers();
    let skipped: Vec<String> = b.skipped.iter().map(|(n, k)| format!("{k} {n}")).collect();
    let empty = scene.root.mesh.faces.is_empty() && scene.root.mesh.lines.is_empty() && scene.root.instances.is_empty() && marks.len() == 0;
    if empty {
        let said = if skipped.is_empty() { String::new() } else { format!(" (not read: {})", skipped.join(", ")) };
        return Err(IoError::Parse(format!("DXF contains no geometry Daedalus reads{said}")));
    }
    scene.check_placed().map_err(IoError::Parse)?;
    // a drawing that names no units ($INSUNITS 0) follows $MEASUREMENT: 0 imperial, in inches; 1 metric, in millimetres
    let insunits = match (file.insunits.filter(|&u| u != 0), file.measurement) {
        (Some(u), _) => Some(u),
        (None, Some(0)) => Some(1),
        (None, Some(1)) => Some(4),
        _ => None,
    };
    let k = insunits.map_or(1.0, unit_metres);
    if k != 1.0 {
        scale_context(&mut scene.root, k);
        for d in &mut scene.defs {
            scale_context(&mut d.ctx, k);
        }
    }
    let scaled = |p: [f64; 3]| p.map(|x| x * k);
    let marks = marks.map(scaled, scaled);
    scene.notes.labels = marks.labels;
    scene.notes.dims = marks.dims;
    scene.notes.guides = marks.guides;
    let mut notes = split;
    if b.overlaps > 0 {
        notes.push(format!(
            "{} line{} lay on a line on another layer and {} read once, on the first one's layer",
            b.overlaps,
            if b.overlaps == 1 { "" } else { "s" },
            if b.overlaps == 1 { "was" } else { "were" }
        ));
    }
    if b.recoloured > 0 {
        notes.push(if b.recoloured == 1 {
            "1 copy of a block opened as a component for each set of colours shows the first one's colours (too many copies in \
             colours of their own)"
                .into()
        } else {
            format!(
                "{} copies of blocks opened as a component for each set of colours show the first one's colours (too many copies in \
                 colours of their own)",
                b.recoloured
            )
        });
    }
    if insunits.is_none() {
        notes.push("the drawing names no units ($INSUNITS or $MEASUREMENT), so its lengths are read as metres".into());
    }
    Ok(Read { scene, units: insunits.and_then(shown_units), skipped, notes })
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

/// A DXF file [`write_scene`] made, and what it could not hold of the model, one line each in plain words.
pub struct Written {
    pub text: String,
    pub left_out: Vec<String>,
}

/// Writes `mesh` as [`write_scene`] writes a model's loose geometry, with no header: plain numbers, in metres. `names` are the
/// scene's layers by number (`Scene::layers`): layer 0 is always "0", and a layer without a name here is written as
/// `Layer<number>`.
pub fn write(mesh: &Mesh, names: &[String]) -> String {
    Writer::new(&Scene::from_mesh(mesh.clone()), names.to_vec(), None).finish().text
}

/// Writes a model as DXF in `units` (feet and inches as feet), named in a `$INSUNITS` header so a reader, Daedalus too, scales
/// it back.
///
/// - Each face as one `3DFACE` when it is a triangle or a convex quad without holes, else as triangles whose edges inside the
///   face are invisible (flag 70), as are soft edges and hidden face edges: other programs draw only the face's outline, and
///   [`read`] joins the triangles into the face again. A painted face's `3DFACE`s carry its colour: the nearest colour number
///   (62) and the colour itself (420); an unpainted one is colour 7, or in a block BYBLOCK ([`colour_codes`]).
/// - Loose arcs and circles (`daedalus_core::curve`, made of loose lines nothing else meets) as `ARC` and `CIRCLE`, each in the
///   system of its normal (OCS), with their own centre, radius and angles; the other loose lines as `LINE`s; each in its
///   colour, as a face is. A face edge's own colour is left out.
/// - Components as named `BLOCK`s, groups as anonymous ones (`*U`), placed by `INSERT`s, each in its paint as a face is in
///   its colour (one of none BYBLOCK in a block: it shows the paint of the copy around it), so what has no colour in the
///   block shows it; one placed with a shear or a scale a block cannot hold (uneven along axes that are not the block's own)
///   is written as its geometry, in what holds it, its paint on what has no colour. Dynamic Components are written as drawn
///   now. Whatever is on Layer0 inside one written out that way takes its layer.
/// - Each entity on its layer, with a layer table; a layer switched off is written off (negative colour), with what is on it.
/// - What Hide hides (faces, lines, groups and components) is not written, and named in [`Written::left_out`].
/// - Text notes as `TEXT`, one for each line (and each 250 characters of a longer line), lying flat (normal +Z), centred on the note's point, without
///   their leader; dimensions as aligned `DIMENSION`s with their anonymous `*D` block (extension lines, the dimension line,
///   filled arrowheads and the measurement in the units shown). Text is 1/50 of the model's largest side high (0.1 m for a
///   model of no size).
pub fn write_scene(scene: &Scene, units: Units) -> Written {
    let names = scene.layers.iter().map(|l| l.name.clone()).collect();
    Writer::new(scene, names, Some(units)).finish()
}

/// The `$INSUNITS` code of the units a file is written in (feet and inches as feet).
fn insunits(units: Units) -> i32 {
    match units {
        Units::Inches => 1,
        Units::FeetInches => 2,
        Units::Millimetres => 4,
        Units::Centimetres => 5,
        Units::Metres => 6,
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f64; 3], k: f64) -> [f64; 3] {
    a.map(|c| c * k)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

impl Ocs {
    /// A world point in this system.
    fn local(&self, p: [f64; 3]) -> [f64; 3] {
        self.0.map(|axis| dot(axis, p))
    }
}

/// Writes a point at group codes `c`, `c + 10`, `c + 20`.
fn point(s: &mut String, c: i32, p: [f64; 3]) {
    let _ = write!(s, "{}\n{}\n{}\n{}\n{}\n{}\n", c, p[0], c + 10, p[1], c + 20, p[2]);
}

/// Writes the extrusion direction (210, 220, 230) unless it is +Z, the default.
fn extrusion(s: &mut String, n: [f64; 3]) {
    if n != [0.0, 0.0, 1.0] {
        point(s, 210, n);
    }
}

/// A `LINE` on `layer` from `p` to `q`; `colour`: the group codes of its colour ([`colour_codes`]), or none (BYLAYER).
fn line_entity(s: &mut String, layer: &str, colour: &str, p: [f64; 3], q: [f64; 3]) {
    let _ = write!(s, "0\nLINE\n8\n{layer}\n{colour}");
    point(s, 10, p);
    point(s, 11, q);
}

/// The group codes of a face's, a line's or an `INSERT`'s colour: the nearest colour number for readers that know no other
/// (62), and the colour itself (420). One of no colour is, in a block, BYBLOCK (0): it shows the colour of the `INSERT` that
/// places the block, the paint of a copy around it; outside one, colour 7 (white or black), not its layer's: it would show,
/// and open again coloured, in the colour its layer is written with for Colour by Layer.
fn colour_codes(colour: Option<[u8; 3]>, in_block: bool) -> String {
    match colour {
        None if in_block => "62\n0\n".to_string(),
        None => "62\n7\n".to_string(),
        Some(rgb) => {
            let [r, g, b] = rgb.map(u32::from);
            format!("62\n{}\n420\n{}\n", nearest_aci(rgb), r << 16 | g << 8 | b)
        }
    }
}

/// A text note's lines as `TEXT` values, each at most 250 characters (a line longer than that goes on in the next).
fn text_lines(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in t.split('\n') {
        let mut piece = String::new();
        for c in line.chars() {
            let mut next = piece.clone();
            next.push(c);
            if text_value(&next).len() > 250 && !piece.is_empty() {
                out.push(text_value(&piece));
                piece.clear();
            }
            piece.push(c);
        }
        out.push(text_value(&piece));
    }
    out
}

/// Text as a `TEXT` value holds it: characters beyond ASCII as `\U+XXXX` (outside the Basic Multilingual Plane as `?`), `%%`
/// doubled so it is not a control code.
fn text_value(t: &str) -> String {
    let mut out = String::new();
    for c in t.chars() {
        match c {
            c if c.is_control() => out.push(' '),
            c if c.is_ascii() => out.push(c),
            c if (c as u32) <= 0xFFFF => {
                let _ = write!(out, "\\U+{:04X}", c as u32);
            }
            _ => out.push('?'),
        }
    }
    if out.contains("%%") {
        out = out.replace('%', "%%%");
    }
    out
}

/// Where an `INSERT` puts its block: the extrusion direction, the insertion point in its system, the scale along the block's
/// axes and the turn about the extrusion direction (degrees).
struct Placement {
    normal: [f64; 3],
    at: [f64; 3],
    scale: [f64; 3],
    rotation: f64,
}

/// The `INSERT` that places a block as `xf` does, if one can: `xf` must keep right angles (a turn, a move, a mirror, and a
/// scale along the block's own axes). An `INSERT` sends p to OCS(normal) * (Rz(rotation) * S * p + at), so the block's Z axis
/// goes along the normal; a mirror is a negative Y scale.
fn placement(xf: &Xform) -> Option<Placement> {
    let m = &xf.0;
    let col = |c: usize| [m[0][c], m[1][c], m[2][c]];
    let (cx, cy, cz) = (col(0), col(1), col(2));
    let (lx, ly, lz) = (norm(cx), norm(cy), norm(cz));
    let big = lx.max(ly).max(lz);
    if big <= 0.0 || !big.is_finite() || lx.min(ly).min(lz) <= big * 1e-12 {
        return None;
    }
    let (u, v, n) = (scale(cx, 1.0 / lx), scale(cy, 1.0 / ly), scale(cz, 1.0 / lz));
    const SQUARE: f64 = 1e-9;
    if dot(u, v).abs() > SQUARE || dot(u, n).abs() > SQUARE || dot(v, n).abs() > SQUARE {
        return None;
    }
    let ocs = Ocs::of(n);
    let lu = ocs.local(u);
    let mirrored = dot(cross(u, v), n) < 0.0;
    Some(Placement {
        normal: n,
        at: ocs.local(xf.origin()),
        scale: [lx, if mirrored { -ly } else { ly }, lz],
        rotation: lu[1].atan2(lu[0]).to_degrees(),
    })
}

/// Whether the quad `q` is convex (every corner turns the same way), so one `3DFACE` can hold it.
fn convex_quad(mesh: &Mesh, q: &[u32]) -> bool {
    let p = |i: usize| mesh.positions[q[i % 4] as usize];
    let mut n = [0.0; 3];
    for i in 0..4 {
        n = add(n, cross(p(i), p(i + 1)));
    }
    (0..4).all(|i| dot(cross(sub(p(i + 1), p(i)), sub(p(i + 2), p(i + 1))), n) > 0.0)
}

/// The number with the fewest significant digits within `within` of `x` (0 when `x` is that near it, `x` itself when none
/// shorter is), which takes out the noise rounding leaves: 999.9999999999998 is 1000.
fn tidy(x: f64, within: f64) -> f64 {
    if !(x.is_finite() && within.is_finite() && within >= 0.0) {
        return x;
    }
    if x.abs() <= within {
        return 0.0;
    }
    let first = x.abs().log10().floor() as i32; // the place of the first digit
    for digits in 1..=17 {
        // decimal places kept; ten to a power up to 22 is exact
        let places = digits - 1 - first;
        if !(-22..=22).contains(&places) {
            continue;
        }
        let ten = (0..places.abs()).fold(1.0, |k: f64, _| k * 10.0);
        let r = if places >= 0 { (x * ten).round() / ten } else { (x / ten).round() * ten };
        if (r - x).abs() <= within {
            return r + 0.0;
        }
    }
    x
}

/// The centre of the circle through three points (None when they lie in a line).
fn circumcentre(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<[f64; 3]> {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let n = cross(ab, ac);
    let nn = dot(n, n);
    if !(nn > 0.0 && nn.is_finite()) {
        return None;
    }
    let to = add(scale(cross(n, ab), dot(ac, ac)), scale(cross(ac, n), dot(ab, ab)));
    Some(add(a, scale(to, 0.5 / nn)))
}

/// The centre, normal and radius of curve `c`, from three corners spread along it (a third of a circle apart, or an arc's
/// middle and the corners next to its ends), which rounding moves far less than three side by side. An arc's ends are left
/// out when it has corners enough: they may be points given for lines that meet it, which a reader keeps where they were
/// given, not on the circle written. An arc of three segments has two corners between its ends: with them it takes its end
/// `anchor` (a place in `c.verts`) when one is given, else both its ends. The normal is the one the curve runs
/// counter-clockwise about; the radius the mean distance of the corners between (or the three taken) from the centre.
fn circle_of(m: &Mesh, c: &daedalus_core::curve::Curve, anchor: Option<usize>) -> ([f64; 3], [f64; 3], f64) {
    let n = c.verts.len();
    let at = |i: usize| m.positions[c.verts[i] as usize];
    let (lo, hi) = match anchor {
        _ if c.closed => (0, n - 1),
        _ if n >= 5 => (1, n - 2),
        Some(0) => (0, 2),
        Some(_) => (1, 3),
        None => (0, n - 1),
    };
    let spread = if c.closed { [0, n / 3, 2 * n / 3] } else { [lo, (lo + hi) / 2, hi] };
    let (a, b, d) = (at(spread[0]), at(spread[1]), at(spread[2]));
    let Some(centre) = circumcentre(a, b, d) else { return (c.center, c.normal, c.radius) };
    let turn = cross(sub(b, a), sub(d, b));
    let normal = scale(turn, 1.0 / norm(turn));
    let radius = (lo..=hi).map(|i| norm(sub(at(i), centre))).sum::<f64>() / (hi - lo + 1) as f64;
    (centre, normal, radius)
}

/// Puts what is on Layer0 (faces and loose lines) on `layer`: the geometry of a group or component written out in what holds
/// it goes with the instance's layer, as it is hidden with it.
pub(crate) fn relayer(m: &mut Mesh, layer: u16) {
    for f in 0..m.faces.len() {
        if m.layer_of(f) == 0 {
            m.set_layer(f, layer);
        }
    }
    for [a, b] in m.lines.clone() {
        if m.edge_layer(a, b) == 0 {
            m.set_edge_layer(a, b, layer);
        }
    }
}

/// One context as written: its geometry (and that of what is written out into it), its `INSERT`s with their paint, and
/// whether it is a block's.
#[derive(Default)]
struct Part {
    mesh: Mesh,
    inserts: Vec<(String, Xform, u16, Option<Paint>)>,
    in_block: bool,
}

struct Writer<'a> {
    scene: &'a Scene,
    /// The units written in (None: no header, plain metres), and metres in one of them.
    units: Option<Units>,
    k: f64,
    names: Vec<String>,
    /// Text height, in the file's units.
    height: f64,
    /// The BLOCKS section's body, each block after the blocks it places.
    blocks: String,
    /// The block of each definition written (None while it is being written: a definition that places itself).
    block_of: HashMap<usize, Option<String>>,
    /// The block names taken, in lower case.
    taken: HashSet<String>,
    layers: BTreeSet<u16>,
    hidden_instances: usize,
    hidden_geometry: usize,
    written_out: usize,
    /// Groups written: the number of the last anonymous block (`*U`).
    groups: usize,
    resegmented: usize,
    /// Face edges with a colour of their own: left out (a `3DFACE` has one colour for its edges and its face).
    edge_colours_left: usize,
    dims: usize,
}

impl<'a> Writer<'a> {
    fn new(scene: &'a Scene, names: Vec<String>, units: Option<Units>) -> Writer<'a> {
        let k = units.map_or(1.0, |u| unit_metres(insunits(u)));
        let n = &scene.notes;
        let height = if n.labels.is_empty() && n.dims.is_empty() {
            0.0
        } else {
            let pts = scene
                .flatten()
                .positions
                .into_iter()
                .chain(n.labels.iter().flat_map(|l| [l.point, l.at]))
                .chain(n.dims.iter().flat_map(|d| [d.a, d.b, add(d.a, d.offset), add(d.b, d.offset)]));
            let (lo, hi) = pts.fold(([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]), |(lo, hi), p| {
                ([0, 1, 2].map(|i| lo[i].min(p[i])), [0, 1, 2].map(|i| hi[i].max(p[i])))
            });
            let size = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
            (if size > 0.0 { size / 50.0 } else { 0.1 }) / k
        };
        Writer {
            scene,
            units,
            k,
            names,
            height,
            blocks: String::new(),
            block_of: HashMap::new(),
            taken: HashSet::new(),
            layers: BTreeSet::new(),
            hidden_instances: 0,
            hidden_geometry: 0,
            written_out: 0,
            groups: 0,
            resegmented: 0,
            edge_colours_left: 0,
            dims: 0,
        }
    }

    /// Layer `l`'s name in the file, noted as used.
    fn layer(&mut self, l: u16) -> String {
        self.layers.insert(l);
        match (l, self.names.get(l as usize)) {
            (0, _) => "0".to_string(),
            (_, Some(n)) => layer_name(n),
            (_, None) => format!("Layer{l}"),
        }
    }

    fn off(&self, l: u16) -> bool {
        self.scene.layer_off(l)
    }

    /// Layer `l`'s colour (with Colour by Layer), written as the layer's true colour.
    fn color(&self, l: u16) -> [u8; 3] {
        self.scene.layers.get(l as usize).map_or(layer_color(l as usize), |x| x.color)
    }

    /// Adds context `ctx`, placed by `xf` and with what is on Layer0 put on `layer`, to `part`: its shown geometry, and each
    /// shown instance as an `INSERT` of its definition's block, or written out into `part` when no `INSERT` can place it.
    /// `paint` is that of the copy written out that holds it (None for the part's own context): what has no colour in it
    /// shows that paint, and an `INSERT` in it of no paint of its own takes it.
    fn gather(&mut self, ctx: &Context, xf: &Xform, layer: u16, paint: Option<Paint>, depth: usize, part: &mut Part) {
        let scene = self.scene;
        let mut m = ctx.mesh.clone();
        m.layers_off.clear(); // what is on a layer that is off is written, on that layer
        self.hidden_geometry +=
            (0..m.faces.len()).filter(|&f| m.hide_flag(f)).count() + m.lines.iter().filter(|l| m.edge_hide_flag(l[0], l[1])).count();
        let mut m = m.without_hidden();
        if *xf != Xform::IDENTITY {
            m = m.transformed(xf);
        }
        if let Some(p) = paint {
            m.paint_unpainted(p);
        }
        if layer != 0 {
            relayer(&mut m, layer);
        }
        part.mesh.append(&m);
        for inst in &ctx.instances {
            let Some(def) = scene.defs.get(inst.def) else { continue };
            if inst.hidden {
                self.hidden_instances += 1;
                continue;
            }
            let on = if inst.layer == 0 { layer } else { inst.layer };
            if !def.attributes.is_empty() {
                // a Dynamic Component as its attributes draw it now
                let mut flat = Mesh::new();
                scene.flatten_instance(&Instance { layer: 0, ..*inst }, xf, &mut flat);
                if let Some(p) = paint {
                    flat.paint_unpainted(p);
                }
                if on != 0 {
                    relayer(&mut flat, on);
                }
                part.mesh.append(&flat);
                continue;
            }
            if depth >= 64 {
                continue; // a damaged file's definition that holds itself
            }
            let full = xf.after(&inst.xf);
            let block = if placement(&full).is_some() { self.block(inst.def, depth + 1) } else { None };
            let painted = inst.paint.or(paint);
            match block {
                Some(name) => part.inserts.push((name, full, on, painted)),
                None => {
                    if placement(&full).is_none() {
                        self.written_out += 1;
                    }
                    self.gather(&def.ctx, &full, on, painted, depth + 1, part);
                }
            }
        }
    }

    /// The block of definition `def`, written the first time it is placed (None for one that places itself): a component's
    /// named after it, a group's anonymous (`*U`, flag 1), which readers take for one drawing rather than a part to reuse.
    fn block(&mut self, def: usize, depth: usize) -> Option<String> {
        match self.block_of.get(&def) {
            Some(Some(n)) => return Some(n.clone()),
            Some(None) => return None,
            None => {}
        }
        let scene = self.scene;
        let d = &scene.defs[def];
        self.block_of.insert(def, None);
        let name = if d.component {
            let base = layer_name(d.name.trim_start_matches('*'));
            let base = if base == "_" { "Component".to_string() } else { base };
            let mut name = base.clone();
            let mut n = 1;
            while !self.taken.insert(name.to_lowercase()) {
                n += 1;
                name = format!("{base}_{n}");
            }
            name
        } else {
            self.groups += 1;
            format!("*U{}", self.groups)
        };
        let flags = u8::from(!d.component);
        let mut part = Part { in_block: true, ..Part::default() };
        self.gather(&d.ctx, &Xform::IDENTITY, 0, None, depth, &mut part);
        let body = self.render(part);
        let _ = write!(self.blocks, "0\nBLOCK\n8\n0\n2\n{name}\n70\n{flags}\n10\n0\n20\n0\n30\n0\n3\n{name}\n{body}0\nENDBLK\n8\n0\n");
        self.block_of.insert(def, Some(name.clone()));
        Some(name)
    }

    /// A part's entities: its faces, arcs and circles, loose lines and `INSERT`s, in the file's units.
    fn render(&mut self, part: Part) -> String {
        let mut m = part.mesh;
        if self.k != 1.0 {
            for p in &mut m.positions {
                *p = p.map(|c| c / self.k);
            }
        }
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        // each edge's colour, the first given (as `Mesh::edge_color` finds it)
        let mut colours: HashMap<(u32, u32), [u8; 3]> = HashMap::new();
        for &([a, b], c) in &m.edge_colors {
            colours.entry(key(a, b)).or_insert(c);
        }
        if !colours.is_empty() {
            // a face edge's colour has no place in a 3DFACE: only a loose line's is written
            let lines: HashSet<(u32, u32)> = m.lines.iter().map(|&[a, b]| key(a, b)).collect();
            let edges: HashSet<(u32, u32)> = m.edges().into_iter().collect();
            self.edge_colours_left += colours.keys().filter(|e| edges.contains(e) && !lines.contains(e)).count();
        }
        let in_block = part.in_block;
        let mut arcs = String::new();
        let curved = self.arcs(&m, &colours, in_block, &mut arcs);
        let mut s = String::new();
        self.faces(&m, in_block, &mut s);
        s.push_str(&arcs);
        for &[a, b] in &m.lines {
            if !curved.contains(&key(a, b)) {
                let layer = self.layer(m.edge_layer(a, b));
                let colour = colour_codes(colours.get(&key(a, b)).copied(), in_block);
                line_entity(&mut s, &layer, &colour, m.positions[a as usize], m.positions[b as usize]);
            }
        }
        for (name, xf, layer, paint) in part.inserts {
            let Some(p) = placement(&xf) else { continue };
            let layer = self.layer(layer);
            let colour = colour_codes(paint.map(|p| p.rgb), in_block);
            let _ = write!(s, "0\nINSERT\n8\n{layer}\n{colour}2\n{name}\n");
            point(&mut s, 10, p.at.map(|c| c / self.k));
            for (code, v) in [(41, p.scale[0]), (42, p.scale[1]), (43, p.scale[2]), (50, p.rotation)] {
                if v != if code == 50 { 0.0 } else { 1.0 } {
                    let _ = write!(s, "{code}\n{v}\n");
                }
            }
            extrusion(&mut s, p.normal);
        }
        s
    }

    /// Each face as one `3DFACE`, or as triangles, in its colour (see [`colour_codes`] for one of none, in a block or not): an
    /// edge that is not one of the face's own drawn edges (a diagonal inside it, a soft edge, a hidden edge) is invisible.
    fn faces(&mut self, m: &Mesh, in_block: bool, s: &mut String) {
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let soft: HashSet<(u32, u32)> = m.seams.iter().chain(&m.hidden_edges).map(|&[a, b]| key(a, b)).collect();
        for f in 0..m.faces.len() {
            let layer = self.layer(m.layer_of(f));
            let colour = colour_codes(m.color_of(f).map(|p| p.rgb), in_block);
            let border: HashSet<(u32, u32)> = m.loops(f).flat_map(|r| (0..r.len()).map(move |i| key(r[i], r[(i + 1) % r.len()]))).collect();
            let ring = &m.faces[f];
            let whole = m.holes_of(f).is_empty() && (ring.len() == 3 || (ring.len() == 4 && convex_quad(m, ring)));
            let pieces: Vec<Vec<u32>> = if whole { vec![ring.clone()] } else { m.triangulate_face(f).iter().map(|t| t.to_vec()).collect() };
            for p in pieces {
                // a triangle's fourth corner repeats its third
                let c = [p[0], p[1], p[2], p[p.len() - 1]];
                let mut flags = 0;
                for k in 0..4 {
                    let (a, b) = (c[k], c[(k + 1) % 4]);
                    if a != b && (!border.contains(&key(a, b)) || soft.contains(&key(a, b))) {
                        flags |= 1 << k;
                    }
                }
                if c[2] == c[3] && flags & 8 != 0 {
                    flags |= 4; // the third corner to the (same) fourth
                }
                let _ = write!(s, "0\n3DFACE\n8\n{layer}\n{colour}");
                for (k, &v) in c.iter().enumerate() {
                    point(s, 10 + k as i32, m.positions[v as usize]);
                }
                if flags != 0 {
                    let _ = write!(s, "70\n{flags}\n");
                }
            }
        }
    }

    /// Writes each loose arc and circle (`curve::curve_through` among the loose lines, every corner but an arc's ends met
    /// by nothing else, all on one layer and of one colour, by `colours`) as one `ARC` or `CIRCLE`, in that colour, in the
    /// system of its normal, the one pointing up (else north, else east), so a flat one needs none (one of no colour as
    /// [`colour_codes`] writes it); returns its lines. Its centre, normal and radius are found from corners spread along it
    /// ([`circle_of`]), and each number is written with the fewest digits within what rounding leaves ([`tidy`]): 1000, not
    /// 999.9999999999998. The start angle and the sweep are measured from the centre as written, so the ends a reader works
    /// out from them fall on the corners at them (which it welds, [`weld_tolerance`]) and the sweep keeps its segments. An
    /// arc of three segments has but two corners between its ends: met at an end by something else, it is placed from that
    /// end, about the centre that puts the end where it is (the tidy centre when that does, to the last digits). Opened and
    /// saved again, an arc gives the same numbers (but for the last digits of an end it shares with another arc, which can
    /// move once).
    fn arcs(&mut self, m: &Mesh, colours: &HashMap<(u32, u32), [u8; 3]>, in_block: bool, s: &mut String) -> HashSet<(u32, u32)> {
        let mut done: HashSet<(u32, u32)> = HashSet::new();
        if m.lines.len() < 3 {
            return done;
        }
        let bits = |p: [f64; 3]| p.map(f64::to_bits);
        let pos = |v: u32| m.positions[v as usize];
        let on_face: HashSet<[u64; 3]> = m.faces.iter().chain(m.holes.iter().flatten()).flatten().map(|&v| bits(pos(v))).collect();
        let mut ends: HashMap<[u64; 3], usize> = HashMap::new();
        let mut at: HashMap<u32, Vec<u32>> = HashMap::new();
        for &[a, b] in &m.lines {
            *ends.entry(bits(pos(a))).or_default() += 1;
            *ends.entry(bits(pos(b))).or_default() += 1;
            at.entry(a).or_default().push(b);
            at.entry(b).or_default().push(a);
        }
        let loose = Mesh { positions: m.positions.clone(), lines: m.lines.clone(), ..Mesh::default() };
        for &[a, b] in &m.lines {
            if done.contains(&(a.min(b), a.max(b))) {
                continue;
            }
            // a quick look first: a line of the same length on from one of its ends
            let len = |v: u32, w: u32| norm(sub(pos(v), pos(w)));
            let l = len(a, b);
            let same = |v: u32, other: u32| at[&v].iter().any(|&w| w != other && (len(v, w) - l).abs() <= l * 1e-6);
            if !(same(a, b) || same(b, a)) {
                continue;
            }
            let Some(c) = daedalus_core::curve::curve_through(&loose, a, b) else { continue };
            let edges = c.edges();
            let layer = m.edge_layer(edges[0][0], edges[0][1]);
            let colour = colours.get(&(edges[0][0], edges[0][1])).copied();
            if edges
                .iter()
                .any(|e| done.contains(&(e[0], e[1])) || m.edge_layer(e[0], e[1]) != layer || colours.get(&(e[0], e[1])).copied() != colour)
            {
                continue;
            }
            let inner = if c.closed { &c.verts[..] } else { &c.verts[1..c.verts.len() - 1] };
            if inner.iter().any(|&v| ends.get(&bits(pos(v))) != Some(&2) || on_face.contains(&bits(pos(v)))) {
                continue;
            }
            // the normal pointing up, else north, else east; the arc runs counter-clockwise about it, from its last corner when
            // the normal is turned over
            let up = |n: [f64; 3]| n[2] > 0.0 || (n[2] == 0.0 && (n[1] > 0.0 || (n[1] == 0.0 && n[0] > 0.0)));
            let last = c.verts.len() - 1;
            let ends_of = |n: [f64; 3]| if up(n) { (0, last) } else { (last, 0) };
            let mut circle = circle_of(m, &c, None);
            // an arc of three segments has but two corners between its ends, too close together to find its circle again
            // from: it is placed from an end met by something else (a point a reader keeps where it was given), the start
            // before the end, when it has one
            let met = |i: usize| {
                let p = bits(pos(c.verts[i]));
                ends.get(&p).is_some_and(|&k| k > 1) || on_face.contains(&p)
            };
            let (from, to) = ends_of(circle.1);
            let anchor = (!c.closed && last < 4).then(|| [from, to].into_iter().find(|&i| met(i))).flatten();
            if anchor.is_some() {
                circle = circle_of(m, &c, anchor);
            }
            let (centre, n, radius) = circle;
            // what rounding leaves in numbers of the arc's size; the tilt that moves its ends that far, and the turn that moves
            // them four times as far, enough to take in the rounding of its centre
            let near = norm(centre).max(radius) * 1e-13;
            let (tilt, turn) = ((near / radius).min(1e-6), (4.0 * near / radius).min(1e-6).to_degrees());
            let normal = (if up(n) { n } else { scale(n, -1.0) }).map(|v| tidy(v, tilt));
            let (from, to) = ends_of(n);
            let ocs = Ocs::of(normal);
            let found = ocs.local(centre);
            let (centre, radius) = (found.map(|x| tidy(x, near)), tidy(radius, near));
            let name = self.layer(layer);
            let colour = colour_codes(colour, in_block);
            let segments = if c.closed {
                let _ = write!(s, "0\nCIRCLE\n8\n{name}\n{colour}");
                point(s, 10, centre);
                let _ = writeln!(s, "40\n{radius}");
                CIRCLE_SEGMENTS as usize
            } else {
                // degrees from 0 up to 360, without the noise adding leaves
                let wrap = |a: f64| {
                    let a = tidy(a.rem_euclid(360.0), 1e-12);
                    if a >= 360.0 {
                        0.0
                    } else {
                        a
                    }
                };
                // measured from the centre as written; an arc placed from an end, from the centre found (the end's angle
                // from it is the same save after save)
                let about = if anchor.is_some() { found } else { centre };
                let angle = |i: usize| {
                    let q = ocs.local(pos(c.verts[i]));
                    wrap((q[1] - about[1]).atan2(q[0] - about[0]).to_degrees())
                };
                // the start and the sweep, so a sweep of whole segments stays one; the end from them
                let (a0, a1) = (angle(from), angle(to));
                let swept = (a1 - a0).rem_euclid(360.0);
                let sweep = Some(tidy(swept, turn)).filter(|w| *w > 0.0 && *w < 360.0).unwrap_or(swept);
                let start = wrap(tidy(a0, turn));
                let end = wrap(start + sweep);
                // how a reader draws it (`Builder::context`)
                let read = shapes::sweep(start.to_radians(), end.to_radians());
                let segments = read.map_or(0, |(_, sweep)| arc_segments(sweep));
                let centre = match (anchor, read) {
                    (Some(i), Some((a0, sweep))) => {
                        // where a reader puts the end, from the centre: the tidy centre when it puts the end where it is
                        // (to the last digits), else the centre that does
                        let off = arc_points([0.0; 3], radius, a0, sweep)[if i == from { 0 } else { segments }];
                        let end = pos(c.verts[i]);
                        if norm(sub(ocs.world(add(centre, off)), end)) <= 4.0 * f64::EPSILON * (norm(centre) + radius) {
                            centre
                        } else {
                            let e = ocs.local(end);
                            [e[0] - off[0], e[1] - off[1], e[2]]
                        }
                    }
                    _ => centre,
                };
                let _ = write!(s, "0\nARC\n8\n{name}\n{colour}");
                point(s, 10, centre);
                let _ = write!(s, "40\n{radius}\n50\n{start}\n51\n{end}\n");
                segments
            };
            extrusion(s, normal);
            if segments != c.segments() {
                self.resegmented += 1;
            }
            done.extend(edges.iter().map(|e| (e[0], e[1])));
        }
        done
    }

    /// Text notes and dimensions, on layer 0.
    fn notes(&mut self, s: &mut String) {
        let (k, h) = (self.k, self.height);
        let scene = self.scene;
        for l in &scene.notes.labels {
            // one TEXT for each line (MTEXT needs the R2000 file structure this file does not have), the lines a line and a
            // half apart, centred on the note's point together
            let lines = text_lines(&l.text);
            let n = lines.len();
            for (i, one) in lines.iter().enumerate() {
                let up = ((n as f64 - 1.0) / 2.0 - i as f64) * 1.5 * h;
                let at = [l.at[0] / k, l.at[1] / k + up, l.at[2] / k];
                let _ = write!(s, "0\nTEXT\n8\n0\n");
                point(s, 10, at);
                let _ = write!(s, "40\n{h}\n1\n{one}\n72\n1\n");
                point(s, 11, at);
                s.push_str("73\n2\n");
            }
        }
        for d in &scene.notes.dims {
            self.dimension(d, s);
        }
    }

    /// An aligned `DIMENSION` and its `*D` block: extension lines from the points measured to a little past the dimension line,
    /// the dimension line with a filled arrowhead at each end, and the measurement above its middle. The block's lines are in
    /// world coordinates, its arrowheads and text in the system of the dimension's plane.
    fn dimension(&mut self, d: &daedalus_core::scene::Dimension, s: &mut String) {
        let (k, h) = (self.k, self.height);
        let (a, b, off) = (d.a.map(|c| c / k), d.b.map(|c| c / k), d.offset.map(|c| c / k));
        let along = sub(b, a);
        let length = norm(along);
        if length <= 0.0 || !length.is_finite() {
            return;
        }
        let dir = scale(along, 1.0 / length);
        let (a2, b2) = (add(a, off), add(b, off));
        // the plane: through the points and the offset, else upright to the world's XY plane as much as the line allows
        let mut n = cross(dir, off);
        if norm(n) <= 1e-9 * length.max(norm(off)) {
            let z = [0.0, 0.0, 1.0];
            n = sub(z, scale(dir, dot(z, dir)));
            if norm(n) <= 1e-9 {
                n = [1.0, 0.0, 0.0];
            }
        }
        let mut n = unit(n);
        if n[2] < 0.0 || (n[2] == 0.0 && (n[1] < 0.0 || (n[1] == 0.0 && n[0] < 0.0))) {
            n = scale(n, -1.0);
        }
        let ocs = Ocs::of(n);
        // the text reads along the line, left to right in the plane's own system
        let lt = ocs.local(dir);
        let t = if lt[0] < -1e-12 || (lt[0].abs() <= 1e-12 && lt[1] < 0.0) { scale(dir, -1.0) } else { dir };
        let up = cross(n, t);
        let mid = scale(add(a2, b2), 0.5);
        let base = add(mid, scale(up, h / 4.0));
        let middle = add(mid, scale(up, h / 4.0 + h / 2.0));
        let rotation = {
            let l = ocs.local(t);
            l[1].atan2(l[0]).to_degrees()
        };
        let label = daedalus_core::units::format(length * k, self.units.unwrap_or(Units::Metres));
        self.dims += 1;
        let name = format!("*D{}", self.dims);
        let mut blk = String::new();
        if norm(off) > 0.0 {
            let past = scale(unit(off), h / 2.0);
            line_entity(&mut blk, "0", "", a, add(a2, past));
            line_entity(&mut blk, "0", "", b, add(b2, past));
        }
        line_entity(&mut blk, "0", "", a2, b2);
        let side = scale(unit(cross(n, dir)), h / 6.0);
        for (tip, inward) in [(a2, dir), (b2, scale(dir, -1.0))] {
            let back = add(tip, scale(inward, h));
            let corners = [tip, add(back, side), sub(back, side), sub(back, side)];
            blk.push_str("0\nSOLID\n8\n0\n");
            for (i, &c) in corners.iter().enumerate() {
                point(&mut blk, 10 + i as i32, ocs.local(c));
            }
            extrusion(&mut blk, n);
        }
        blk.push_str("0\nTEXT\n8\n0\n");
        point(&mut blk, 10, ocs.local(base));
        let _ = write!(blk, "40\n{h}\n1\n{}\n50\n{rotation}\n72\n1\n", text_value(&label));
        point(&mut blk, 11, ocs.local(base));
        extrusion(&mut blk, n);
        blk.push_str("73\n1\n");
        let _ = write!(self.blocks, "0\nBLOCK\n8\n0\n2\n{name}\n70\n1\n10\n0\n20\n0\n30\n0\n3\n{name}\n{blk}0\nENDBLK\n8\n0\n");
        let _ = write!(s, "0\nDIMENSION\n8\n0\n2\n{name}\n");
        point(s, 10, b2);
        point(s, 11, ocs.local(middle));
        s.push_str("70\n33\n");
        point(s, 13, a);
        point(s, 14, b);
        extrusion(s, n);
    }

    /// The whole file, and what it left out.
    fn finish(mut self) -> Written {
        let scene = self.scene;
        let mut part = Part::default();
        self.gather(&scene.root, &Xform::IDENTITY, 0, None, 0, &mut part);
        let mut ents = self.render(part);
        if !scene.notes.labels.is_empty() || !scene.notes.dims.is_empty() {
            self.notes(&mut ents);
        }
        let mut s = String::new();
        if let Some(u) = self.units {
            let _ = write!(s, "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{}\n0\nENDSEC\n", insunits(u));
        }
        // a layer table when a layer besides "0" is used, or "0" is off, so other programs know their names and which are off
        let used: Vec<u16> = self.layers.iter().copied().collect();
        if used.iter().any(|&l| l != 0 || self.off(l)) {
            let mut table: Vec<(String, bool, [u8; 3])> =
                std::iter::once(0).chain(used).map(|l| (self.layer(l), self.off(l), self.color(l))).collect();
            table.sort_by_key(|(n, ..)| n.to_lowercase());
            table.dedup_by_key(|(n, ..)| n.to_lowercase());
            let _ = write!(s, "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n{}\n", table.len());
            for (n, off, [r, g, b]) in &table {
                let rgb = (u32::from(*r) << 16) | (u32::from(*g) << 8) | u32::from(*b);
                let _ = write!(s, "0\nLAYER\n2\n{n}\n70\n0\n62\n{}\n420\n{rgb}\n6\nCONTINUOUS\n", if *off { -7 } else { 7 });
            }
            s.push_str("0\nENDTAB\n0\nENDSEC\n");
        }
        if !self.blocks.is_empty() {
            let _ = write!(s, "0\nSECTION\n2\nBLOCKS\n{}0\nENDSEC\n", self.blocks);
        }
        let _ = write!(s, "0\nSECTION\n2\nENTITIES\n{ents}0\nENDSEC\n0\nEOF\n");
        let left_out = self.left_out();
        Written { text: s, left_out }
    }

    fn left_out(&self) -> Vec<String> {
        use crate::formats::count;
        let scene = self.scene;
        let n = &scene.notes;
        let mut out = Vec::new();
        if self.hidden_instances > 0 {
            out.push(format!(
                "{} (not written)",
                count(self.hidden_instances, "hidden group or component", "hidden groups and components")
            ));
        }
        if self.hidden_geometry > 0 {
            out.push(format!("{} (not written)", count(self.hidden_geometry, "hidden face or line", "hidden faces and lines")));
        }
        if self.written_out > 0 {
            out.push(format!(
                "{} placed with a shear or an uneven scale (written as their geometry, in what holds them)",
                count(self.written_out, "group or component", "groups and components")
            ));
        }
        for (k, one, many) in [
            (n.guides.len(), "guide", "guides"),
            (n.screen_texts.len(), "screen text", "screen texts"),
            (scene.section_count(), "section plane", "section planes"),
        ] {
            if k > 0 {
                out.push(count(k, one, many));
            }
        }
        let leaders = n.labels.iter().filter(|l| l.point != l.at).count();
        if leaders > 0 {
            out.push(format!("the leader lines of {}", count(leaders, "text note", "text notes")));
        }
        let split = n.labels.iter().filter(|l| text_lines(&l.text).len() > 1).count();
        if split > 0 {
            out.push(format!(
                "the joining of {} (each line its own text)",
                count(split, "text note of several lines", "text notes of several lines")
            ));
        }
        if !n.axes.is_default() {
            out.push("the drawing axes".into());
        }
        if !scene.pages.is_empty() {
            out.push(count(scene.pages.len(), "scene", "scenes"));
        }
        if n.stress.is_some() {
            out.push("the Stress Test study and its results".into());
        }
        if !scene.textures.is_empty() {
            out.push(count(scene.textures.len(), "texture", "textures"));
        }
        if self.edge_colours_left > 0 {
            out.push(format!(
                "the colours of {} (only a loose line is written with its colour)",
                count(self.edge_colours_left, "face edge", "face edges")
            ));
        }
        if self.resegmented > 0 {
            out.push(format!(
                "the segment count of {} (they open with a segment every 7.5 degrees)",
                count(self.resegmented, "arc or circle", "arcs and circles")
            ));
        }
        let dynamic = scene.defs.iter().filter(|d| !d.attributes.is_empty()).count();
        if dynamic > 0 {
            out.push(format!("Dynamic Component attributes ({} written as drawn now)", count(dynamic, "component", "components")));
        }
        let parts = scene.defs.iter().filter(|d| d.part.is_some()).count();
        if parts > 0 {
            out.push(format!("{} (as their faces)", count(parts, "sheet-metal part", "sheet-metal parts")));
        }
        out
    }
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
        assert!(r.skipped.is_empty());
        assert_eq!(r.notes, [NO_UNITS]);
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

    /// DAE-22: loose lines are written as LINE entities on their layers, and come back as lines; a line of no colour is colour 7
    /// (DAE-90), so it does not open again in its layer's colour.
    #[test]
    fn loose_lines_are_written_as_line_entities_on_their_layers() {
        let mut m = Mesh::new();
        let (a, b, c) = (m.add_vertex([0.0, 0.0, 0.0]), m.add_vertex([1.0, 2.0, 3.0]), m.add_vertex([4.0, 5.0, 6.0]));
        m.lines.push([a, b]);
        m.lines.push([b, c]);
        m.set_edge_layer(b, c, 1);
        let text = write(&m, &["Layer0".to_string(), "Guides".to_string()]);
        assert!(text.contains("0\nLINE\n8\n0\n62\n7\n10\n0\n20\n0\n30\n0\n11\n1\n21\n2\n31\n3\n"), "{text}");
        assert!(text.contains("0\nLINE\n8\nGuides\n62\n7\n10\n1\n20\n2\n30\n3\n11\n4\n21\n5\n31\n6\n"), "{text}");
        assert!(text.contains("\nLAYER\n2\nGuides\n"), "a layer only a line uses is in the table");
        let back = read(text.as_bytes()).unwrap();
        let (bm, names) = (&back.scene.root.mesh, back.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>());
        assert_eq!(names, ["Layer0", "Guides"]);
        assert_eq!(bm.lines.len(), 2);
        assert_eq!(bm.faces.len(), 0);
        let mut on: Vec<u16> = bm.lines.iter().map(|&[p, q]| bm.edge_layer(p, q)).collect();
        on.sort();
        assert_eq!(on, [0, 1]);
        assert!(bm.edge_colors.is_empty(), "{:?}", bm.edge_colors);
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
        let src = entities("0\nLINE\n11\n1\n0\n3DSOLID\n0\nLEADER\n0\n3DSOLID\n0\nLINE\n8\nWALLS\n11\n2\n0\nLINE\n11\n3\n67\n1\n");
        let r = read(src.as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["2 3DSOLID", "1 LEADER", "1 LINE in paper space"]);
        assert_eq!(r.notes, [NO_UNITS], "layers are kept now");
        assert_eq!(r.scene.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer0", "WALLS"]);
        // only unsupported entities: refused, saying what
        let e = read(entities("0\nREGION\n").as_bytes()).err().unwrap().to_string();
        assert!(e.contains("1 REGION"), "{e}");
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

    /// A face as plain numbers, the same however it was numbered: each loop's corners (to a micrometre) from its lowest,
    /// the same way round, then the holes in order.
    fn shape(m: &Mesh, f: usize) -> Vec<Vec<[i64; 3]>> {
        let ring = |r: &Vec<u32>| {
            let pts: Vec<[i64; 3]> = r.iter().map(|&v| m.positions[v as usize].map(|c| (c * 1e6).round() as i64)).collect();
            let start = (0..pts.len()).min_by_key(|&i| pts[i]).unwrap();
            (0..pts.len()).map(|i| pts[(start + i) % pts.len()]).collect::<Vec<_>>()
        };
        let mut holes: Vec<Vec<[i64; 3]>> = m.holes_of(f).iter().map(ring).collect();
        holes.sort();
        std::iter::once(ring(&m.faces[f])).chain(holes).collect()
    }

    fn shapes(m: &Mesh) -> Vec<Vec<Vec<[i64; 3]>>> {
        let mut v: Vec<_> = (0..m.faces.len()).map(|f| shape(m, f)).collect();
        v.sort();
        v
    }

    fn poly(m: &mut Mesh, pts: &[[f64; 3]]) -> Vec<u32> {
        pts.iter().map(|&p| m.add_vertex(p)).collect()
    }

    /// Faces are written with their inside edges invisible, and read back as the same faces (holes too); a soft edge
    /// stays soft.
    #[test]
    fn faces_come_back_whole_after_a_round_trip() {
        let mut m = Mesh::new();
        // an L (not convex), a square with a square hole, a convex quad, a triangle
        let l = poly(&mut m, &[[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]]);
        m.add_face(l);
        let outer = poly(&mut m, &[[5.0, 0.0, 0.0], [9.0, 0.0, 0.0], [9.0, 4.0, 0.0], [5.0, 4.0, 0.0]]);
        let hole = poly(&mut m, &[[6.0, 1.0, 0.0], [6.0, 3.0, 0.0], [8.0, 3.0, 0.0], [8.0, 1.0, 0.0]]);
        m.add_face(outer);
        m.set_holes(1, vec![hole]);
        let quad = poly(&mut m, &[[0.0, 0.0, 3.0], [1.0, 0.0, 3.0], [1.5, 1.0, 3.0], [0.0, 1.0, 3.0]]);
        m.add_face(quad);
        let tri = poly(&mut m, &[[0.0, 5.0, 0.0], [1.0, 5.0, 0.0], [0.0, 6.0, 0.0]]);
        m.add_face(tri);
        // two faces at an angle, sharing a soft edge
        let s = poly(&mut m, &[[20.0, 0.0, 0.0], [21.0, 0.0, 0.0], [21.0, 1.0, 0.0], [20.0, 1.0, 0.0], [22.0, 0.0, 1.0], [22.0, 1.0, 1.0]]);
        m.add_face(vec![s[0], s[1], s[2], s[3]]);
        m.add_face(vec![s[1], s[4], s[5], s[2]]);
        m.seams.push([s[2], s[1]]);
        let text = write(&m, &[]);
        // the convex quad and the triangle are one 3DFACE each, all edges drawn, in colour 7 (no paint)
        assert!(
            text.contains(
                "0\n3DFACE\n8\n0\n62\n7\n10\n0\n20\n0\n30\n3\n11\n1\n21\n0\n31\n3\n12\n1.5\n22\n1\n32\n3\n13\n0\n23\n1\n33\n3\n0\n"
            ),
            "{text}"
        );
        assert!(text.contains("12\n0\n22\n6\n32\n0\n13\n0\n23\n6\n33\n0\n0\n"), "the triangle's fourth corner repeats its third");
        assert!(text.contains("\n70\n"), "inside edges are invisible");
        let back = read(text.as_bytes()).unwrap();
        let bm = &back.scene.root.mesh;
        assert_eq!(shapes(bm), shapes(&m));
        assert_eq!(bm.seams.len(), 1, "the soft edge stays soft");
        let [a, b] = bm.seams[0];
        let mut ends = [bm.positions[a as usize], bm.positions[b as usize]];
        ends.sort_by(|p, q| p[1].total_cmp(&q[1]));
        assert_eq!(ends, [[21.0, 0.0, 0.0], [21.0, 1.0, 0.0]]);
        // and through a model saved in millimetres, on a layer
        let mut scene = Scene::from_mesh(m.clone());
        scene.layers.push(Layer::new("Walls", true, 1));
        scene.root.mesh.set_layer(1, 1);
        let again = read(write_scene(&scene, Units::Millimetres).text.as_bytes()).unwrap();
        assert_eq!(shapes(&again.scene.root.mesh), shapes(&m));
        let holed = (0..again.scene.root.mesh.faces.len()).find(|&f| !again.scene.root.mesh.holes_of(f).is_empty()).unwrap();
        assert_eq!(again.scene.root.mesh.layer_of(holed), 1);
        assert!(again.scene.root.mesh.edge_layers.iter().all(|&([a, b], _)| again.scene.root.mesh.edges().contains(&(a.min(b), a.max(b)))));
    }

    /// An edge is invisible only when every face that has it hides it; a polyface mesh's negative indices hide edges too.
    #[test]
    fn invisible_edges_join_faces_from_3dface_and_polyface() {
        let tri = |c: [[i32; 2]; 3], flags: i32| {
            let mut s = "0\n3DFACE\n".to_string();
            for (k, p) in [c[0], c[1], c[2], c[2]].iter().enumerate() {
                s += &format!("{}\n{}\n{}\n{}\n{}\n0\n", 10 + k, p[0], 20 + k, p[1], 30 + k);
            }
            s + &format!("70\n{flags}\n")
        };
        // a square as two triangles, the diagonal (third corner to first) hidden by both: one square
        let both = tri([[0, 0], [1, 0], [1, 1]], 12) + &tri([[1, 1], [0, 1], [0, 0]], 12);
        let m = read(entities(&both).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.faces[0].len(), 4);
        assert!(m.seams.is_empty() && m.edge_layers.is_empty());
        // hidden by one only: drawn, two faces
        let one = tri([[0, 0], [1, 0], [1, 1]], 12) + &tri([[1, 1], [0, 1], [0, 0]], 0);
        assert_eq!(read(entities(&one).as_bytes()).unwrap().scene.root.mesh.faces.len(), 2);
        // a polyface square: the edge starting at vertex 3 in the first face, at vertex 1 in the second
        let v = |x: i32, y: i32| format!("0\nVERTEX\n10\n{x}\n20\n{y}\n30\n0\n70\n192\n");
        let src = format!(
            "0\nPOLYLINE\n70\n64\n{}{}{}{}0\nVERTEX\n70\n128\n71\n1\n72\n2\n73\n-3\n0\nVERTEX\n70\n128\n71\n3\n72\n4\n73\n-1\n0\nSEQEND\n",
            v(0, 0),
            v(1, 0),
            v(1, 1),
            v(0, 1)
        );
        let m = read(entities(&src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.faces[0].len(), 4);
    }

    /// Points of an arc about `c` in the plane of `u` and `v` (unit, at right angles), `n` segments from `a0` sweeping `sweep`.
    fn arc_corners(c: [f64; 3], u: [f64; 3], v: [f64; 3], r: f64, a0: f64, sweep: f64, n: usize) -> Vec<[f64; 3]> {
        (0..=n)
            .map(|i| {
                let a = a0 + sweep * i as f64 / n as f64;
                add(c, add(scale(u, r * a.cos()), scale(v, r * a.sin())))
            })
            .collect()
    }

    fn lines_through(m: &mut Mesh, pts: &[[f64; 3]], closed: bool) -> Vec<u32> {
        let ids = poly(m, pts);
        chain(m, &ids, closed);
        ids
    }

    fn vertex_near(m: &Mesh, p: [f64; 3]) -> u32 {
        m.positions.iter().position(|q| norm(sub(*q, p)) < 1e-9).expect("a vertex there") as u32
    }

    /// Loose arcs and circles are one ARC or CIRCLE each (in the system of their normal), and come back as one arc or
    /// circle, still meeting the lines at their ends.
    #[test]
    fn loose_arcs_and_circles_are_arc_and_circle_entities() {
        use daedalus_core::curve::curve_through;
        use std::f64::consts::{FRAC_PI_2, TAU};
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let mut m = Mesh::new();
        // a quarter circle of radius 2 (12 segments, as the reader draws it), with a line on from each end
        let arc = lines_through(&mut m, &arc_corners([0.0; 3], x, y, 2.0, 0.0, FRAC_PI_2, 12), false);
        let (p, q) = (m.add_vertex([2.0, -1.0, 0.0]), m.add_vertex([-1.0, 2.0, 0.0]));
        m.lines.push([arc[0], p]);
        m.lines.push([arc[12], q]);
        // a circle of 48 segments in a tilted plane, and one of 24 segments, flat
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let (tu, tv) = ([1.0, 0.0, 0.0], [0.0, s, -s]);
        let mut tilted = arc_corners([10.0, 0.0, 5.0], tu, tv, 1.0, 0.0, TAU, 48);
        tilted.pop();
        lines_through(&mut m, &tilted, true);
        let mut flat = arc_corners([20.0, 0.0, 0.0], x, y, 1.0, 0.0, TAU, 24);
        flat.pop();
        lines_through(&mut m, &flat, true);
        let w = write_scene(&Scene::from_mesh(m.clone()), Units::Metres);
        assert_eq!(w.text.matches("0\nARC\n").count(), 1, "{}", w.text);
        assert_eq!(w.text.matches("0\nCIRCLE\n").count(), 2);
        assert_eq!(w.text.matches("0\nLINE\n").count(), 2, "only the two straight lines");
        assert_eq!(w.left_out, ["the segment count of 1 arc or circle (they open with a segment every 7.5 degrees)"]);
        let back = read(w.text.as_bytes()).unwrap().scene.root.mesh;
        // the arc: one arc again, its ends still on the lines
        let (a, b) = (vertex_near(&back, [2.0, 0.0, 0.0]), vertex_near(&back, [0.0, 2.0, 0.0]));
        let degree = |v: u32| back.lines.iter().filter(|l| l.contains(&v)).count();
        assert_eq!((degree(a), degree(b)), (2, 2), "the arc still meets the lines");
        let on = back.lines.iter().find(|l| l.contains(&a) && !l.contains(&vertex_near(&back, [2.0, -1.0, 0.0]))).unwrap();
        let c = curve_through(&back, on[0], on[1]).expect("one arc");
        assert!(!c.closed && c.segments() == 12 && (c.radius - 2.0).abs() < 1e-9 && norm(c.center) < 1e-9);
        assert!((c.sweep - FRAC_PI_2).abs() < 1e-9);
        let ends = [c.verts[0], c.verts[c.verts.len() - 1]];
        assert!(ends.contains(&a) && ends.contains(&b));
        // the tilted circle
        let t = vertex_near(&back, [11.0, 0.0, 5.0]);
        let on = back.lines.iter().find(|l| l.contains(&t)).unwrap();
        let c = curve_through(&back, on[0], on[1]).expect("one circle");
        assert!(c.closed && c.segments() == 48 && (c.radius - 1.0).abs() < 1e-9 && norm(sub(c.center, [10.0, 0.0, 5.0])) < 1e-9);
        assert!(dot(c.normal, cross(tu, tv)).abs() > 1.0 - 1e-9);
        assert_eq!(back.lines.len(), 2 + 12 + 48 + 48);
        // an arc on a face's edges stays lines
        let mut faced = Mesh::new();
        let ids = lines_through(&mut faced, &arc_corners([0.0; 3], x, y, 2.0, 0.0, FRAC_PI_2, 6), false);
        let o = faced.add_vertex([0.0; 3]);
        faced.add_face(vec![o, ids[0], ids[3]]);
        assert!(write(&Mesh { faces: Vec::new(), ..faced.clone() }, &[]).contains("ARC"), "alone, it is an arc");
        assert!(!write(&faced, &[]).contains("ARC"));
    }

    fn def(name: &str, component: bool, mesh: Mesh, instances: Vec<Instance>) -> Definition {
        Definition {
            name: name.into(),
            component,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh, instances },
        }
    }

    fn xf_near(a: &Xform, b: &Xform) -> bool {
        a.0.iter().flatten().zip(b.0.iter().flatten()).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    /// Groups and components are BLOCKs placed by INSERTs and come back as instances with the same transforms (a group as a
    /// group); one an INSERT cannot place is written as its geometry; a hidden one is left out and named; one on a layer that
    /// is off is kept.
    #[test]
    fn components_come_back_as_instances_with_their_transforms() {
        let mut tri = Mesh::new();
        let t = poly(&mut tri, &[[0.0, 0.0, 0.0], [0.3, 0.0, 0.0], [0.0, 0.2, 0.1]]);
        tri.add_face(t);
        let mut leg = Mesh::new();
        let l = poly(&mut leg, &[[0.0, 0.0, 0.0], [0.0, 0.0, -0.5]]);
        leg.lines.push([l[0], l[1]]);
        let inst = |def: usize, xf: Xform| Instance { def, xf, hidden: false, layer: 0, paint: None, id: 0 };
        let leg_at = Xform::translation([0.1, 0.1, 0.0]);
        let mut scene = Scene::default();
        scene.defs.push(def("Chair", true, tri, vec![inst(1, leg_at)]));
        scene.defs.push(def("Leg", false, leg, Vec::new()));
        scene.layers.push(Layer::new("Off", false, 1));
        let (sin, cos) = 30f64.to_radians().sin_cos();
        // turned 30 degrees about Z, twice the size, moved
        let turned = Xform([[2.0 * cos, -2.0 * sin, 0.0, 1.0], [2.0 * sin, 2.0 * cos, 0.0, 2.0], [0.0, 0.0, 2.0, 3.0]]);
        // scaled 1, 2, 3 along its own axes, mirrored, then stood up (turned a quarter about X)
        let stood = Xform([[-1.0, 0.0, 0.0, 5.0], [0.0, 0.0, -3.0, 0.0], [0.0, 2.0, 0.0, 0.5]]);
        let sheared = Xform([[1.0, 0.5, 0.0, 9.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]);
        scene.root.instances = vec![
            inst(0, turned),
            inst(0, stood),
            inst(0, sheared),
            Instance { hidden: true, ..inst(0, Xform::translation([20.0, 0.0, 0.0])) },
            Instance { layer: 1, ..inst(1, Xform::translation([30.0, 0.0, 0.0])) },
        ];
        scene.sync_layers();
        let w = write_scene(&scene, Units::Millimetres);
        assert_eq!(w.text.matches("0\nBLOCK\n").count(), 2, "one block each, shared");
        assert_eq!(w.text.matches("0\nINSERT\n").count(), 4, "three at the top, the leg in the chair");
        assert!(w.text.contains("0\nLAYER\n2\nOff\n70\n0\n62\n-7\n"), "the layer is written off");
        assert_eq!(
            w.left_out,
            [
                "1 hidden group or component (not written)",
                "2 groups and components placed with a shear or an uneven scale (written as their geometry, in what holds them)"
            ]
        );
        let back = read(w.text.as_bytes()).unwrap().scene;
        let chair = back.defs.iter().position(|d| d.name == "Chair" && d.component).unwrap();
        let leg = back.defs.iter().position(|d| !d.component).expect("the leg, a group");
        let placed: Vec<(usize, Xform, u16)> = back.root.instances.iter().map(|i| (i.def, i.xf, i.layer)).collect();
        assert_eq!(placed.len(), 3);
        assert!(placed[0].0 == chair && xf_near(&placed[0].1, &turned), "{:?}", placed[0].1);
        assert!(placed[1].0 == chair && xf_near(&placed[1].1, &stood), "{:?}", placed[1].1);
        assert!(placed[2].0 == leg && xf_near(&placed[2].1, &Xform::translation([30.0, 0.0, 0.0])));
        assert_eq!(back.layers[placed[2].2 as usize].name, "Off");
        assert!(!back.layers[placed[2].2 as usize].visible);
        let nested = &back.defs[chair].ctx.instances;
        assert!(nested.len() == 1 && nested[0].def == leg && xf_near(&nested[0].xf, &leg_at));
        // the sheared one is written out at the top: its triangle and its leg
        assert_eq!((back.root.mesh.faces.len(), back.root.mesh.lines.len()), (1, 1));
        let flat = |s: &Scene| shapes(&s.flatten());
        assert_eq!(flat(&back), flat(&scene));
        assert_eq!(back.flatten().lines.len(), scene.flatten().lines.len());
    }

    /// Text notes are TEXT, one for each line, at their point, 1/50 of the model's size high.
    #[test]
    fn text_notes_are_text_one_line_each() {
        use daedalus_core::scene::Label;
        let mut m = Mesh::new();
        let t = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        m.add_face(t);
        let mut scene = Scene::from_mesh(m);
        let label = |at: [f64; 3], point: [f64; 3], text: &str| Label { point, at, text: text.into() };
        scene.notes.labels = vec![
            label([1.0, 2.0, 0.0], [1.0, 2.0, 0.0], "Kitchen"),
            label([0.5, 0.5, 1.0], [0.0, 0.0, 0.0], "Line one\nLine {two}"),
            label([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], "Caf\u{e9} 50%%"),
        ];
        let w = write_scene(&scene, Units::Metres);
        // the model is 2 m at its largest: text 0.04 m high
        assert!(
            w.text.contains("0\nTEXT\n8\n0\n10\n1\n20\n2\n30\n0\n40\n0.04\n1\nKitchen\n72\n1\n11\n1\n21\n2\n31\n0\n73\n2\n"),
            "{}",
            w.text
        );
        // several lines: a TEXT for each, the first above the second, centred on the point together
        assert!(!w.text.contains("MTEXT"), "MTEXT needs the R2000 file structure");
        let at = |line: &str| {
            let i = w.text.find(&format!("\n1\n{line}\n")).expect(line);
            let before: Vec<&str> = w.text[..i].lines().collect();
            before.iter().rposition(|l| *l == "20").map(|k| before[k + 1].parse::<f64>().unwrap()).unwrap()
        };
        let (one, two) = (at("Line one"), at("Line {two}"));
        assert!((one - 0.53).abs() < 1e-12 && (two - 0.47).abs() < 1e-12, "{one} {two}");
        assert!(w.text.contains("\n1\nCaf\\U+00E9 50%%%%%%\n"), "{}", w.text);
        assert_eq!(w.left_out, ["the leader lines of 1 text note", "the joining of 1 text note of several lines (each line its own text)"]);
        // a long line goes on in the next TEXT, 250 characters each
        scene.notes.labels = vec![label([0.0; 3], [0.0; 3], &"x".repeat(600))];
        let long = write_scene(&scene, Units::Metres).text;
        for n in [250, 250, 100] {
            assert!(long.contains(&format!("\n1\n{}\n", "x".repeat(n))), "{n}");
        }
        assert_eq!(long.matches("\nTEXT\n").count(), 3);
        assert!(read(long.as_bytes()).is_ok(), "the file still opens");
    }

    /// Dimensions are aligned DIMENSIONs, each with its anonymous block (lines, arrowheads, the measurement).
    #[test]
    fn dimensions_are_aligned_dimensions_with_their_block() {
        use daedalus_core::scene::Dimension;
        let mut scene = Scene::default();
        scene.notes.dims = vec![
            Dimension { a: [0.0, 0.0, 0.0], b: [1.0, 0.0, 0.0], offset: [0.0, 0.5, 0.0] },
            Dimension { a: [0.0, 0.0, 0.0], b: [0.0, 0.0, 2.0], offset: [1.0, 0.0, 0.0] },
        ];
        let w = write_scene(&scene, Units::Millimetres);
        let text = &w.text;
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        assert_eq!(text.matches("0\nDIMENSION\n").count(), 2);
        // the flat one: its block, its points (in millimetres), aligned with its own block
        assert!(text.contains("0\nDIMENSION\n8\n0\n2\n*D1\n10\n1000\n20\n500\n30\n0\n"), "{text}");
        assert!(text.contains("70\n33\n13\n0\n23\n0\n33\n0\n14\n1000\n24\n0\n34\n0\n"), "{text}");
        let block = |name: &str| {
            let start = text.find(&format!("0\nBLOCK\n8\n0\n2\n{name}\n70\n1\n")).expect("the dimension's block");
            text[start..start + text[start..].find("0\nENDBLK\n").unwrap()].to_string()
        };
        let d1 = block("*D1");
        assert_eq!(d1.matches("0\nLINE\n").count(), 3, "two extension lines and the dimension line");
        assert_eq!(d1.matches("0\nSOLID\n").count(), 2, "an arrowhead at each end");
        assert!(d1.contains("0\nLINE\n8\n0\n10\n0\n20\n500\n30\n0\n11\n1000\n21\n500\n31\n0\n"), "{d1}");
        assert!(d1.contains("0\nTEXT\n8\n0\n") && d1.contains("\n1\n1000 mm\n"), "{d1}");
        // the upright one lies in its own plane (normal +Y), its text turned along it
        let d2 = block("*D2");
        assert!(d2.contains("\n1\n2000 mm\n50\n90\n"), "{d2}");
        assert!(d2.contains("210\n0\n220\n1\n230\n0\n"), "{d2}");
        assert!(text.contains("*D2\n10\n1000\n20\n0\n30\n2000\n"), "{text}");
        // only notes: the file still names its entities in a way a reader can open
        assert!(text.ends_with("0\nENDSEC\n0\nEOF\n"));
    }

    /// The points of a context's loose lines, each once.
    fn line_points(m: &Mesh) -> Vec<[f64; 3]> {
        let mut used: Vec<u32> = m.lines.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        used.iter().map(|&i| m.positions[i as usize]).collect()
    }

    #[test]
    fn a_spline_is_read_from_its_control_points_knots_and_weights() {
        // a rational quadratic: a quarter of the unit circle from (1, 0) to (0, 1)
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let src = format!(
            "0\nSPLINE\n70\n12\n71\n2\n72\n6\n73\n3\n40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n41\n1\n41\n{w}\n41\n1\n\
             10\n1\n20\n0\n30\n0\n10\n1\n20\n1\n30\n0\n10\n0\n20\n1\n30\n0\n"
        );
        let r = read(entities(&src).as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        assert_eq!(m.lines.len(), 8, "one span, eight segments");
        for p in line_points(m) {
            assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 1.0).abs() < 1e-12, "{p:?} is on the circle");
        }
        assert!(m.positions.iter().any(|&p| near(p, [1.0, 0.0, 0.0])) && m.positions.iter().any(|&p| near(p, [0.0, 1.0, 0.0])));
        // knots that do not match the control points, with no fit points, make no curve
        let bad = "0\nSPLINE\n71\n3\n40\n0\n40\n1\n10\n0\n20\n0\n10\n1\n20\n0\n0\nLINE\n11\n1\n";
        let r = read(entities(bad).as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 SPLINE whose knots, control points or fit points make no curve"]);
    }

    #[test]
    fn a_spline_given_by_fit_points_passes_through_each() {
        let fit = [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], [3.0, 1.0, 0.5]];
        let mut src = String::from("0\nSPLINE\n71\n3\n74\n4\n");
        for p in fit {
            src.push_str(&format!("11\n{}\n21\n{}\n31\n{}\n", p[0], p[1], p[2]));
        }
        let m = read(entities(&src).as_bytes()).unwrap().scene.root.mesh;
        for p in fit {
            assert!(m.positions.iter().any(|&q| near(q, p)), "{p:?} is on the curve");
        }
        assert_eq!(m.lines.len(), 3 * 8);
        // closed: back to the first point
        let closed = src.replacen("71\n3\n", "70\n1\n71\n3\n", 1);
        let m = read(entities(&closed).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 4 * 8);
        assert_eq!(m.positions.len(), 4 * 8, "every point has two lines: a loop");
    }

    #[test]
    fn an_ellipse_whole_and_half() {
        // centre (1, 1), major axis 2 along x, minor 1
        let whole = "0\nELLIPSE\n10\n1\n20\n1\n30\n0\n11\n2\n21\n0\n31\n0\n40\n0.5\n";
        let m = read(entities(whole).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 48);
        assert_eq!(m.positions.len(), 48, "closed");
        for p in &m.positions {
            let (x, y) = ((p[0] - 1.0) / 2.0, p[1] - 1.0);
            assert!((x * x + y * y - 1.0).abs() < 1e-12, "{p:?}");
        }
        // the upper half, parameters 0 to pi
        let half = format!("{whole}41\n0\n42\n{}\n", std::f64::consts::PI);
        let m = read(entities(&half).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 24);
        assert!(m.positions.iter().all(|p| p[1] >= 1.0 - 1e-12));
        assert!(m.positions.iter().any(|&p| near(p, [3.0, 1.0, 0.0])) && m.positions.iter().any(|&p| near(p, [-1.0, 1.0, 0.0])));
        // an ellipse of no size is named
        let r = read(entities("0\nELLIPSE\n11\n0\n21\n0\n31\n0\n0\nLINE\n11\n1\n").as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 ELLIPSE with no size or an angle that is not a finite number"]);
    }

    #[test]
    fn a_polygon_mesh_is_read_as_faces() {
        // 3 x 3 vertices on a flat grid: four squares
        let mut src = String::from("0\nPOLYLINE\n66\n1\n70\n16\n71\n3\n72\n3\n");
        for i in 0..3 {
            for j in 0..3 {
                src.push_str(&format!("0\nVERTEX\n70\n64\n10\n{i}\n20\n{j}\n30\n0\n"));
            }
        }
        src.push_str("0\nSEQEND\n");
        let m = read(entities(&src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 4);
        assert!(m.faces.iter().all(|f| f.len() == 4));
        // a tube: 2 rings of 4, closed round the ring (flag 32), one top corner pushed out so the two sides there bend
        let mut src = String::from("0\nPOLYLINE\n66\n1\n70\n48\n71\n2\n72\n4\n");
        for i in 0..2 {
            for (j, (x, y)) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)].into_iter().enumerate() {
                let x = if i == 1 && j == 0 { 1.5 } else { x };
                src.push_str(&format!("0\nVERTEX\n70\n64\n10\n{x}\n20\n{y}\n30\n{i}\n"));
            }
        }
        src.push_str("0\nSEQEND\n");
        let m = read(entities(&src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.iter().filter(|f| f.len() == 4).count(), 2, "the two flat sides stay four-sided");
        assert_eq!(m.faces.iter().filter(|f| f.len() == 3).count(), 4, "the two bent ones are split in two");
        // vertices that do not fill the grid are named
        let r = read(entities("0\nPOLYLINE\n70\n16\n71\n3\n72\n3\n0\nVERTEX\n0\nSEQEND\n0\nLINE\n11\n1\n").as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 POLYLINE (polygon mesh) whose vertices do not fill its rows and columns"]);
    }

    fn block_with(body: &str, model: &str) -> String {
        format!(
            "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n10\n0\n20\n0\n30\n0\n{body}0\nENDBLK\n0\nENDSEC\n\
             0\nSECTION\n2\nENTITIES\n{model}0\nENDSEC\n0\nEOF\n"
        )
    }

    #[test]
    fn an_insert_with_columns_and_rows_places_a_grid_of_copies() {
        let line = "0\nLINE\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n";
        let src = block_with(line, "0\nINSERT\n2\nB\n10\n100\n20\n0\n30\n0\n70\n2\n71\n3\n44\n10\n45\n5\n");
        let r = read(src.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let at: Vec<[f64; 3]> = r.scene.root.instances.iter().map(|i| i.xf.apply([0.0; 3])).collect();
        assert_eq!(at.len(), 6);
        for (k, (row, col)) in [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)].into_iter().enumerate() {
            assert!(near(at[k], [100.0 + 10.0 * col as f64, 5.0 * row as f64, 0.0]), "{k}: {:?}", at[k]);
        }
        // turned 90 degrees, the grid turns with it: columns run up y, rows along -x
        let src = block_with(line, "0\nINSERT\n2\nB\n50\n90\n70\n2\n71\n2\n44\n10\n45\n5\n");
        let at: Vec<[f64; 3]> = read(src.as_bytes()).unwrap().scene.root.instances.iter().map(|i| i.xf.apply([0.0; 3])).collect();
        assert!(near(at[1], [0.0, 10.0, 0.0]) && near(at[2], [-5.0, 0.0, 0.0]), "{at:?}");
        // more copies than a model holds: refused before any is made
        let src = block_with(line, "0\nINSERT\n2\nB\n70\n30000\n71\n30000\n");
        let Err(IoError::Parse(e)) = read(src.as_bytes()) else { panic!("refused") };
        assert!(e.contains("30000 x 30000"), "{e}");
        // grids that each fit but together do not: refused as soon as the total passes
        let grid = "0\nINSERT\n2\nB\n70\n1000\n71\n600\n";
        let Err(IoError::Parse(e)) = read(block_with(line, &grid.repeat(2)).as_bytes()) else { panic!("refused") };
        assert!(e.contains("places more than"), "{e}");
    }

    #[test]
    fn solid_and_trace_are_faces_with_their_corners_in_order() {
        // DXF lists a SOLID's corners 1, 2, 4, 3: round the square it is (0,0) (1,0) (1,1) (0,1)
        let src = "0\nSOLID\n10\n0\n20\n0\n11\n1\n21\n0\n12\n0\n22\n1\n13\n1\n23\n1\n";
        let m = read(entities(src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        let ring: Vec<[f64; 3]> = m.faces[0].iter().map(|&i| m.positions[i as usize]).collect();
        assert_eq!(ring.len(), 4);
        for k in 0..4 {
            let (p, q) = (ring[k], ring[(k + 1) % 4]);
            let d = (p[0] - q[0]).abs() + (p[1] - q[1]).abs();
            assert!((d - 1.0).abs() < 1e-12, "the edges are the square's sides, not its diagonals: {ring:?}");
        }
        // a TRACE whose fourth corner is its third is a triangle
        let src = "0\nTRACE\n10\n0\n20\n0\n11\n1\n21\n0\n12\n0\n22\n1\n13\n0\n23\n1\n";
        let m = read(entities(src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces, vec![vec![0, 1, 2]]);
    }

    #[test]
    fn points_and_construction_lines_are_guides() {
        let src = "0\nPOINT\n10\n1\n20\n2\n30\n3\n0\nXLINE\n10\n0\n20\n0\n30\n0\n11\n0\n21\n2\n31\n0\n\
                   0\nRAY\n10\n1\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n0\nXLINE\n11\n0\n21\n0\n31\n0\n";
        let r = read(entities(src).as_bytes()).unwrap();
        assert_eq!(
            r.scene.notes.guides,
            vec![Guide::Point([1.0, 2.0, 3.0]), Guide::Line([0.0; 3], [0.0, 1.0, 0.0]), Guide::Line([1.0, 0.0, 0.0], [1.0, 0.0, 0.0])]
        );
        assert_eq!(r.skipped, vec!["1 XLINE that is not a finite point or direction"]);
    }

    #[test]
    fn text_and_mtext_are_read_as_text() {
        let src = "0\nTEXT\n10\n1\n20\n2\n30\n0\n1\n45%%d %%c10 %%uon%%u\n\
                   0\nTEXT\n10\n0\n20\n0\n30\n0\n11\n5\n21\n6\n31\n0\n72\n1\n1\nCentred\n\
                   0\nMTEXT\n10\n3\n20\n4\n30\n0\n3\n{\\fArial|b1;Room} 1\\P\n1\n\\H2.5;Area \\S1^2; m\\U+00B2\n\
                   0\nTEXT\n10\n0\n20\n0\n30\n0\n1\n   \n";
        let r = read(entities(src).as_bytes()).unwrap();
        let labels: Vec<(&str, [f64; 3])> = r.scene.notes.labels.iter().map(|l| (l.text.as_str(), l.at)).collect();
        assert_eq!(labels, [("45° ⌀10 on", [1.0, 2.0, 0.0]), ("Centred", [5.0, 6.0, 0.0]), ("Room 1\nArea 1/2 m²", [3.0, 4.0, 0.0])]);
        assert!(r.scene.notes.labels.iter().all(|l| l.point == l.at), "no leader");
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    }

    #[test]
    fn text_in_a_block_comes_with_each_copy_and_in_the_file_s_units() {
        // a block with a word one unit right of its base, placed twice; the drawing is in millimetres
        let mut src = block_with(
            "0\nTEXT\n10\n1\n20\n0\n30\n0\n1\nTag\n0\nATTDEF\n10\n0\n20\n0\n30\n0\n1\nnot shown\n2\nT\n70\n0\n",
            "0\nINSERT\n2\nB\n10\n10\n20\n0\n30\n0\n0\nINSERT\n2\nB\n10\n0\n20\n20\n30\n0\n50\n90\n\
             0\nATTRIB\n10\n7\n20\n7\n30\n0\n1\nA-1\n2\nT\n70\n0\n0\nATTRIB\n10\n0\n20\n0\n30\n0\n1\nhidden\n2\nH\n70\n1\n0\nSEQEND\n",
        );
        src = src.replacen("0\nSECTION\n2\nBLOCKS", "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n0\nSECTION\n2\nBLOCKS", 1);
        let r = read(src.as_bytes()).unwrap();
        let mut labels: Vec<(String, [f64; 3])> = r.scene.notes.labels.iter().map(|l| (l.text.clone(), l.at)).collect();
        labels.sort_by(|a, b| a.0.cmp(&b.0).then(a.1[0].total_cmp(&b.1[0])));
        assert_eq!(labels.len(), 3, "{labels:?}");
        assert_eq!(labels[0].0, "A-1");
        assert!(near(labels[0].1, [0.007, 0.007, 0.0]));
        assert!(near(labels[1].1, [0.0, 0.021, 0.0]), "the turned copy: {:?}", labels[1]);
        assert!(near(labels[2].1, [0.011, 0.0, 0.0]), "{:?}", labels[2]);
        // a file of text alone is read
        assert_eq!(read(entities("0\nTEXT\n1\nalone\n").as_bytes()).unwrap().scene.notes.labels.len(), 1);
    }

    #[test]
    fn linear_dimensions_are_dimensions_and_other_kinds_are_drawn_from_their_block() {
        let dim = |flags: i32, angle: f64, extra: &str| {
            format!(
                "0\nDIMENSION\n2\n*D1\n70\n{flags}\n10\n4\n20\n3\n30\n0\n13\n0\n23\n0\n33\n0\n14\n4\n24\n0\n34\n0\n50\n{angle}\n{extra}"
            )
        };
        let block = "0\nLINE\n10\n0\n20\n3\n30\n0\n11\n4\n21\n3\n31\n0\n";
        let with_block = |model: String| block_with(block, &model).replace("2\nB\n", "2\n*D1\n");
        // aligned, and rotated along the line between its points: dimensions, offset 3 up
        for (flags, angle) in [(33, 0.0), (32, 0.0), (32, 180.0)] {
            let r = read(with_block(dim(flags, angle, "")).as_bytes()).unwrap();
            assert_eq!(r.scene.notes.dims, vec![Dimension { a: [0.0; 3], b: [4.0, 0.0, 0.0], offset: [0.0, 3.0, 0.0] }]);
            assert!(r.scene.root.instances.is_empty(), "not drawn twice");
        }
        // rotated across that line (a vertical dimension of points side by side), its own text, an angular one: the block
        for model in [dim(32, 90.0, ""), dim(33, 0.0, "1\n4 m exactly\n"), dim(34, 0.0, "")] {
            let r = read(with_block(model.clone()).as_bytes()).unwrap();
            assert!(r.scene.notes.dims.is_empty(), "{model}");
            assert_eq!(r.scene.root.instances.len(), 1);
            assert_eq!(r.scene.defs[0].ctx.mesh.lines.len(), 1);
            assert!(!r.scene.defs[0].component, "a dimension's drawing is a group, not a component to reuse");
        }
        // a kind DXF does not have (7) is drawn from its block too
        let r = read(with_block(dim(39, 0.0, "")).as_bytes()).unwrap();
        assert_eq!(r.scene.root.instances.len(), 1);
        let r = read(entities(&format!("{}0\nLINE\n11\n1\n", dim(39, 0.0, ""))).as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 DIMENSION (of no known kind) without its block"]);
        // an angular one whose block is missing is named
        let r = read(entities(&format!("{}0\nLINE\n11\n1\n", dim(34, 0.0, ""))).as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 DIMENSION (angular) without its block"]);
    }

    /// A HATCH with polyline boundaries, each a list of (x, y, bulge).
    fn hatch_of(paths: &[&[(f64, f64, f64)]]) -> String {
        let mut s = format!("0\nHATCH\n10\n0\n20\n0\n30\n2\n210\n0\n220\n0\n230\n1\n2\nSOLID\n70\n1\n71\n0\n91\n{}\n", paths.len());
        for p in paths {
            let _ = write!(s, "92\n2\n72\n1\n73\n1\n93\n{}\n", p.len());
            for (x, y, b) in p.iter() {
                let _ = write!(s, "10\n{x}\n20\n{y}\n42\n{b}\n");
            }
            s.push_str("97\n0\n");
        }
        s.push_str("75\n1\n76\n1\n98\n1\n10\n5\n20\n5\n");
        s
    }

    #[test]
    fn a_hatch_is_a_face_with_its_islands_as_holes() {
        let outer: &[(f64, f64, f64)] = &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)];
        // the island runs the same way round as the outline: which is a hole is found by what lies inside what
        let island: &[(f64, f64, f64)] = &[(4.0, 4.0, 0.0), (6.0, 4.0, 0.0), (6.0, 6.0, 0.0), (4.0, 6.0, 0.0)];
        // an island in the island is filled again
        let inner: &[(f64, f64, f64)] = &[(4.5, 4.5, 0.0), (5.5, 4.5, 0.0), (5.5, 5.5, 0.0), (4.5, 5.5, 0.0)];
        let m = read(entities(&hatch_of(&[outer, island, inner])).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 2);
        assert_eq!(m.holes.first().map(Vec::len), Some(1), "the outline has the island as its hole");
        assert!(m.positions.iter().all(|p| p[2] == 2.0), "at the hatch's elevation");
        let ring = |f: usize| m.faces[f].iter().map(|&i| m.positions[i as usize]).collect::<Vec<_>>();
        assert!(shapes::area(&ring(0)) > 0.0 && shapes::area(&ring(1)) > 0.0, "facing along the extrusion direction");
        // a bulge makes a rounded side: a disc of two half circles
        let disc: &[(f64, f64, f64)] = &[(1.0, 0.0, 1.0), (-1.0, 0.0, 1.0)];
        let m = read(entities(&hatch_of(&[disc])).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.faces[0].len(), 48);
    }

    #[test]
    fn a_hatch_boundary_of_edges_joins_lines_and_arcs() {
        // a D: the straight side from (-1, 0) to (1, 0), then the arc over the top back to (-1, 0); written once with a
        // counter-clockwise arc, once with the arc clockwise from (-1, 0) to (1, 0) and the line after it
        let ccw = "93\n2\n72\n1\n10\n-1\n20\n0\n11\n1\n21\n0\n72\n2\n10\n0\n20\n0\n40\n1\n50\n0\n51\n180\n73\n1\n";
        let cw = "93\n2\n72\n2\n10\n0\n20\n0\n40\n1\n50\n180\n51\n360\n73\n0\n72\n1\n10\n1\n20\n0\n11\n-1\n21\n0\n";
        for edges in [ccw, cw] {
            let src = format!("0\nHATCH\n10\n0\n20\n0\n30\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n1\n{edges}97\n0\n75\n1\n");
            let r = read(entities(&src).as_bytes()).unwrap();
            assert!(r.skipped.is_empty(), "{:?}", r.skipped);
            let m = r.scene.root.mesh;
            assert_eq!(m.faces.len(), 1);
            let ring: Vec<[f64; 3]> = m.faces[0].iter().map(|&i| m.positions[i as usize]).collect();
            assert!(ring.iter().all(|p| p[1] > -1e-12), "the top half: {ring:?}");
            let area = shapes::area(&ring);
            assert!((area - std::f64::consts::FRAC_PI_2).abs() < 0.01, "{area}");
        }
        // a boundary that cannot be read is named
        let r = read(entities("0\nHATCH\n91\n1\n92\n1\n93\n1\n72\n9\n0\nLINE\n11\n1\n").as_bytes()).unwrap();
        assert_eq!(r.skipped, vec!["1 HATCH whose boundary cannot be read"]);
    }

    /// DAE-85: a HATCH boundary edge that is a spline given by fit points is the cubic through them, along its end tangents
    /// when it has them: a dome from (0, 0) through (3, 4) to (6, 0), closed by a line, is at (15/16, 21/8) a quarter of the
    /// way along going up at the start and down at the end, and at (3/2, 11/4) with no bend at its ends.
    #[test]
    fn a_hatch_spline_edge_follows_its_fit_points_and_end_tangents() {
        let fit = "72\n4\n94\n3\n73\n0\n74\n0\n95\n0\n96\n0\n97\n3\n11\n0\n21\n0\n11\n3\n21\n4\n11\n6\n21\n0\n";
        let line = "72\n1\n10\n6\n20\n0\n11\n0\n21\n0\n";
        let tangents = "12\n0\n22\n1\n13\n0\n23\n-1\n";
        for (ends, at) in [(tangents, [15.0 / 16.0, 21.0 / 8.0, 0.0]), ("", [1.5, 2.75, 0.0])] {
            let src =
                format!("0\nHATCH\n10\n0\n20\n0\n30\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n1\n93\n2\n{fit}{ends}{line}97\n0\n75\n1\n");
            let r = read(entities(&src).as_bytes()).unwrap();
            assert!(r.skipped.is_empty(), "{:?}", r.skipped);
            let m = r.scene.root.mesh;
            assert_eq!(m.faces.len(), 1);
            let ring: Vec<[f64; 3]> = m.faces[0].iter().map(|&i| m.positions[i as usize]).collect();
            assert!(ring.iter().any(|&p| norm(sub(p, at)) < 1e-9), "{ends:?}: {ring:?}");
            assert_eq!(ring.len(), 2 * 8 + 1, "eight segments from each point to the next, and the line back");
        }
    }

    #[test]
    fn a_line_on_top_of_one_on_another_layer_is_read_once_and_noted() {
        let src = "0\nLINE\n8\nA\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n0\nLINE\n8\nB\n10\n1\n20\n0\n30\n0\n11\n0\n21\n0\n31\n0\n\
                   0\nLINE\n8\nA\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n";
        let r = read(entities(src).as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.len(), 1);
        assert_eq!(r.scene.layers[m.edge_layer(m.lines[0][0], m.lines[0][1]) as usize].name, "A", "the first one's layer");
        assert_eq!(r.notes, ["1 line lay on a line on another layer and was read once, on the first one's layer", NO_UNITS]);
    }

    #[test]
    fn mtext_formatting_is_taken_out() {
        assert_eq!(shapes::mtext("\\pxqc;{\\C1;red} \\Lunder\\l \\\\ \\{x\\} a^Jb"), "red under \\ {x} a\nb");
        assert_eq!(shapes::mtext("\\A1;\\S3#4;\\~in"), "3/4\u{a0}in");
        assert_eq!(shapes::plain_text("100%%% %%177 x"), "100% ± x");
    }
    #[test]
    fn text_and_dimensions_come_back_after_a_round_trip() {
        use daedalus_core::scene::{Dimension, Label};
        let mut scene = Scene::default();
        scene.notes.labels = vec![Label { point: [1.0, 2.0, 0.0], at: [1.0, 2.0, 0.0], text: "Kitchen 45° ⌀ 50%".into() }];
        scene.notes.dims = vec![
            Dimension { a: [0.0, 0.0, 0.0], b: [1.0, 0.0, 0.0], offset: [0.0, 0.5, 0.0] },
            Dimension { a: [0.0, 0.0, 0.0], b: [0.0, 0.0, 2.0], offset: [1.0, 0.0, 0.0] },
        ];
        for units in [Units::Metres, Units::Millimetres] {
            let back = read(write_scene(&scene, units).text.as_bytes()).unwrap();
            assert!(back.skipped.is_empty(), "{:?}", back.skipped);
            assert_eq!(back.scene.notes.labels.len(), 1);
            assert_eq!(back.scene.notes.labels[0].text, "Kitchen 45° ⌀ 50%");
            assert!(near(back.scene.notes.labels[0].at, [1.0, 2.0, 0.0]));
            assert_eq!(back.scene.notes.dims.len(), 2, "dimensions, not their drawn blocks");
            for (d, e) in back.scene.notes.dims.iter().zip(&scene.notes.dims) {
                assert!(near(d.a, e.a) && near(d.b, e.b) && near(d.offset, e.offset), "{d:?} for {e:?}");
            }
            assert!(back.scene.root.instances.is_empty());
        }
    }

    /// DAE-46: a layer's colour (View > Colour by Layer) is written as the layer's true colour (group 420) and read back;
    /// a file that gives a layer none gives it the colour a new layer there gets.
    #[test]
    fn a_layer_s_colour_goes_out_as_its_true_colour_and_comes_back() {
        let mut m = Mesh::new();
        let t = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        m.add_face(t);
        let mut scene = Scene::from_mesh(m);
        scene.layers.push(Layer { color: [10, 20, 30], ..Layer::new("Walls", true, 1) });
        scene.root.mesh.set_layer(0, 1);
        let w = write_scene(&scene, Units::Millimetres);
        assert!(w.text.contains("0\nLAYER\n2\nWalls\n70\n0\n62\n7\n420\n660510\n"), "{}", w.text);
        let back = read(w.text.as_bytes()).unwrap().scene;
        assert_eq!(back.layers.iter().map(|l| l.color).collect::<Vec<_>>(), [scene.layers[0].color, [10, 20, 30]]);
        let plain = w.text.replace("420\n660510\n", "");
        assert_eq!(read(plain.as_bytes()).unwrap().scene.layers[1].color, layer_color(1));
    }
    /// DAE-85: arcs are written with their own centres, radii and angles (no rounding noise, ends not moved), and two arcs end
    /// to end, and an arc and a line, still meet once read: the reader welds the ends it works out to the corners at them.
    #[test]
    fn two_arcs_end_to_end_come_back_as_two_arcs_with_their_own_numbers() {
        use daedalus_core::curve::curve_through;
        use std::f64::consts::{FRAC_PI_2, PI};
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let mut m = Mesh::new();
        // an S: a quarter round the origin from (1, 0) to (0, 1), then a quarter round (0, 2) on to (-1, 2), 12 segments
        // each, and a line down from (1, 0)
        let first = lines_through(&mut m, &arc_corners([0.0; 3], x, y, 1.0, 0.0, FRAC_PI_2, 12), false);
        let second = arc_corners([0.0, 2.0, 0.0], x, y, 1.0, 1.5 * PI, -FRAC_PI_2, 12);
        let ids: Vec<u32> = std::iter::once(first[12]).chain(second[1..].iter().map(|&p| m.add_vertex(p))).collect();
        chain(&mut m, &ids, false);
        let below = m.add_vertex([1.0, -1.0, 0.0]);
        m.lines.push([first[0], below]);
        let w = write_scene(&Scene::from_mesh(m), Units::Metres);
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        assert_eq!(w.text.matches("0\nLINE\n").count(), 1, "{}", w.text);
        assert!(w.text.contains("0\nARC\n8\n0\n62\n7\n10\n0\n20\n0\n30\n0\n40\n1\n50\n0\n51\n90\n0\n"), "{}", w.text);
        assert!(w.text.contains("0\nARC\n8\n0\n62\n7\n10\n0\n20\n2\n30\n0\n40\n1\n50\n180\n51\n270\n0\n"), "{}", w.text);
        let back = read(w.text.as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(back.lines.len(), 12 + 12 + 1);
        let (start, joint) = (vertex_near(&back, [1.0, 0.0, 0.0]), vertex_near(&back, [0.0, 1.0, 0.0]));
        let degree = |v: u32| back.lines.iter().filter(|l| l.contains(&v)).count();
        assert_eq!((degree(start), degree(joint)), (2, 2), "the line meets the first arc, the arcs meet each other");
        let down = vertex_near(&back, [1.0, -1.0, 0.0]);
        for (centre, end) in [([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), ([0.0, 2.0, 0.0], [-1.0, 2.0, 0.0])] {
            let v = vertex_near(&back, end);
            let on = back.lines.iter().find(|l| l.contains(&v) && !l.contains(&down)).unwrap();
            let c = curve_through(&back, on[0], on[1]).expect("an arc");
            assert!(!c.closed && c.segments() == 12 && (c.radius - 1.0).abs() < 1e-9, "{c:?}");
            assert!(norm(sub(c.center, centre)) < 1e-9 && (c.sweep - FRAC_PI_2).abs() < 1e-9, "{c:?}");
            assert!(c.verts.contains(&joint), "each arc ends at the joint");
        }
        // an arc read from a file is written back with the file's numbers, its end still on the line at it
        let src = "0\nARC\n10\n5\n20\n5\n30\n0\n40\n1000\n50\n90\n51\n180\n\
                   0\nLINE\n10\n5\n20\n1005\n30\n0\n11\n5\n21\n2000\n31\n0\n";
        let opened = read(entities(src).as_bytes()).unwrap().scene;
        assert_eq!(opened.root.mesh.positions.len(), 13 + 1, "the arc's corners and the line's far end");
        let again = write_scene(&opened, Units::Metres).text;
        assert!(again.contains("0\nARC\n8\n0\n62\n7\n10\n5\n20\n5\n30\n0\n40\n1000\n50\n90\n51\n180\n0\n"), "{again}");
        assert!(again.contains("0\nLINE\n8\n0\n62\n7\n10\n5\n20\n1005\n30\n0\n11\n5\n21\n2000\n31\n0\n"), "the line as given: {again}");
        assert_eq!(read(again.as_bytes()).unwrap().scene.root.mesh.positions.len(), 13 + 1);
    }

    /// DAE-85: an arc about a centre of many digits (a third, in a turned plane) is written with the angles it has, measured
    /// from the centre as written, so it opens with the segments it had (the sweep came out a whisker wide, a segment more);
    /// opened and saved again, it gives the very same numbers (they drifted with every save). A short arc of three segments
    /// with lines on from both ends (DAE-90) is placed from its start, so it comes back on the circle it was written with.
    #[test]
    fn arcs_keep_their_numbers_and_segments_through_saves() {
        use std::f64::consts::{FRAC_PI_2, PI};
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let mut m = Mesh::new();
        // a quarter round (1/3, 2/3) from 90 to 180 degrees, a line on from its start
        let third = lines_through(&mut m, &arc_corners([1.0 / 3.0, 2.0 / 3.0, 0.0], x, y, 1.0, FRAC_PI_2, FRAC_PI_2, 12), false);
        let up = m.add_vertex([1.0 / 3.0, 3.0, 0.0]);
        m.lines.push([third[0], up]);
        // a quarter round (3, 4, 5) in a plane at 45 degrees
        lines_through(&mut m, &arc_corners([3.0, 4.0, 5.0], x, [0.0, s, s], 2.0, 0.0, FRAC_PI_2, 12), false);
        // a Reuleaux triangle: three arcs of 60 degrees end to end, about its corners
        let r3 = 75f64.sqrt();
        let a = lines_through(&mut m, &arc_corners([20.0, 0.0, 0.0], x, y, 10.0, 0.0, PI / 3.0, 8), false);
        let b = arc_corners([30.0, 0.0, 0.0], x, y, 10.0, 2.0 * PI / 3.0, PI / 3.0, 8);
        let b: Vec<u32> = std::iter::once(a[8]).chain(b[1..].iter().map(|&p| m.add_vertex(p))).collect();
        chain(&mut m, &b, false);
        let c = arc_corners([25.0, r3, 0.0], x, y, 10.0, 4.0 * PI / 3.0, PI / 3.0, 8);
        let c: Vec<u32> = std::iter::once(b[8]).chain(c[1..8].iter().map(|&p| m.add_vertex(p))).chain([a[0]]).collect();
        chain(&mut m, &c, false);
        // 20 degrees round (1/3, 2/7) from 0.1 radians, in three segments, with lines on from both ends
        let short = lines_through(&mut m, &arc_corners([1.0 / 3.0, 2.0 / 7.0, 0.0], x, y, 1.0 / 3.0, 0.1, 20f64.to_radians(), 3), false);
        let (p, q) = (m.add_vertex([5.0, 5.0, 0.0]), m.add_vertex([-5.0, 5.0, 0.0]));
        m.lines.push([short[0], p]);
        m.lines.push([short[3], q]);
        let lines = m.lines.len();
        let first = write_scene(&Scene::from_mesh(m), Units::Metres);
        assert!(first.left_out.is_empty(), "every arc opens with its segments: {:?}", first.left_out);
        for arc in [
            "10\n0.3333333333333\n20\n0.6666666666667\n30\n0\n40\n1\n50\n90\n51\n180\n0\n",
            "10\n3\n20\n6.363961030679\n30\n0.707106781187\n40\n2\n50\n0\n51\n90\n210\n0\n220\n-0.7071067811865\n230\n0.7071067811865\n",
            "10\n20\n20\n0\n30\n0\n40\n10\n50\n0\n51\n60\n0\n",
            "10\n30\n20\n0\n30\n0\n40\n10\n50\n120\n51\n180\n0\n",
            "10\n25\n20\n8.660254037844\n30\n0\n40\n10\n50\n240\n51\n300\n0\n",
        ] {
            assert!(first.text.contains(&format!("0\nARC\n8\n0\n62\n7\n{arc}")), "{arc}{}", first.text);
        }
        // the short arc: its radius and angles tidy, its centre placed from its start, where the line meets it
        let model = sections(ascii_pairs(first.text.as_bytes())).model;
        let short = model.iter().find(|e| e.name == "ARC" && e.or(40, 0.0) < 0.5).expect("the short arc");
        assert_eq!((short.or(40, 0.0), short.or(50, 0.0), short.or(51, 0.0)), (0.3333333333333, 5.7295779513, 25.7295779513));
        assert!(norm(sub(short.point(10), [1.0 / 3.0, 2.0 / 7.0, 0.0])) < 1e-13, "{:?}", short.point(10));
        assert_eq!(first.text.matches("0\nLINE\n").count(), 3);
        let mut text = first.text.clone();
        for _ in 0..3 {
            let back = read(text.as_bytes()).unwrap().scene;
            assert_eq!(back.root.mesh.lines.len(), lines, "the same segments, the lines still meeting the arcs");
            let again = write_scene(&back, Units::Metres);
            assert!(again.left_out.is_empty(), "{:?}", again.left_out);
            assert_eq!(again.text, first.text, "saved again, the same numbers");
            text = again.text;
        }
        // an arc of 20 degrees in a file opens with three segments (DAE-90)
        let m = read(entities("0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n10\n51\n30\n").as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 3);
    }

    /// DAE-90: an arc of 22.5 degrees or less opens with three segments, and one of three segments is written as one arc: with
    /// tidy numbers when nothing meets its ends, or when the lines meeting them in a file lie on the arc to the last digits;
    /// placed from the end a line meets when they do not. Saved again, each gives the same numbers.
    #[test]
    fn short_arcs_open_with_three_segments_and_save_the_same() {
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        // from a file: lines on from both ends, given to fifteen digits
        let src = "0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n10\n51\n30\n\
                   0\nLINE\n10\n0.984807753012208\n20\n0.173648177666930\n30\n0\n11\n3\n21\n0\n31\n0\n\
                   0\nLINE\n10\n0.866025403784439\n20\n0.5\n30\n0\n11\n0\n21\n3\n31\n0\n";
        let opened = read(entities(src).as_bytes()).unwrap().scene;
        assert_eq!(opened.root.mesh.lines.len(), 3 + 2, "three segments and the two lines");
        let again = write_scene(&opened, Units::Metres);
        assert!(again.left_out.is_empty(), "{:?}", again.left_out);
        assert!(again.text.contains("0\nARC\n8\n0\n62\n7\n10\n0\n20\n0\n30\n0\n40\n1\n50\n10\n51\n30\n0\n"), "{}", again.text);
        // drawn here: three segments free at both ends, and three with a line on from the last corner only
        let mut m = Mesh::new();
        lines_through(&mut m, &arc_corners([2.0, 3.0, 0.0], x, y, 0.7, 0.5, 15f64.to_radians(), 3), false);
        let met = lines_through(&mut m, &arc_corners([-4.0 / 3.0, 5.0 / 7.0, 0.0], x, y, 2.0 / 9.0, 2.0, 0.3, 3), false);
        let p = m.add_vertex([-5.0, -5.0, 0.0]);
        m.lines.push([met[3], p]);
        let lines = m.lines.len();
        let first = write_scene(&Scene::from_mesh(m), Units::Metres);
        assert!(first.left_out.is_empty(), "{:?}", first.left_out);
        assert!(first.text.contains("0\nARC\n8\n0\n62\n7\n10\n2\n20\n3\n30\n0\n40\n0.7\n"), "free ends, tidy numbers: {}", first.text);
        let model = sections(ascii_pairs(first.text.as_bytes())).model;
        let placed = model.iter().find(|e| e.name == "ARC" && e.or(40, 0.0) < 0.5).expect("the arc met at its end");
        assert_eq!(placed.or(40, 0.0), 0.2222222222222);
        assert!(norm(sub(placed.point(10), [-4.0 / 3.0, 5.0 / 7.0, 0.0])) < 1e-12, "{:?}", placed.point(10));
        let mut text = first.text.clone();
        for _ in 0..3 {
            let back = read(text.as_bytes()).unwrap().scene;
            assert_eq!(back.root.mesh.lines.len(), lines, "three segments each, the line still meeting its arc");
            let again = write_scene(&back, Units::Metres);
            assert!(again.left_out.is_empty(), "{:?}", again.left_out);
            assert_eq!(again.text, first.text, "saved again, the same numbers");
            text = again.text;
        }
    }

    /// DAE-85: points closer than a billionth of the drawing's size are one point; points further apart stay two.
    #[test]
    fn points_a_rounding_error_apart_are_one_and_points_further_apart_are_two() {
        // the arc's end at 90 degrees works out as (6e-17, 1); the line starts at (0, 1)
        let src = "0\nARC\n10\n0\n20\n0\n30\n0\n40\n1\n50\n0\n51\n90\n0\nLINE\n10\n0\n20\n1\n30\n0\n11\n-1\n21\n1\n31\n0\n\
                   0\nLINE\n10\n0\n20\n0\n30\n0\n11\n0.000001\n21\n0\n31\n0\n";
        let m = read(entities(src).as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(m.lines.len(), 12 + 1 + 1);
        assert_eq!(m.positions.len(), 13 + 1 + 2, "the arc's 13 corners, the line's far end, the short line's two ends");
    }

    /// DAE-85: far from the origin, what is not drawn through points (a polyline's elevation point at (0, 0), text, a text
    /// direction, a hatch's elevation point, a dimension's unused point) does not stretch the drawing's size to the origin:
    /// two lines a ten-thousandth apart a million out stay apart.
    #[test]
    fn far_from_the_origin_points_a_little_apart_stay_apart() {
        let src = "0\nPOLYLINE\n66\n1\n10\n0\n20\n0\n30\n0\n0\nVERTEX\n10\n1000000\n20\n1000000\n0\nVERTEX\n10\n1000001\n20\n1000000\n\
                   0\nSEQEND\n0\nMTEXT\n10\n1000000\n20\n1000002\n30\n0\n11\n1\n21\n0\n31\n0\n1\nA\n\
                   0\nHATCH\n10\n0\n20\n0\n30\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n2\n72\n0\n73\n1\n93\n3\n\
                   10\n1000000\n20\n1000003\n10\n1000001\n20\n1000003\n10\n1000000\n20\n1000004\n97\n0\n75\n1\n\
                   0\nLINE\n10\n1000000\n20\n1000001\n30\n0\n11\n1000001\n21\n1000001\n31\n0\n\
                   0\nLINE\n10\n1000001.0001\n20\n1000001\n30\n0\n11\n1000002\n21\n1000001\n31\n0\n";
        let r = read(entities(src).as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        assert_eq!(m.faces.len(), 1, "the hatch");
        assert_eq!(m.positions.len(), 2 + 3 + 4, "the polyline's two ends, the hatch's corners, the lines' four ends");
    }

    /// DAE-85: a face's colour is written on its 3DFACEs (the nearest colour number, 62, and the colour itself, 420) and read
    /// back; a face with no colour is written and read with none.
    #[test]
    fn face_colours_are_written_and_read_back() {
        let mut m = Mesh::new();
        let l = poly(&mut m, &[[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]]);
        m.add_face(l);
        m.set_color(0, Some([200, 100, 50].into()));
        let t = poly(&mut m, &[[5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [5.0, 1.0, 0.0]]);
        m.add_face(t);
        m.set_color(1, Some([255, 0, 0].into()));
        let q = poly(&mut m, &[[8.0, 0.0, 0.0], [9.0, 0.0, 0.0], [9.0, 1.0, 0.0], [8.0, 1.0, 0.0]]);
        m.add_face(q);
        let w = write_scene(&Scene::from_mesh(m.clone()), Units::Metres);
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        assert_eq!(w.text.matches("\n420\n13132850\n").count(), 4, "the L as four triangles, each with its colour");
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n1\n420\n16711680\n"), "red is colour number 1: {}", w.text);
        assert_eq!(w.text.matches("\n62\n").count(), 6, "four for the L, one for the triangle, one for the square");
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n7\n10\n8\n"), "the square has no paint: colour 7, not its layer's: {}", w.text);
        let back = read(w.text.as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(shapes(&back), shapes(&m));
        let mut painted: Vec<(usize, Option<[u8; 3]>)> =
            (0..back.faces.len()).map(|f| (back.faces[f].len(), back.color_of(f).map(|p| p.rgb))).collect();
        painted.sort();
        assert_eq!(painted, [(3, Some([255, 0, 0])), (4, None), (6, Some([200, 100, 50]))]);
    }

    /// DAE-90: a loose line's colour is written on its LINE (the nearest colour number and the colour itself), an arc's on
    /// its ARC, and read back on every segment; a line with none is written with colour 7, not its layer's. A curve of two
    /// colours is lines, not one arc; a face edge's colour, which a 3DFACE has no place for, is named as left out.
    #[test]
    fn line_colours_are_written_and_read_back() {
        use std::f64::consts::FRAC_PI_2;
        let (x, y) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let (red, blue) = ([255, 0, 0], [0, 0, 255]);
        let mut m = Mesh::new();
        let l = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [5.0, 5.0, 0.0], [6.0, 5.0, 0.0]]);
        m.lines.extend([[l[0], l[1]], [l[2], l[3]]]);
        m.set_edge_color(l[0], l[1], Some(red));
        let arc = lines_through(&mut m, &arc_corners([10.0, 0.0, 0.0], x, y, 2.0, 0.0, FRAC_PI_2, 12), false);
        let two = lines_through(&mut m, &arc_corners([20.0, 0.0, 0.0], x, y, 2.0, 0.0, FRAC_PI_2, 12), false);
        for k in 0..12 {
            m.set_edge_color(arc[k], arc[k + 1], Some(blue));
            m.set_edge_color(two[k], two[k + 1], Some(if k < 6 { red } else { blue }));
        }
        let t = poly(&mut m, &[[30.0, 0.0, 0.0], [31.0, 0.0, 0.0], [30.0, 1.0, 0.0]]);
        m.add_face(t.clone());
        m.set_edge_color(t[0], t[1], Some(red));
        let w = write_scene(&Scene::from_mesh(m), Units::Metres);
        assert_eq!(w.left_out, ["the colours of 1 face edge (only a loose line is written with its colour)"]);
        assert!(w.text.contains("0\nLINE\n8\n0\n62\n1\n420\n16711680\n10\n0\n20\n0\n30\n0\n11\n1\n"), "{}", w.text);
        assert!(w.text.contains("0\nLINE\n8\n0\n62\n7\n10\n5\n"), "no colour: 7, not the layer's: {}", w.text);
        assert!(w.text.contains("0\nARC\n8\n0\n62\n5\n420\n255\n10\n10\n20\n0\n30\n0\n40\n2\n50\n0\n51\n90\n"), "{}", w.text);
        assert_eq!(w.text.matches("0\nARC\n").count(), 1, "the curve of two colours is lines");
        let back = read(w.text.as_bytes()).unwrap().scene.root.mesh;
        let colour = |p: [f64; 3], q: [f64; 3]| back.edge_color(vertex_near(&back, p), vertex_near(&back, q));
        assert_eq!(colour([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), Some(red));
        assert_eq!(colour([5.0, 5.0, 0.0], [6.0, 5.0, 0.0]), None);
        assert_eq!(colour([30.0, 0.0, 0.0], [31.0, 0.0, 0.0]), None, "the face edge's colour is left out");
        let count = |c: [u8; 3]| back.edge_colors.iter().filter(|e| e.1 == c).count();
        assert_eq!((count(red), count(blue)), (1 + 6, 12 + 6), "every segment of each curve in its colour");
        assert_eq!(back.edge_colors.len(), 1 + 12 + 12);
    }

    /// DAE-90: a line's colour comes from its colour number, its true colour, its layer's (BYLAYER) and in a block from the
    /// INSERT that places it (BYBLOCK): each copy in its own, the copy's paint (DAE-96); a polyline's every segment takes the
    /// polyline's.
    #[test]
    fn line_colours_are_read_from_numbers_layers_and_inserts() {
        let line = |codes: &str, x: i32| format!("0\nLINE\n{codes}10\n{x}\n20\n0\n30\n0\n11\n{x}\n21\n1\n31\n0\n");
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nGreen\n70\n0\n62\n3\n0\nENDTAB\n0\nENDSEC\n";
        let ents = [
            line("8\n0\n62\n1\n", 0),
            line("8\n0\n62\n5\n420\n65280\n", 2),
            line("8\nGreen\n", 4),
            line("8\n0\n", 6),
            "0\nLWPOLYLINE\n8\n0\n62\n5\n90\n3\n70\n0\n10\n8\n20\n0\n10\n9\n20\n0\n10\n9\n20\n1\n".to_string(),
        ]
        .concat();
        let m = read(format!("{table}{}", entities(&ents)).as_bytes()).unwrap().scene.root.mesh;
        let colour = |x: f64| m.edge_color(vertex_near(&m, [x, 0.0, 0.0]), vertex_near(&m, [x, 1.0, 0.0]));
        let (red, green, blue) = (Some([255, 0, 0]), Some([0, 255, 0]), Some([0, 0, 255]));
        assert_eq!([0.0, 2.0, 4.0, 6.0].map(colour), [red, green, green, None], "a number, a true colour, the layer's, none");
        let corner = |p: [f64; 3]| vertex_near(&m, p);
        assert_eq!(m.edge_color(corner([8.0, 0.0, 0.0]), corner([9.0, 0.0, 0.0])), blue);
        assert_eq!(m.edge_color(corner([9.0, 0.0, 0.0]), corner([9.0, 1.0, 0.0])), blue);
        // a block of a line BYBLOCK, placed red and blue: one definition, its line of no colour, each copy painted its own
        let insert = |colour: i32, x: i32| format!("0\nINSERT\n8\n0\n62\n{colour}\n2\nB\n10\n{x}\n20\n0\n30\n0\n");
        let r = read(block_with(&line("8\n0\n62\n0\n", 0), &[insert(1, 0), insert(5, 10)].concat()).as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), 1);
        assert!(r.scene.defs[0].ctx.mesh.edge_colors.is_empty());
        let paints: Vec<Option<[u8; 3]>> = r.scene.root.instances.iter().map(|i| i.paint.map(|p| p.rgb)).collect();
        assert_eq!(paints, [red, blue]);
        let mut shown: Vec<[u8; 3]> = r.scene.flatten().edge_colors.iter().map(|e| e.1).collect();
        shown.sort_unstable();
        assert_eq!(shown, [[0, 0, 255], [255, 0, 0]], "each copy's line in its paint");
    }

    /// DAE-85: the colour number written beside a true colour is the nearest one, and a grey's (black and white too) the
    /// nearest grey, so a reader that knows only colour numbers shows no hue that is not there.
    #[test]
    fn a_grey_is_written_as_the_nearest_grey_colour_number() {
        assert_eq!(nearest_aci([255, 0, 0]), 1);
        assert_eq!(nearest_aci([40, 0, 0]), 18, "a dark red");
        assert_eq!(nearest_aci([0, 0, 0]), 250, "black: the darkest grey, not the dark red nearer it");
        assert_eq!(nearest_aci([255, 255, 255]), 255, "white: never 7, white or black by the background");
        assert_eq!(nearest_aci([120, 120, 120]), 8);
        let mut m = Mesh::new();
        let t = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        m.add_face(t);
        m.set_color(0, Some([0, 0, 0].into()));
        let w = write_scene(&Scene::from_mesh(m), Units::Metres);
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n250\n420\n0\n"), "{}", w.text);
        let back = read(w.text.as_bytes()).unwrap().scene.root.mesh;
        assert_eq!(back.color_of(0).map(|p| p.rgb), Some([0, 0, 0]), "the true colour wins");
    }

    /// DAE-85: a face's colour comes from its colour number (the AutoCAD Colour Index; 7, white or black by the background, is
    /// none), its true colour (which wins), its layer's (BYLAYER, the default), and in a block from the INSERT that places it
    /// (BYBLOCK, and BYLAYER on layer 0): each copy in its own (DAE-90), from a definition of its own when it takes two
    /// different colours, else as its paint (DAE-96).
    #[test]
    fn face_colours_are_read_from_numbers_true_colours_layers_and_inserts() {
        let tri = |codes: &str, x: i32| {
            format!("0\n3DFACE\n{codes}10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n", x + 1)
        };
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nGreen\n70\n0\n62\n3\n\
                     0\nLAYER\n2\nBlue\n70\n0\n62\n1\n420\n255\n0\nLAYER\n2\nPlain\n70\n0\n62\n7\n0\nENDTAB\n0\nENDSEC\n";
        let ents = [
            tri("8\n0\n62\n1\n", 0),
            tri("8\n0\n62\n5\n420\n65280\n", 2),
            tri("8\nGreen\n", 4),
            tri("8\nBlue\n62\n256\n", 6),
            tri("8\nPlain\n", 8),
            tri("8\n0\n62\n30\n", 10),
            tri("8\n0\n62\n8\n", 12),
            tri("8\n0\n62\n0\n", 14),
        ]
        .concat();
        let r = read(format!("{table}{}", entities(&ents)).as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        let rgb: Vec<Option<[u8; 3]>> = (0..m.faces.len()).map(|f| m.color_of(f).map(|p| p.rgb)).collect();
        assert_eq!(
            rgb,
            [
                Some([255, 0, 0]),   // colour number 1
                Some([0, 255, 0]),   // the true colour, not number 5's blue
                Some([0, 255, 0]),   // BYLAYER: the layer's number 3
                Some([0, 0, 255]),   // the layer's true colour
                None,                // the layer's number 7
                Some([255, 127, 0]), // a colour of the wheel
                Some([128, 128, 128]),
                None, // BYBLOCK outside a block
            ]
        );
        // a block of a face BYBLOCK and a face BYLAYER on layer 0, placed red on layer Green twice: red and green, one
        // definition; placed blue on Green, and red on layer Blue: each copy shows its own colours, from a definition of its own
        let body = format!("{}{}", tri("8\n0\n62\n0\n", 0), tri("8\n0\n", 2));
        let insert = |layer: &str, colour: i32, x: i32| format!("0\nINSERT\n8\n{layer}\n62\n{colour}\n2\nB\n10\n{x}\n20\n0\n30\n0\n");
        let model = [insert("Green", 1, 0), insert("Green", 1, 10), insert("Green", 5, 20), insert("Blue", 1, 30)].concat();
        let r = read(format!("{table}{}", block_with(&body, &model)).as_bytes()).unwrap();
        let (red, green, blue) = (Some([255, 0, 0]), Some([0, 255, 0]), Some([0, 0, 255]));
        let shown: Vec<(&str, bool, Vec<Colour>)> = r
            .scene
            .root
            .instances
            .iter()
            .map(|i| {
                let d = &r.scene.defs[i.def];
                (d.name.as_str(), d.component, (0..2).map(|f| d.ctx.mesh.color_of(f).map(|p| p.rgb)).collect())
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("B", true, vec![red, green]),
                ("B", true, vec![red, green]),
                ("B#2", true, vec![blue, green]),
                ("B#3", true, vec![red, blue])
            ]
        );
        assert_eq!(r.scene.defs.len(), 3);
        assert!(r.scene.root.instances.iter().all(|i| i.paint.is_none()), "each copy's colours are in its definition");
        let split = "block B opens as 3 components, one for each set of colours its copies show: its copies take two different \
                     colours from what places them (BYBLOCK's and layer 0's)";
        assert_eq!(r.notes, [split, NO_UNITS]);
        // a block that takes no colour from what places it is one definition, however its copies are coloured; each copy is
        // painted its INSERT's own colour (DAE-96), which nothing in the block shows
        let own = tri("8\n0\n62\n3\n", 0);
        let r = read(format!("{table}{}", block_with(&own, &model)).as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), 1);
        assert!(r.scene.root.instances.iter().all(|i| i.def == 0));
        let paints: Vec<Colour> = r.scene.root.instances.iter().map(|i| i.paint.map(|p| p.rgb)).collect();
        assert_eq!(paints, [red, red, blue, red]);
        let flat = r.scene.flatten();
        assert!((0..flat.faces.len()).all(|f| flat.color_of(f).map(|p| p.rgb) == green), "every face its own green");
        // a block placed BYBLOCK inside another shows the colour of what places that one: one of each, the outer one's
        // copies painted, the inner one's copy showing their paint
        let nested = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n10\n0\n20\n0\n30\n0\n".to_string()
            + &tri("8\n0\n62\n0\n", 0)
            + "0\nENDBLK\n0\nBLOCK\n2\nN\n10\n0\n20\n0\n30\n0\n0\nINSERT\n8\n0\n62\n0\n2\nB\n10\n0\n20\n0\n30\n0\n\
               0\nENDBLK\n0\nENDSEC\n"
            + &entities(&[insert("Green", 1, 0).replace("\nB\n", "\nN\n"), insert("Green", 5, 10).replace("\nB\n", "\nN\n")].concat());
        let s = read(nested.as_bytes()).unwrap().scene;
        let face_of = |i: &Instance| {
            let n = &s.defs[i.def];
            let b = &n.ctx.instances[0];
            let paints = (i.paint.map(|p| p.rgb), b.paint.map(|p| p.rgb));
            (n.name.as_str(), s.defs[b.def].name.as_str(), paints, s.defs[b.def].ctx.mesh.color_of(0))
        };
        assert_eq!(
            s.root.instances.iter().map(face_of).collect::<Vec<_>>(),
            [("N", "B", (red, None), None), ("N", "B", (blue, None), None)]
        );
        let m = s.flatten();
        let shown: Vec<Colour> = (0..2).map(|f| m.color_of(f).map(|p| p.rgb)).collect();
        assert_eq!(shown, [red, blue]);
    }

    /// DAE-90: copies of a block in colours of their own are built again only while those copies hold no more than
    /// [`MAX_RECOLOURED`] vertices, faces, lines and copies placed in all; the copies past it show the first copy's colours,
    /// and the notes say so.
    #[test]
    fn copies_of_a_block_past_the_budget_show_the_first_copy_s_colours() {
        // a block of one polyline through 10 000 points (and 9 999 lines) drawn BYBLOCK and a line BYLAYER on layer 0 (no
        // colour), so each copy takes two different colours, placed in one colour more than the budget holds copies again
        let points = 10_000;
        let more = MAX_RECOLOURED / (2 * points + 2);
        let mut body = format!("0\nLINE\n8\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n0\nLWPOLYLINE\n8\n0\n62\n0\n90\n{points}\n");
        for k in 0..points {
            let _ = write!(body, "10\n{k}\n20\n{}\n", k % 2);
        }
        let model: String = (1..=more + 2).map(|c| format!("0\nINSERT\n8\n0\n420\n{c}\n2\nB\n10\n0\n20\n{c}\n30\n0\n")).collect();
        let r = read(block_with(&body, &model).as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), 1 + more, "the first, and as many again as the budget holds");
        let last = r.scene.root.instances.last().unwrap();
        assert_eq!(last.def, 0, "the last copy shows the first one's colours");
        let colour = |d: usize| r.scene.defs[d].ctx.mesh.edge_colors[0].1;
        assert_eq!((colour(0), colour(more)), ([0, 0, 1], [0, 0, more as u8 + 1]));
        let split = format!(
            "block B opens as {} components, one for each set of colours its copies show: its copies take two different colours \
             from what places them (BYBLOCK's and layer 0's)",
            1 + more
        );
        let past = "1 copy of a block opened as a component for each set of colours shows the first one's colours (too many \
                    copies in colours of their own)";
        assert_eq!(r.notes, [split.as_str(), past, NO_UNITS]);
    }

    /// DAE-90: a block placed in many colours, each copy built in its own (it takes two different colours), opens in a time
    /// that grows with the number of copies, not with its square: each INSERT finds the definition in its colours at once
    /// (40 000 copies took 7 s).
    #[test]
    fn many_copies_of_a_block_each_in_its_own_colour_open_quickly() {
        let copies = 60_000;
        let model: String = (1..=copies).map(|c| format!("0\nINSERT\n8\n0\n420\n{c}\n2\nB\n10\n0\n20\n{c}\n30\n0\n")).collect();
        let body = "0\nLINE\n8\n0\n62\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
                    0\nLINE\n8\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n";
        let started = std::time::Instant::now();
        let r = read(block_with(body, &model).as_bytes()).unwrap();
        let took = started.elapsed();
        assert_eq!(r.scene.defs.len(), copies, "one definition for each colour");
        let last = &r.scene.defs[r.scene.root.instances[copies - 1].def];
        assert_eq!((last.name.as_str(), last.ctx.mesh.edge_colors[0].1), ("B#60000", [0, 234, 96]));
        assert!(took < std::time::Duration::from_secs(8), "{took:?}");
    }

    /// DAE-90: a block built again for copies in other colours counts nothing twice: its text is made once and placed with
    /// each copy, so as much opens as when the copies shared one definition (within the limit of text, dimensions and
    /// guides), and what is skipped in it, or read once from lines on lines, is named once.
    #[test]
    fn a_block_built_again_in_other_colours_counts_its_text_and_what_it_skips_once() {
        // a line BYBLOCK and one BYLAYER on layer 0 (no colour: each copy takes two different colours), a line on the first
        // on another layer, a 3DSOLID and 500 texts, placed in 110 colours: the block's 500 and 110 copies of them are within
        // the limit, twice that is not
        let (texts, colours) = (500, 110);
        assert!(texts + colours * texts <= MAX_MARKS && 2 * colours * texts > MAX_MARKS);
        let mut body = "0\nLINE\n8\n0\n62\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
                        0\nLINE\n8\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n\
                        0\nLINE\n8\nOther\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n0\n3DSOLID\n"
            .to_string();
        for k in 0..texts {
            let _ = write!(body, "0\nTEXT\n10\n{k}\n20\n5\n30\n0\n40\n1\n1\nT{k}\n");
        }
        let model: String = (1..=colours).map(|c| format!("0\nINSERT\n8\n0\n420\n{c}\n2\nB\n10\n0\n20\n{c}\n30\n0\n")).collect();
        let r = read(block_with(&body, &model).as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), colours, "a definition for each colour");
        assert_eq!(r.scene.notes.labels.len(), colours * texts, "every copy's text");
        assert_eq!(r.skipped, ["1 3DSOLID"]);
        let split = "block B opens as 110 components, one for each set of colours its copies show: its copies take two different \
                     colours from what places them (BYBLOCK's and layer 0's)";
        let overlaps = "1 line lay on a line on another layer and was read once, on the first one's layer";
        assert_eq!(r.notes, [split, overlaps, NO_UNITS]);
    }

    /// DAE-90: a block's definition in other colours is named as SketchUp names a copy made unique, past the names of the
    /// file's own blocks, so no two components share a name.
    #[test]
    fn a_block_in_other_colours_is_named_past_the_file_s_own_blocks() {
        // a line BYBLOCK and one BYLAYER on layer 0 (no colour): each copy takes two different colours
        let line = "0\nLINE\n8\n0\n62\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
                    0\nLINE\n8\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n";
        let block = |name: &str| format!("0\nBLOCK\n2\n{name}\n10\n0\n20\n0\n30\n0\n{line}0\nENDBLK\n");
        let insert = |name: &str, colour: i32| format!("0\nINSERT\n8\n0\n62\n{colour}\n2\n{name}\n10\n0\n20\n0\n30\n0\n");
        let src = format!(
            "0\nSECTION\n2\nBLOCKS\n{}{}{}0\nENDSEC\n{}",
            block("B"),
            block("B#2"),
            block("B#3"),
            entities(&[insert("B", 1), insert("B", 5), insert("B#2", 3), insert("B", 3)].concat())
        );
        let r = read(src.as_bytes()).unwrap();
        let names: Vec<&str> = r.scene.root.instances.iter().map(|i| r.scene.defs[i.def].name.as_str()).collect();
        assert_eq!(names, ["B", "B#4", "B#2", "B#5"]);
        let mut all: Vec<&str> = r.scene.defs.iter().map(|d| d.name.as_str()).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), r.scene.defs.len(), "every name once: {all:?}");
    }

    /// DAE-96: a block whose copies each take one colour from what places them (BYBLOCK's, or layer 0's for BYLAYER on layer
    /// 0) opens as one component, each copy painted that colour (none for colour 7, or BYBLOCK outside a block): what takes
    /// it has no colour of its own in the component and shows the copy's paint, what has its own keeps it.
    #[test]
    fn a_block_placed_in_several_colours_opens_as_one_component_painted_per_copy() {
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nGreen\n70\n0\n62\n3\n\
                     0\nLAYER\n2\nBlue\n70\n0\n62\n5\n0\nENDTAB\n0\nENDSEC\n";
        let tri = |codes: &str, x: i32| {
            format!("0\n3DFACE\n{codes}10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n", x + 1)
        };
        // a face and a line BYBLOCK, and a yellow face
        let body = format!(
            "{}{}0\nLINE\n8\n0\n62\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n",
            tri("8\n0\n62\n0\n", 0),
            tri("8\n0\n62\n2\n", 2)
        );
        let insert = |codes: &str, x: i32| format!("0\nINSERT\n{codes}2\nB\n10\n{x}\n20\n0\n30\n0\n");
        let model = [
            insert("8\n0\n62\n1\n", 0),
            insert("8\n0\n62\n5\n420\n65280\n", 10),
            insert("8\nGreen\n", 20),
            insert("8\n0\n62\n7\n", 30),
            insert("8\n0\n62\n0\n", 40),
        ]
        .concat();
        let r = read(format!("{table}{}", block_with(&body, &model)).as_bytes()).unwrap();
        let (red, green, yellow) = (Some([255, 0, 0]), Some([0, 255, 0]), Some([255, 255, 0]));
        assert_eq!(r.scene.defs.len(), 1);
        assert_eq!((r.scene.defs[0].name.as_str(), r.scene.defs[0].component), ("B", true));
        let m = &r.scene.defs[0].ctx.mesh;
        assert_eq!((m.color_of(0).map(|p| p.rgb), m.color_of(1).map(|p| p.rgb)), (None, yellow));
        assert!(m.edge_colors.is_empty());
        let paints: Vec<Colour> = r.scene.root.instances.iter().map(|i| i.paint.map(|p| p.rgb)).collect();
        assert_eq!(paints, [red, green, green, None, None], "a number, a true colour, the layer's, 7, BYBLOCK outside a block");
        assert_eq!(r.notes, [NO_UNITS]);
        let flat = r.scene.flatten();
        let shown: Vec<Colour> = (0..flat.faces.len()).map(|f| flat.color_of(f).map(|p| p.rgb)).collect();
        assert_eq!(shown, [red, yellow, green, yellow, green, yellow, None, yellow, None, yellow]);
        // a block of a face BYLAYER on layer 0, placed on layers Green and Blue: one component, painted each layer's colour
        let model = [insert("8\nGreen\n", 0), insert("8\nBlue\n", 10)].concat();
        let r = read(format!("{table}{}", block_with(&tri("8\n0\n", 0), &model)).as_bytes()).unwrap();
        assert_eq!(r.scene.defs.len(), 1);
        let paints: Vec<Colour> = r.scene.root.instances.iter().map(|i| i.paint.map(|p| p.rgb)).collect();
        assert_eq!(paints, [green, Some([0, 0, 255])]);
    }

    /// DAE-96: a block that holds what has no colour (colour 7) beside what takes the colour of what places it cannot be one
    /// painted component (the paint would cover the colourless part too): a copy in a colour opens as a definition of its
    /// own, as DAE-90 opened it, and the notes say so; a copy that gives it no colour places the shared one.
    #[test]
    fn a_block_with_colourless_parts_opens_as_a_component_for_each_colour() {
        let tri = |codes: &str, x: i32| {
            format!("0\n3DFACE\n{codes}10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n", x + 1)
        };
        let body = format!("{}{}", tri("8\n0\n62\n0\n", 0), tri("8\n0\n62\n7\n", 2));
        let insert = |colour: i32, x: i32| format!("0\nINSERT\n8\n0\n62\n{colour}\n2\nB\n10\n{x}\n20\n0\n30\n0\n");
        let r = read(block_with(&body, &[insert(1, 0), insert(5, 10), insert(7, 20), insert(1, 30)].concat()).as_bytes()).unwrap();
        let shown: Vec<(&str, Colour, Vec<Colour>)> = r
            .scene
            .root
            .instances
            .iter()
            .map(|i| {
                let d = &r.scene.defs[i.def];
                (d.name.as_str(), i.paint.map(|p| p.rgb), (0..2).map(|f| d.ctx.mesh.color_of(f).map(|p| p.rgb)).collect())
            })
            .collect();
        let (red, blue) = (Some([255, 0, 0]), Some([0, 0, 255]));
        assert_eq!(
            shown,
            [
                ("B#2", None, vec![red, None]),
                ("B#3", None, vec![blue, None]),
                ("B", None, vec![None, None]),
                ("B#2", None, vec![red, None])
            ]
        );
        let split = "block B opens as 3 components, one for each set of colours its copies show: beside what takes the colour of \
                     what places it, it holds lines or faces of no colour, which a copy's paint would cover";
        assert_eq!(r.notes, [split, NO_UNITS]);
    }

    /// DAE-96: a copy of a block placed in another shows the paint of the other's copy when the colour it takes comes from
    /// there, so both open as one component each; one in a colour of its own is painted that colour inside the other; one
    /// that takes the other's colour and a colour of its own makes the other a component for each colour, as DAE-90 opened it.
    #[test]
    fn a_block_inside_a_block_shows_the_paint_of_the_copy_around_it() {
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nGreen\n70\n0\n62\n3\n0\nENDTAB\n0\nENDSEC\n";
        let face = "0\n3DFACE\n8\n0\n62\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n12\n0\n22\n1\n32\n0\n13\n0\n23\n1\n33\n0\n";
        let layer0 = "0\nLINE\n8\n0\n10\n0\n20\n5\n30\n0\n11\n1\n21\n5\n31\n0\n";
        let block = |name: &str, body: &str| format!("0\nBLOCK\n2\n{name}\n10\n0\n20\n0\n30\n0\n{body}0\nENDBLK\n");
        let insert = |name: &str, codes: &str, x: i32| format!("0\nINSERT\n{codes}2\n{name}\n10\n{x}\n20\n0\n30\n0\n");
        let file = |blocks: &[String], model: &[String]| {
            format!("{table}0\nSECTION\n2\nBLOCKS\n{}0\nENDSEC\n{}", blocks.concat(), entities(&model.concat()))
        };
        let (red, green, blue) = (Some([255, 0, 0]), Some([0, 255, 0]), Some([0, 0, 255]));
        let paints = |s: &Scene, i: &Instance| {
            let inner = &s.defs[i.def].ctx.instances[0];
            (s.defs[i.def].name.clone(), i.paint.map(|p| p.rgb), s.defs[inner.def].name.clone(), inner.paint.map(|p| p.rgb))
        };
        // N holds B placed BYBLOCK, and B blue: N's copies red and green, B's inside them unpainted, the other blue
        let blocks = [
            block("B", face),
            block("N", &insert("B", "8\n0\n62\n0\n", 0)),
            block("K", &format!("{}{face}", insert("B", "8\n0\n62\n5\n", 0))),
        ];
        let model = [insert("N", "8\n0\n62\n1\n", 0), insert("N", "8\nGreen\n", 10), insert("K", "8\n0\n62\n1\n", 20)];
        let s = read(file(&blocks, &model).as_bytes()).unwrap().scene;
        assert_eq!(s.defs.len(), 3, "B, N and K once each");
        let shown: Vec<_> = s.root.instances.iter().map(|i| paints(&s, i)).collect();
        let named = |a: &str, p: Colour, b: &str, q: Colour| (a.to_string(), p, b.to_string(), q);
        assert_eq!(shown, [named("N", red, "B", None), named("N", green, "B", None), named("K", red, "B", blue)]);
        let flat = s.flatten();
        let colours: Vec<Colour> = (0..flat.faces.len()).map(|f| flat.color_of(f).map(|p| p.rgb)).collect();
        assert_eq!(colours, [red, green, red, blue], "K's own face red, its copy of B blue");
        // M holds L (a face BYBLOCK, a line BYLAYER on layer 0) placed BYBLOCK on layer Green: L's copy takes M's colour and
        // green, which no paint of M's copy can show, so M and L open in each colour M is placed in
        let blocks = [block("L", &[face, layer0].concat()), block("M", &insert("L", "8\nGreen\n62\n0\n", 0))];
        let model = [insert("M", "8\n0\n62\n1\n", 0), insert("M", "8\n0\n62\n5\n", 10)];
        let r = read(file(&blocks, &model).as_bytes()).unwrap();
        let shown: Vec<_> = r.scene.root.instances.iter().map(|i| paints(&r.scene, i)).collect();
        assert_eq!(shown, [named("M", None, "L", None), named("M#2", None, "L#2", None)]);
        let colours: Vec<(Colour, Option<[u8; 3]>)> = ["L", "L#2"]
            .map(|n| {
                let m = &r.scene.defs.iter().find(|d| d.name == n).unwrap().ctx.mesh;
                (m.color_of(0).map(|p| p.rgb), m.edge_colors.first().map(|e| e.1))
            })
            .to_vec();
        assert_eq!(colours, [(red, green), (blue, green)]);
        assert_eq!(r.scene.defs.len(), 4, "the shared M and L, placed nowhere, are dropped");
        let split =
            |name: &str, why: &str| format!("block {name} opens as 2 components, one for each set of colours its copies show: {why}");
        assert_eq!(
            r.notes,
            [
                split("L", "its copies take two different colours from what places them (BYBLOCK's and layer 0's)"),
                split("M", "a copy of a block in it takes two different colours, one of them from what places it"),
                NO_UNITS.to_string()
            ]
        );
    }

    /// DAE-90: a polyface mesh's face record with a colour of its own (a number, or a true colour) gives its face that colour;
    /// a record with none, or BYLAYER, leaves its face the mesh's.
    #[test]
    fn a_polyface_face_record_s_own_colour_is_its_face_s() {
        let src = entities(
            "0\nPOLYLINE\n8\n0\n62\n3\n70\n64\n\
             0\nVERTEX\n10\n0\n20\n0\n30\n0\n70\n192\n0\nVERTEX\n10\n1\n20\n0\n30\n0\n70\n192\n\
             0\nVERTEX\n10\n1\n20\n1\n30\n0\n70\n192\n0\nVERTEX\n10\n0\n20\n1\n30\n0\n70\n192\n\
             0\nVERTEX\n10\n0\n20\n0\n30\n1\n70\n192\n\
             0\nVERTEX\n62\n1\n70\n128\n71\n1\n72\n2\n73\n3\n\
             0\nVERTEX\n70\n128\n71\n1\n72\n3\n73\n4\n\
             0\nVERTEX\n62\n5\n420\n16776960\n70\n128\n71\n1\n72\n2\n73\n5\n\
             0\nVERTEX\n62\n256\n70\n128\n71\n1\n72\n4\n73\n5\n\
             0\nSEQEND\n",
        );
        let m = read(src.as_bytes()).unwrap().scene.root.mesh;
        let rgb: Vec<Option<[u8; 3]>> = (0..m.faces.len()).map(|f| m.color_of(f).map(|p| p.rgb)).collect();
        assert_eq!(rgb, [Some([255, 0, 0]), Some([0, 255, 0]), Some([255, 255, 0]), Some([0, 255, 0])]);
    }

    /// DAE-85: a group is written as an anonymous block (`*U`, flag 1) and comes back a group; a component stays a named block
    /// and comes back a component; the colours of their faces go with them.
    #[test]
    fn a_group_and_a_component_come_back_as_a_group_and_a_component() {
        let mut tri = Mesh::new();
        let t = poly(&mut tri, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        tri.add_face(t);
        tri.set_color(0, Some([10, 20, 30].into()));
        let mut scene = Scene::default();
        scene.defs.push(def("Chair", true, tri.clone(), Vec::new()));
        scene.defs.push(def("Group#1", false, tri, Vec::new()));
        let at = |x: f64| Xform::translation([x, 0.0, 0.0]);
        scene.root.instances = vec![
            Instance { def: 0, xf: at(0.0), hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 1, xf: at(5.0), hidden: false, layer: 0, paint: None, id: 0 },
        ];
        let w = write_scene(&scene, Units::Metres);
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        assert!(w.text.contains("0\nBLOCK\n8\n0\n2\nChair\n70\n0\n"), "{}", w.text);
        assert!(w.text.contains("0\nBLOCK\n8\n0\n2\n*U1\n70\n1\n"), "{}", w.text);
        let back = read(w.text.as_bytes()).unwrap().scene;
        let placed: Vec<(bool, Xform)> = back.root.instances.iter().map(|i| (back.defs[i.def].component, i.xf)).collect();
        assert_eq!(placed.len(), 2);
        assert!(placed[0].0 && xf_near(&placed[0].1, &at(0.0)), "the component");
        assert!(!placed[1].0 && xf_near(&placed[1].1, &at(5.0)), "the group");
        assert!(back.defs.iter().all(|d| d.ctx.mesh.color_of(0) == Some([10, 20, 30].into())));
    }

    /// DAE-96: a group's or component's paint is written as its INSERT's colour, and what has no colour in a block as
    /// BYBLOCK (an INSERT of no paint in a block too, so it shows the paint around it): read back, the block is one component
    /// again, each copy painted as before, and everything shows the colours it showed. A copy written out as its geometry (a
    /// shear) carries its paint on what has no colour.
    #[test]
    fn a_copy_s_paint_is_written_as_its_insert_s_colour_and_read_back() {
        let mut m = Mesh::new();
        let t = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        m.add_face(t);
        let t = poly(&mut m, &[[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [2.0, 1.0, 0.0]]);
        m.add_face(t);
        m.set_color(1, Some([255, 255, 0].into()));
        let l = poly(&mut m, &[[0.0, 5.0, 0.0], [1.0, 5.0, 0.0]]);
        m.lines.push([l[0], l[1]]);
        let (red, blue, green) = ([255, 0, 0], [10, 20, 30], [0, 255, 0]);
        let at = |x: f64| Xform::translation([x, 0.0, 0.0]);
        let copy = |def: usize, xf: Xform, paint: Option<[u8; 3]>| Instance {
            def,
            xf,
            hidden: false,
            layer: 0,
            paint: paint.map(Paint::from),
            id: 0,
        };
        let mut scene = Scene::default();
        scene.defs.push(def("Chair", true, m, Vec::new()));
        scene.defs.push(def("Group#1", false, Mesh::new(), vec![copy(0, at(0.0), None)]));
        let sheared = Xform([[1.0, 0.5, 0.0, 40.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]);
        scene.root.instances = vec![
            copy(0, at(0.0), Some(red)),
            copy(0, at(10.0), Some(blue)),
            copy(0, at(20.0), None),
            copy(1, at(30.0), Some(green)),
            copy(0, sheared, Some(red)),
        ];
        let w = write_scene(&scene, Units::Metres);
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n0\n10\n0\n"), "no colour in a block: BYBLOCK: {}", w.text);
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n2\n420\n16776960\n10\n2\n"), "{}", w.text);
        assert!(w.text.contains("0\nLINE\n8\n0\n62\n0\n10\n0\n20\n5\n"), "{}", w.text);
        assert!(w.text.contains("0\nINSERT\n8\n0\n62\n1\n420\n16711680\n2\nChair\n10\n0\n"), "{}", w.text);
        assert!(w.text.contains("0\nINSERT\n8\n0\n62\n7\n2\nChair\n10\n20\n"), "no paint outside a block: 7: {}", w.text);
        assert!(w.text.contains("0\nINSERT\n8\n0\n62\n0\n2\nChair\n10\n0\n"), "no paint in a block: BYBLOCK: {}", w.text);
        assert!(w.text.contains("0\nINSERT\n8\n0\n62\n3\n420\n65280\n2\n*U1\n"), "{}", w.text);
        assert!(w.text.contains("0\n3DFACE\n8\n0\n62\n1\n420\n16711680\n10\n40\n"), "the sheared copy's face in its paint: {}", w.text);
        let r = read(w.text.as_bytes()).unwrap();
        assert_eq!(r.notes, Vec::<String>::new());
        let back = r.scene;
        assert_eq!(back.defs.len(), 2, "the component and the group, once each");
        let paints: Vec<(usize, Option<[u8; 3]>)> = back.root.instances.iter().map(|i| (i.def, i.paint.map(|p| p.rgb))).collect();
        let chair = paints[0].0;
        assert_eq!(paints, [(chair, Some(red)), (chair, Some(blue)), (chair, None), (1 - chair, Some(green))]);
        assert_eq!(back.defs[1 - chair].ctx.instances[0].paint, None);
        let colours = |s: &Scene| {
            let m = s.flatten();
            let mut faces: Vec<Option<[u8; 3]>> = (0..m.faces.len()).map(|f| m.color_of(f).map(|p| p.rgb)).collect();
            faces.sort_unstable();
            let mut lines: Vec<[u8; 3]> = m.edge_colors.iter().map(|e| e.1).collect();
            lines.sort_unstable();
            (faces, lines)
        };
        assert_eq!(colours(&back), colours(&scene));
    }

    /// DAE-96: a copy's paint that nothing shows (a component whose faces all have a colour of their own) is kept through DXF
    /// all the same: written as its INSERT's colour, read back as its paint, inside a group too. From another program, an
    /// INSERT's own colour on a block that takes none is the copy's paint; BYLAYER's is not, nor any colour on a block that
    /// holds what has no colour (the paint would show there).
    #[test]
    fn a_copy_s_paint_that_nothing_shows_is_kept_through_dxf() {
        let mut m = Mesh::new();
        let t = poly(&mut m, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        m.add_face(t);
        m.set_color(0, Some([1, 2, 3].into()));
        let (red, green, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
        let at = |x: f64| Xform::translation([x, 0.0, 0.0]);
        let copy = |def: usize, x: f64, paint: Option<[u8; 3]>| Instance {
            def,
            xf: at(x),
            hidden: false,
            layer: 0,
            paint: paint.map(Paint::from),
            id: 0,
        };
        let mut scene = Scene::default();
        scene.defs.push(def("Box", true, m, Vec::new()));
        scene.defs.push(def("Group#1", false, Mesh::new(), vec![copy(0, 0.0, Some(green)), copy(0, 2.0, None)]));
        scene.root.instances = vec![copy(0, 0.0, Some(red)), copy(0, 10.0, None), copy(1, 20.0, None)];
        let back = read(write_scene(&scene, Units::Metres).text.as_bytes()).unwrap().scene;
        let paints = |s: &Scene| {
            let shown = |i: &Instance| (s.defs[i.def].component, i.paint.map(|p| p.rgb));
            let group = s.defs.iter().find(|d| !d.component).unwrap();
            (s.root.instances.iter().map(shown).collect::<Vec<_>>(), group.ctx.instances.iter().map(shown).collect::<Vec<_>>())
        };
        assert_eq!(back.defs.len(), 2, "the component and the group, once each");
        assert_eq!(paints(&back), paints(&scene));
        // from another program: blue by number, green by its layer (BYLAYER), green as a true colour
        let table = "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nGreen\n70\n0\n62\n3\n0\nENDTAB\n0\nENDSEC\n";
        let tri = |codes: &str, x: i32| {
            format!("0\n3DFACE\n{codes}10\n{x}\n20\n0\n30\n0\n11\n{}\n21\n0\n31\n0\n12\n{x}\n22\n1\n32\n0\n13\n{x}\n23\n1\n33\n0\n", x + 1)
        };
        let insert = |codes: &str, x: i32| format!("0\nINSERT\n{codes}2\nB\n10\n{x}\n20\n0\n30\n0\n");
        let model = [insert("8\n0\n62\n5\n", 0), insert("8\nGreen\n", 10), insert("8\n0\n420\n65280\n", 20)].concat();
        let paints = |body: &str| {
            let r = read(format!("{table}{}", block_with(body, &model)).as_bytes()).unwrap();
            r.scene.root.instances.iter().map(|i| i.paint.map(|p| p.rgb)).collect::<Vec<_>>()
        };
        assert_eq!(paints(&tri("8\n0\n62\n1\n", 0)), [Some(blue), None, Some(green)], "a red face");
        assert_eq!(paints(&[tri("8\n0\n62\n1\n", 0), tri("8\n0\n62\n7\n", 2)].concat()), [None; 3], "and one of colour 7");
    }

    /// DAE-85: a spline given only by fit points is the cubic CAD programs draw through them, whatever degree it names:
    /// chord-length parameters with the knots at them, along the end tangents (codes 12 and 13) times the length of the
    /// chords when given, else with no bend at its ends; closed, the periodic cubic through them. The numbers are worked out
    /// by hand, as a cubic spline through the points with those slopes at its ends.
    #[test]
    fn a_spline_through_fit_points_is_the_cubic_cad_programs_draw() {
        let spline = |head: &str, pts: &[[f64; 2]], tail: &str| {
            let mut s = format!("0\nSPLINE\n{head}71\n2\n74\n{}\n", pts.len());
            for p in pts {
                let _ = write!(s, "11\n{}\n21\n{}\n31\n0\n", p[0], p[1]);
            }
            read(entities(&(s + tail)).as_bytes()).unwrap().scene.root.mesh
        };
        let has = |m: &Mesh, p: [f64; 3]| m.positions.iter().any(|&q| norm(sub(q, p)) < 1e-9);
        // four points, chords 5, 5 and 10: parameters 0, 1/4, 1/2, 1; at 3/4 the natural spline is at (156/23, 49/23), though
        // the entity names degree 2
        let four = [[0.0, 0.0], [3.0, 4.0], [6.0, 0.0], [6.0, 10.0]];
        let m = spline("", &four, "");
        assert!(has(&m, [156.0 / 23.0, 49.0 / 23.0, 0.0]), "{:?}", m.positions);
        assert!(four.iter().all(|p| has(&m, [p[0], p[1], 0.0])), "through every point");
        assert_eq!(m.lines.len(), 3 * 8, "eight segments from each point to the next");
        // three points make a cubic too: at 1/4 it is at (3/2, 11/4)
        let m = spline("", &[[0.0, 0.0], [3.0, 4.0], [6.0, 0.0]], "");
        assert!(has(&m, [1.5, 2.75, 0.0]), "{:?}", m.positions);
        // the four going up at the start and right at the end: at 1/8 (169/176, 483/176), at 3/4 (217/44, 207/44)
        let m = spline("", &four, "12\n0\n22\n1\n32\n0\n13\n1\n23\n0\n33\n0\n");
        assert!(has(&m, [169.0 / 176.0, 483.0 / 176.0, 0.0]) && has(&m, [217.0 / 44.0, 207.0 / 44.0, 0.0]), "{:?}", m.positions);
        // two points without tangents: the line between them
        let m = spline("", &[[0.0, 0.0], [3.0, 4.0]], "");
        assert_eq!((m.lines.len(), m.positions.len()), (1, 2));
        // a closed square: halfway from (0, 0) to (1, 0) it bulges out to (1/2, -3/16)
        let m = spline("70\n1\n", &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], "");
        assert!(has(&m, [0.5, -0.1875, 0.0]), "{:?}", m.positions);
        assert_eq!((m.lines.len(), m.positions.len()), (4 * 8, 4 * 8), "a loop");
    }

    /// DAE-85: a drawing with no units ($INSUNITS 0, or none) follows $MEASUREMENT: 0 is inches, 1 millimetres; with neither
    /// it is read in metres, and the notes say so.
    #[test]
    fn a_drawing_with_no_units_follows_measurement() {
        let head = |vars: &str| format!("0\nSECTION\n2\nHEADER\n{vars}0\nENDSEC\n");
        let line = "0\nLINE\n10\n0\n20\n0\n30\n0\n11\n10\n21\n0\n31\n0\n";
        let end = |r: &Read| r.scene.root.mesh.positions[1][0];
        for (vars, metres, units) in [
            ("9\n$INSUNITS\n70\n0\n9\n$MEASUREMENT\n70\n0\n", 0.0254, Units::Inches),
            ("9\n$MEASUREMENT\n70\n1\n9\n$INSUNITS\n70\n0\n", 0.001, Units::Millimetres),
            ("9\n$MEASUREMENT\n70\n1\n", 0.001, Units::Millimetres),
            ("9\n$INSUNITS\n70\n1\n9\n$MEASUREMENT\n70\n1\n", 0.0254, Units::Inches),
        ] {
            let r = read((head(vars) + &entities(line)).as_bytes()).unwrap();
            assert!((end(&r) - 10.0 * metres).abs() < 1e-12, "{vars}");
            assert_eq!(r.units, Some(units), "{vars}");
            assert!(r.notes.is_empty(), "{vars}: {:?}", r.notes);
        }
        for src in [head("9\n$INSUNITS\n70\n0\n") + &entities(line), entities(line)] {
            let r = read(src.as_bytes()).unwrap();
            assert_eq!((end(&r), r.units), (10.0, None));
            assert_eq!(r.notes, [NO_UNITS]);
        }
    }

    /// The note on a drawing that names no units.
    const NO_UNITS: &str = "the drawing names no units ($INSUNITS or $MEASUREMENT), so its lengths are read as metres";
}
