//! STEP (ISO 10303-21) in AP214, "automotive design", the schema every CAD program and fabrication service reads; to be the
//! format new models are saved in (decided 2026-11-08), so a model never needs Daedalus to be opened. Written from the
//! standard (Part 21 for the file, Part 42 for geometry and topology, AP214 for products, assemblies and colours) with no
//! geometry kernel: every Daedalus face is flat, so it is a PLANE bounded by straight edges (what it reads is wider, below).
//!
//! How a model is written:
//! - each face an ADVANCED_FACE on a PLANE, its outline a FACE_OUTER_BOUND and each hole a FACE_BOUND, every bound an
//!   EDGE_LOOP of ORIENTED_EDGEs over EDGE_CURVEs (LINEs) between VERTEX_POINTs; an edge two faces share is written once;
//! - faces joined edge to edge into a closed surface round a volume, facing out, are a MANIFOLD_SOLID_BREP (CLOSED_SHELL); the
//!   rest (SketchUp-style models are often not closed) a SHELL_BASED_SURFACE_MODEL of OPEN_SHELLs;
//! - the model is a PRODUCT, and so is every group and component, each placed in the one holding it by a
//!   NEXT_ASSEMBLY_USAGE_OCCURRENCE with its copy's placement: a component used five times is written once. STEP places a
//!   part by turning and moving it only, so a scaled or mirrored copy becomes a part of its own, already scaled; a Dynamic
//!   Component is written as it is drawn (Hidden, Copies, Material);
//! - paint is face colour (STYLED_ITEM, SURFACE_STYLE_USAGE, COLOUR_RGB; a texture leaves its colour); a painted group or
//!   component (its paint shows on its faces and loose lines with none, and on those of the groups and components in it
//!   with no paint of their own) becomes a part of its own for each paint, the paint on what has no colour;
//! - lengths are in the units asked for (millimetres when unsure), with the model's tolerance as the uncertainty;
//! - a face a few micrometres off flat (as converted SketchUp faces are) is still one PLANE; one further off is written as
//!   its triangles (see `flatness`), the edges between them soft;
//! - loose lines are wireframe, as other programs show them: POLYLINEs (chained where they meet end to end) in a
//!   GEOMETRIC_CURVE_SET of each part's GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION;
//! - soft edges (drawn smooth, so curved surfaces show no facets) are the EDGE_CURVEs of a PRESENTATION_LAYER_ASSIGNMENT
//!   named "Soft edges", made invisible (INVISIBILITY): edges only, never faces;
//! - the model's layers are STEP's own: a PRESENTATION_LAYER_ASSIGNMENT for each, listing the representation items on it
//!   (its faces, edges and loose lines' POLYLINEs, a loose line chained only along its own layer; and its copies, each by the
//!   AXIS2_PLACEMENT_3D it is placed at in the shape holding it, so copies of one part, written once, can be on different
//!   layers), the layer's colour in its description ("Daedalus layer 196 92 64"); a layer that is off is made invisible
//!   (INVISIBILITY), what is on it written all the same, inside a Dynamic Component too (there, what is on Layer0 in a group
//!   takes the group's layer, as the group is not written as one). Layer0 is written only when it is off or has a colour of
//!   its own, and a layer with nothing on it not at all (a layer lists at least one item; the save names it).
//!
//! What STEP has no place for (notes, textures, Dynamic Component formulas, sheet-metal steps, scenes) is listed in
//! [`Written::left_out`], for the caller to tell the person.
//!
//! Reading takes what this writer writes and STEP from other programs: ADVANCED_FACE or FACE_SURFACE on a PLANE bounded by
//! lines, polylines, circles, ellipses or B-splines (curved edges in segments, as Daedalus draws circles), faceted B-reps,
//! assemblies with their placements (MAPPED_ITEM copies too), colours, units, wireframe curves as loose lines (curved ones,
//! B-splines of any degree too, in segments), and layers: each a layer of the model (one named Layer0 is Layer0), off when
//! made invisible, with what it lists on it (a face, an edge, a curve; a solid, shell or representation with its faces and
//! their edges; a copy by its usage or the axes it is placed at). Edges in the "Soft edges" layer, and in another program's
//! layer of edges alone made invisible, are soft edges instead. Faces on curved surfaces (cylinders, cones, spheres and
//! tori; surfaces of revolution and of linear extrusion; B-spline surfaces, rational ones too; surfaces offset from any of
//! these; and any of these trimmed by a RECTANGULAR_TRIMMED_SURFACE or CURVE_BOUNDED_SURFACE, read on the surface trimmed
//! within the face's own loops) are read as triangles with corners on the true surface (see `curved`), the edges between
//! them soft so they shade smooth, the circles on their edges still circles of 24 segments. A face on a B-spline surface
//! that cannot be made on it is made from its outline only, and says so in [`Read::notes`]. Other surfaces, and other
//! curved faces that cannot be made, are not read: [`read`] names them in [`Read::skipped`] and reads the rest, and
//! [`read_scene`] refuses such a file, naming them, rather than open it with faces missing.

mod curved;
mod nurbs;

use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{layer_color, Context, Definition, Instance, Layer, Scene, Xform, LAYER0};
use daedalus_core::units::Units;
use daedalus_core::{Mesh, Paint};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

/// The schema written: AP214's first edition, which every STEP reader takes.
const SCHEMA: &str = "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }";
/// Segments in a whole circle or ellipse read from a file: as many as Daedalus draws a circle with.
const CIRCLE_SEGMENTS: f64 = 24.0;

/// STEP for [`crate::import_mesh`] and [`crate::export_mesh`]; a whole model goes through [`write`] and [`read`].
pub struct Step;

impl MeshImporter for Step {
    fn extensions(&self) -> &'static [&'static str] {
        &["step", "stp"]
    }

    /// The file's geometry as one mesh, every part put in place.
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        Ok(read_scene(bytes)?.flatten())
    }
}

impl MeshExporter for Step {
    fn extensions(&self) -> &'static [&'static str] {
        &["step", "stp"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        write_scene(&Scene::from_mesh(mesh.clone()))
    }
}

type V3 = [f64; 3];
const X: V3 = [1.0, 0.0, 0.0];
const Z: V3 = [0.0, 0.0, 1.0];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn plus(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn times(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: V3) -> Option<V3> {
    let l = length(a);
    (l > 0.0 && l.is_finite()).then(|| times(a, 1.0 / l))
}

fn column(xf: &Xform, c: usize) -> V3 {
    [xf.0[0][c], xf.0[1][c], xf.0[2][c]]
}

/// The part of `d` at right angles to the unit vector `n`, unit length (any such direction when `d` has none).
fn across(d: V3, n: V3) -> V3 {
    unit(sub(d, times(n, dot(d, n)))).unwrap_or_else(|| {
        let other = if n[0].abs() < 0.9 { X } else { [0.0, 1.0, 0.0] };
        unit(cross(n, other)).unwrap_or(X)
    })
}

/// Twice a loop's area, as a vector along its normal (counter-clockwise about it), from a fan round its first corner.
fn area_normal(pos: &[V3], ring: &[u32]) -> V3 {
    let Some(&first) = ring.first() else { return [0.0; 3] };
    let o = pos[first as usize];
    let mut n = [0.0; 3];
    for i in 1..ring.len().saturating_sub(1) {
        n = plus(n, cross(sub(pos[ring[i] as usize], o), sub(pos[ring[i + 1] as usize], o)));
    }
    n
}

/// The diagonal of a loop's bounding box.
fn extent(pos: &[V3], ring: &[u32]) -> f64 {
    let Some(&first) = ring.first() else { return 0.0 };
    let (mut lo, mut hi) = (pos[first as usize], pos[first as usize]);
    for &v in ring {
        let p = pos[v as usize];
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    length(sub(hi, lo))
}

/// A length unit: a number in it is `number * mul / div` metres (a millimetre is 1 / 1000, exactly); and the plane angle
/// unit that goes with it, in radians (1: radians, as when a file names none; about 0.01745 for degrees).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scale {
    mul: f64,
    div: f64,
    angle: f64,
}

impl Scale {
    const MM: Scale = Scale { mul: 1.0, div: 1000.0, angle: 1.0 };

    fn of(units: Units) -> Scale {
        match units {
            Units::Millimetres => Scale::MM,
            Units::Centimetres => Scale { mul: 1.0, div: 100.0, angle: 1.0 },
            Units::Metres => Scale { mul: 1.0, div: 1.0, angle: 1.0 },
            Units::Inches | Units::FeetInches => Scale { mul: 25.4, div: 1000.0, angle: 1.0 },
        }
    }

    fn metres(self, number: f64) -> f64 {
        number * self.mul / self.div
    }

    fn number(self, metres: f64) -> f64 {
        metres * self.div / self.mul
    }

    /// The Daedalus units this is, if it is one of them (feet: feet and inches).
    fn units(self) -> Option<Units> {
        let m = self.mul / self.div;
        [
            (0.001, Units::Millimetres),
            (0.01, Units::Centimetres),
            (1.0, Units::Metres),
            (0.0254, Units::Inches),
            (0.3048, Units::FeetInches),
        ]
        .into_iter()
        .find(|(k, _)| (m / k - 1.0).abs() < 1e-9)
        .map(|(_, u)| u)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Writing

/// How [`write`] writes.
#[derive(Debug, Clone)]
pub struct WriteOptions {
    /// The unit the file's lengths are in: the units the model is shown in (millimetres when unsure). Feet and inches are
    /// written in inches.
    pub units: Units,
    /// The file's name, for its header (FILE_NAME); the top product, the whole model, is named after it. May be empty.
    pub name: String,
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions { units: Units::Millimetres, name: String::new() }
    }
}

/// A STEP file as written, and what went into it.
#[derive(Debug, Clone, Default)]
pub struct Written {
    pub text: String,
    /// PRODUCTs: the model, one per group or component, and one per scaled or mirrored copy or Dynamic Component copy.
    pub products: usize,
    /// Closed solids (MANIFOLD_SOLID_BREP), the other shells (in SHELL_BASED_SURFACE_MODELs), and faces, each part once.
    pub solids: usize,
    pub shells: usize,
    pub faces: usize,
    /// What the file could not hold, one line each ("3 guides", "12 loose lines"); empty when nothing was lost.
    pub left_out: Vec<String>,
}

/// Writes a whole model to STEP in millimetres (see [`write`]).
pub fn write_scene(scene: &Scene) -> Result<Vec<u8>, IoError> {
    Ok(write(scene, &WriteOptions::default())?.text.into_bytes())
}

/// What a part is in Daedalus, kept in its PRODUCT's description so it comes back the same (other programs show the words).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Model,
    Group,
    Component { glue: bool, cut: bool },
}

impl Kind {
    fn of(d: &Definition) -> Kind {
        if d.component {
            Kind::Component { glue: d.glue, cut: d.cut }
        } else {
            Kind::Group
        }
    }

    fn description(self) -> String {
        match self {
            Kind::Model => "Daedalus model".into(),
            Kind::Group => "Daedalus group".into(),
            Kind::Component { glue, cut } => {
                format!("Daedalus component{}{}", if glue { " glue" } else { "" }, if cut { " cut" } else { "" })
            }
        }
    }

    fn word(self) -> &'static str {
        match self {
            Kind::Model => "Model",
            Kind::Group => "Group",
            Kind::Component { .. } => "Component",
        }
    }
}

/// One PRODUCT to write: a definition (as it is, or scaled for a copy STEP cannot place), or the model itself.
struct Part<'s> {
    name: String,
    kind: Kind,
    /// Its own faces, in its own coordinates (metres).
    mesh: Cow<'s, Mesh>,
    /// What is placed in it: another part, where (a turn and a move only), and the layer the copy is on.
    children: Vec<(usize, Xform, u16)>,
}

/// What a part is made from: a definition, the scale built into it (its linear map's bits), and the paint on what has no
/// colour in it.
type Made = (usize, Option<[u64; 9]>, Option<Paint>);

/// The parts a scene is written as. Part 0 is the model.
struct Plan<'s> {
    scene: &'s Scene,
    /// The scene with every layer on, for the Dynamic Components, made the first time one is met while a layer is off.
    every_layer_on: Option<Scene>,
    parts: Vec<Part<'s>>,
    /// The part made for a definition, as it is (None) or with a scale built in (that linear map's bits), and with the paint
    /// of the copy it is placed by (or of one around it) on what has no colour.
    made: HashMap<Made, usize>,
    building: Vec<Made>,
    reached: Vec<bool>,
    /// Copies placed with a scale or mirror, painted copies, Dynamic Component copies, and copies of what is missing or holds
    /// itself.
    reshaped: usize,
    painted: usize,
    dynamic: usize,
    broken: usize,
}

impl<'s> Plan<'s> {
    fn new(scene: &'s Scene, name: String) -> Plan<'s> {
        let mut plan = Plan {
            scene,
            every_layer_on: None,
            parts: Vec::new(),
            made: HashMap::new(),
            building: Vec::new(),
            reached: vec![false; scene.defs.len()],
            reshaped: 0,
            painted: 0,
            dynamic: 0,
            broken: 0,
        };
        plan.parts.push(Part { name, kind: Kind::Model, mesh: Cow::Borrowed(&scene.root.mesh), children: Vec::new() });
        let children = plan.children(&scene.root, None, None, 0);
        plan.parts[0].children = children;
        plan
    }

    /// The parts placed in a context, where (in the coordinates of the part holding them, which has `scale` built in), and the
    /// layers the copies are on; `paint` is that of the copy the context is placed by, or of one around it, which a copy in it
    /// with none of its own shows.
    fn children(&mut self, ctx: &'s Context, scale: Option<&Xform>, paint: Option<Paint>, depth: usize) -> Vec<(usize, Xform, u16)> {
        let scene = self.scene;
        let mut out = Vec::new();
        for inst in &ctx.instances {
            let Some(d) = scene.defs.get(inst.def) else {
                self.broken += 1;
                continue;
            };
            self.reached[inst.def] = true;
            if !d.attributes.is_empty() {
                // a Dynamic Component: as it is drawn now (its copies, hidden or not, its material), a part of its own, the
                // copy on its layer; with every layer on, so that what is on one that is off is written too, as elsewhere
                let on = match scene.layers.iter().all(|l| l.visible) {
                    true => scene,
                    false => self.every_layer_on.get_or_insert_with(|| crate::every_layer_on(scene)),
                };
                let mut mesh = dynamic(on, inst, &scale.copied().unwrap_or(Xform::IDENTITY));
                if let Some(p) = paint {
                    mesh.paint_unpainted(p);
                }
                self.dynamic += 1;
                self.parts.push(Part { name: d.name.clone(), kind: Kind::of(d), mesh: Cow::Owned(mesh), children: Vec::new() });
                out.push((self.parts.len() - 1, Xform::IDENTITY, inst.layer));
                continue;
            }
            let xf = match scale {
                Some(s) => s.after(&inst.xf),
                None => inst.xf,
            };
            let (place, rest) = split(&xf);
            if rest.is_some() {
                self.reshaped += 1;
            }
            if inst.paint.is_some() {
                self.painted += 1;
            }
            match self.part(inst.def, rest, inst.paint.or(paint), depth + 1) {
                Some(p) => out.push((p, place, inst.layer)),
                None => self.broken += 1,
            }
        }
        out
    }

    /// The part for definition `def` with `scale` built into its geometry (None: as it is) and `paint` on what has no colour
    /// in it, made the first time it is asked for.
    fn part(&mut self, def: usize, scale: Option<Xform>, paint: Option<Paint>, depth: usize) -> Option<usize> {
        let key = (def, scale.map(|s| linear_bits(&s)), paint);
        if let Some(&p) = self.made.get(&key) {
            return Some(p);
        }
        // a definition that holds itself (only in a damaged model) is not followed round
        if depth > 64 || self.building.contains(&key) {
            return None;
        }
        let scene = self.scene;
        let d = &scene.defs[def];
        self.building.push(key);
        let children = self.children(&d.ctx, scale.as_ref(), paint, depth);
        self.building.pop();
        let mut mesh = match &scale {
            None => Cow::Borrowed(&d.ctx.mesh),
            Some(s) => Cow::Owned(d.ctx.mesh.transformed(s)),
        };
        if let Some(p) = paint {
            mesh.to_mut().paint_unpainted(p);
        }
        self.parts.push(Part { name: d.name.clone(), kind: Kind::of(d), mesh, children });
        self.made.insert(key, self.parts.len() - 1);
        Some(self.parts.len() - 1)
    }

    /// The order the parts are written in: the model, the definitions as they are in the scene's order (so a file read back
    /// numbers them the same), then the scaled and painted ones and Dynamic Component copies.
    fn order(&self) -> Vec<usize> {
        let mut plain: Vec<(usize, usize)> =
            self.made.iter().filter(|((_, s, paint), _)| s.is_none() && paint.is_none()).map(|(&(d, ..), &p)| (d, p)).collect();
        plain.sort_unstable();
        let mut order = vec![0];
        order.extend(plain.iter().map(|&(_, p)| p));
        let mut taken = vec![false; self.parts.len()];
        for &p in &order {
            taken[p] = true;
        }
        order.extend((0..self.parts.len()).filter(|&p| !taken[p]));
        order
    }
}

/// Dynamic Component copy `inst`, placed by `parent`, as one mesh: what Hide hides left out, and what is on Layer0 in a group
/// or component inside it put on that one's layer (as DXF writes out what it cannot place), since that group is not written
/// as one. Inside the copy itself, what is on Layer0 stays there: the copy goes on its own layer whole.
fn dynamic(scene: &Scene, inst: &Instance, parent: &Xform) -> Mesh {
    let mut mesh = Mesh::new();
    for p in scene.instance_pieces(&Instance { layer: 0, ..*inst }, parent) {
        let mut m = p.placed();
        if p.layer != 0 {
            crate::dxf::relayer(&mut m, p.layer);
        }
        mesh.append(&m);
    }
    mesh
}

fn linear_bits(xf: &Xform) -> [u64; 9] {
    let m = &xf.0;
    [m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]].map(f64::to_bits)
}

/// A copy's placement as STEP can place it, a turn and a move, and what is left to build into the part: its scale and
/// mirror (along the part's own axes), or the whole linear map if it slants (None: the placement is all of it).
fn split(xf: &Xform) -> (Xform, Option<Xform>) {
    let c = [column(xf, 0), column(xf, 1), column(xf, 2)];
    let t = xf.origin();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let rigid = (0..3).all(|i| (0..3).all(|j| near(dot(c[i], c[j]), if i == j { 1.0 } else { 0.0 }))) && xf.det() > 0.0;
    if rigid {
        return (*xf, None);
    }
    let l = c.map(length);
    let square = l.iter().all(|&x| x > 1e-12) && (0..3).all(|i| (i + 1..3).all(|j| dot(c[i], c[j]).abs() < 1e-9 * l[i] * l[j]));
    if square {
        // turned, then scaled along its own axes, and mirrored across its third one when the determinant is negative
        let flip = if xf.det() < 0.0 { -1.0 } else { 1.0 };
        let k = [l[0], l[1], flip * l[2]];
        let mut place = [[0.0; 4]; 3];
        let mut rest = [[0.0; 4]; 3];
        for r in 0..3 {
            for j in 0..3 {
                place[r][j] = c[j][r] / k[j];
            }
            place[r][3] = t[r];
            rest[r][r] = k[r];
        }
        return (Xform(place), Some(Xform(rest)));
    }
    let mut rest = *xf;
    for row in &mut rest.0 {
        row[3] = 0.0;
    }
    (Xform::translation(t), Some(rest))
}

/// A face ready to write: its loops (the outline first; vertex numbers of its part's mesh), its unit normal, its colour and
/// its layer.
struct Poly {
    loops: Vec<Vec<u32>>,
    normal: V3,
    rgb: Option<[u8; 3]>,
    layer: u16,
}

/// Faces joined edge to edge, written as one shell.
struct Shell {
    faces: Vec<usize>,
    /// Every edge shared by two of its faces, used once each way.
    closed: bool,
    /// Closed, one fan of faces round every corner, and round a volume facing out: a solid.
    solid: bool,
}

#[derive(Default)]
struct Tally {
    faces: usize,
    solids: usize,
    shells: usize,
    /// Faces with no area, holes with none, faces not flat (written as their triangles), loose lines of no length.
    degenerate: usize,
    holes_dropped: usize,
    split: usize,
    lines_dropped: usize,
    /// Layers with nothing written on them.
    empty_layers: usize,
}

/// A loop without repeated corners (a corner at the same place as the one before it), or None if fewer than three are left
/// or it names a vertex the mesh does not have.
fn clean(mesh: &Mesh, ring: &[u32]) -> Option<Vec<u32>> {
    let pos = &mesh.positions;
    if ring.iter().any(|&v| v as usize >= pos.len()) {
        return None;
    }
    let mut out: Vec<u32> = Vec::with_capacity(ring.len());
    for &v in ring {
        if out.last().is_some_and(|&l| pos[l as usize] == pos[v as usize]) {
            continue;
        }
        out.push(v);
    }
    while out.len() > 1 && pos[out[0] as usize] == pos[out[out.len() - 1] as usize] {
        out.pop();
    }
    (out.len() >= 3).then_some(out)
}

/// How far a face's corners may stand off its plane and it still be written as one flat face. A model converted from
/// SketchUp has faces a few micrometres off flat (its points rounded on the way), which are flat as drawn; so a thousand
/// times the model's tolerance, but no more than 0.1 mm unless a hundred times the tolerance is (a 10 m house or a 1 m
/// chair: 0.1 mm; a 100 mm part: 10 um).
fn flatness(mesh: &Mesh) -> f64 {
    let tol = mesh.tolerance();
    (tol * 1000.0).min(1e-4).max(tol * 100.0)
}

/// A mesh's faces ready to write, and the edges inside faces written as triangles. A face whose corners are not in one plane
/// is written as its triangles, so the file stays exact, the edges between them soft so it still looks one face; faces with
/// no area are left out. A face faces the way its loops together wind, and the loop round the most area is its outline (a
/// converted face may list a hole first).
fn polys(mesh: &Mesh, tally: &mut Tally) -> (Vec<Poly>, Vec<(u32, u32)>) {
    let flat = flatness(mesh);
    let pos = &mesh.positions;
    let mut out = Vec::with_capacity(mesh.faces.len());
    let mut inner = Vec::new();
    for f in 0..mesh.faces.len() {
        let (rgb, layer) = (mesh.color_of(f).map(|c| c.rgb), mesh.layer_of(f));
        let Some(outline) = clean(mesh, &mesh.faces[f]) else {
            tally.degenerate += 1;
            continue;
        };
        let mut loops = vec![outline];
        for h in mesh.holes_of(f) {
            match clean(mesh, h) {
                Some(h) => loops.push(h),
                None => tally.holes_dropped += 1,
            }
        }
        let areas: Vec<V3> = loops.iter().map(|l| area_normal(pos, l)).collect();
        let n = areas.iter().fold([0.0; 3], |s, &a| plus(s, a));
        let size = loops.iter().map(|l| extent(pos, l)).fold(0.0, f64::max);
        let Some(u) = unit(n).filter(|_| length(n) > 1e-12 * size * size) else {
            tally.degenerate += 1;
            continue;
        };
        let outer = (0..loops.len()).max_by(|&i, &j| dot(areas[i], u).abs().total_cmp(&dot(areas[j], u).abs())).unwrap_or(0);
        loops.swap(0, outer);
        let at = pos[loops[0][0] as usize];
        let (lo, hi) =
            loops.iter().flatten().map(|&v| dot(sub(pos[v as usize], at), u)).fold((0.0f64, 0.0f64), |(lo, hi), d| (lo.min(d), hi.max(d)));
        if (hi - lo) / 2.0 > flat {
            tally.split += 1;
            let key = |a: u32, b: u32| (a.min(b), a.max(b));
            let own: HashSet<(u32, u32)> = loops.iter().flat_map(|l| (0..l.len()).map(move |i| key(l[i], l[(i + 1) % l.len()]))).collect();
            for t in mesh.triangulate_face(f) {
                let t = t.to_vec();
                let n = area_normal(pos, &t);
                if let Some(u) = unit(n).filter(|_| length(n) > 1e-12 * size * size) {
                    inner.extend((0..3).map(|i| key(t[i], t[(i + 1) % 3])).filter(|e| !own.contains(e)));
                    out.push(Poly { loops: vec![t], normal: u, rgb, layer });
                }
            }
            continue;
        }
        out.push(Poly { loops, normal: u, rgb, layer });
    }
    (out, inner)
}

/// Loose lines as chains, each from a corner where one must start (an end, or where more than two lines meet) through the
/// corners where just two meet, so a polyline drawn comes back whole; a closed ring of lines goes round once.
fn chains(lines: &[[u32; 2]]) -> Vec<Vec<u32>> {
    let mut at: HashMap<u32, Vec<usize>> = HashMap::new();
    for (k, &[a, b]) in lines.iter().enumerate() {
        at.entry(a).or_default().push(k);
        at.entry(b).or_default().push(k);
    }
    let walk = |start: u32, used: &mut [bool]| -> Option<Vec<u32>> {
        let mut chain = vec![start];
        let mut v = start;
        while let Some(&k) = at[&v].iter().find(|&&k| !used[k]) {
            used[k] = true;
            let [a, b] = lines[k];
            v = if a == v { b } else { a };
            chain.push(v);
            if at[&v].len() != 2 || v == start {
                break;
            }
        }
        (chain.len() > 1).then_some(chain)
    };
    let mut used = vec![false; lines.len()];
    let mut starts: Vec<u32> = at.iter().filter(|(_, ks)| ks.len() != 2).map(|(&v, _)| v).collect();
    starts.sort_unstable();
    let mut out = Vec::new();
    for s in starts {
        while let Some(c) = walk(s, &mut used) {
            out.push(c);
        }
    }
    for k in 0..lines.len() {
        if !used[k] {
            out.extend(walk(lines[k][0], &mut used));
        }
    }
    out
}

/// Faces in shells: two faces sharing an edge, each the other way along it, are in one shell; a shell whose every edge is
/// shared so is closed, and a solid if it also has one fan of faces round each corner and faces out round a volume.
fn shells(mesh: &Mesh, polys: &[Poly]) -> Vec<Shell> {
    let mut uses: HashMap<(u32, u32), Vec<(usize, bool)>> = HashMap::new();
    for (k, p) in polys.iter().enumerate() {
        for l in &p.loops {
            for i in 0..l.len() {
                let (a, b) = (l[i], l[(i + 1) % l.len()]);
                uses.entry((a.min(b), a.max(b))).or_default().push((k, a < b));
            }
        }
    }
    let good = |u: &[(usize, bool)]| u.len() == 2 && u[0].1 != u[1].1;
    let mut parent: Vec<usize> = (0..polys.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for u in uses.values().filter(|u| good(u)) {
        let (a, b) = (find(&mut parent, u[0].0), find(&mut parent, u[1].0));
        // the lower number leads, so the shells come out the same whatever order the edges are visited in
        parent[a.max(b)] = a.min(b);
    }
    let mut slot: HashMap<usize, usize> = HashMap::new();
    let mut out: Vec<Shell> = Vec::new();
    let mut shell_of = vec![0; polys.len()];
    for (k, of) in shell_of.iter_mut().enumerate() {
        let r = find(&mut parent, k);
        let s = *slot.entry(r).or_insert_with(|| {
            out.push(Shell { faces: Vec::new(), closed: true, solid: false });
            out.len() - 1
        });
        out[s].faces.push(k);
        *of = s;
    }
    for u in uses.values().filter(|u| !good(u)) {
        for &(k, _) in u {
            out[shell_of[k]].closed = false;
        }
    }
    for s in &mut out {
        s.solid = s.closed && one_fan_per_corner(polys, &s.faces) && encloses(mesh, polys, &s.faces);
    }
    out
}

/// Whether a closed shell's faces make one fan round each of its corners (not two cones meeting at a point).
fn one_fan_per_corner(polys: &[Poly], faces: &[usize]) -> bool {
    // at each corner: the vertex and the one before it, to the one after it
    let mut next: HashMap<(u32, u32), u32> = HashMap::new();
    let mut corners: HashMap<u32, (u32, usize)> = HashMap::new();
    for &k in faces {
        for l in &polys[k].loops {
            let n = l.len();
            for i in 0..n {
                let (before, v, after) = (l[(i + n - 1) % n], l[i], l[(i + 1) % n]);
                if next.insert((v, before), after).is_some() {
                    return false;
                }
                corners.entry(v).or_insert((before, 0)).1 += 1;
            }
        }
    }
    // round a vertex from one corner to the next across the edges between them: one fan comes back after all of them
    corners.iter().all(|(&v, &(start, count))| {
        let (mut at, mut steps) = (start, 0);
        loop {
            let Some(&after) = next.get(&(v, at)) else { return false };
            steps += 1;
            at = after;
            if at == start || steps > count {
                return steps == count;
            }
        }
    })
}

/// Whether a closed shell faces out round a volume (an inside-out or flat one is no solid).
fn encloses(mesh: &Mesh, polys: &[Poly], faces: &[usize]) -> bool {
    let pos = &mesh.positions;
    let o = pos[polys[faces[0]].loops[0][0] as usize];
    let (mut lo, mut hi) = (o, o);
    let mut six_volume = 0.0;
    for &k in faces {
        for l in &polys[k].loops {
            let p = |i: usize| sub(pos[l[i] as usize], o);
            for i in 1..l.len() - 1 {
                six_volume += dot(p(0), cross(p(i), p(i + 1)));
            }
            for &v in l {
                for c in 0..3 {
                    lo[c] = lo[c].min(pos[v as usize][c]);
                    hi[c] = hi[c].max(pos[v as usize][c]);
                }
            }
        }
    }
    let size = length(sub(hi, lo));
    six_volume / 6.0 > 1e-9 * size * size * size
}

/// The DATA section as it is written, and what has been written once to be shared.
struct Writer {
    data: String,
    next: u64,
    unit: Scale,
    directions: HashMap<[u64; 3], u64>,
    looks: HashMap<[u8; 3], u64>,
    styled: Vec<u64>,
    /// EDGE_CURVEs drawn smooth (soft edges), for the "Soft edges" layer.
    soft: Vec<u64>,
    /// What is on each of the model's layers, by its number: faces, edges, loose lines' polylines and the axes copies are
    /// placed at.
    layered: BTreeMap<u16, Vec<u64>>,
}

/// The layer that holds the soft edges (made invisible), and what it says about them.
const SOFT_LAYER: &str = "Soft edges";
const SOFT_NOTE: &str = "edges drawn smooth: the faces on either side show as one surface";
/// How the description of a layer of the model begins, its colour after it (red, green and blue, 0 to 255).
const OUR_LAYER: &str = "Daedalus layer";

/// `(#1,#2,#3)`
fn id_list(ids: &[u64]) -> String {
    let mut s = String::with_capacity(ids.len() * 8 + 2);
    s.push('(');
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "#{id}");
    }
    s.push(')');
    s
}

impl Writer {
    fn new(unit: Scale) -> Writer {
        Writer {
            data: String::new(),
            next: 1,
            unit,
            directions: HashMap::new(),
            looks: HashMap::new(),
            styled: Vec::new(),
            soft: Vec::new(),
            layered: BTreeMap::new(),
        }
    }

    /// Adds an entity; returns its number.
    fn add(&mut self, e: std::fmt::Arguments) -> u64 {
        let id = self.next;
        self.next += 1;
        let _ = write!(self.data, "#{id}=");
        let _ = self.data.write_fmt(e);
        self.data.push_str(";\n");
        id
    }

    fn point(&mut self, p: V3) -> u64 {
        let u = self.unit;
        self.add(format_args!("CARTESIAN_POINT('',({},{},{}))", real(u.number(p[0])), real(u.number(p[1])), real(u.number(p[2]))))
    }

    /// A unit direction, written once however often it is used.
    fn direction(&mut self, d: V3) -> u64 {
        let d = d.map(|c| if c.abs() < 1e-15 { 0.0 } else { c });
        let key = d.map(f64::to_bits);
        if let Some(&id) = self.directions.get(&key) {
            return id;
        }
        let id = self.add(format_args!("DIRECTION('',({},{},{}))", real(d[0]), real(d[1]), real(d[2])));
        self.directions.insert(key, id);
        id
    }

    /// An AXIS2_PLACEMENT_3D at `origin` (metres), its z along `z` and its x along `x`.
    fn placement(&mut self, origin: V3, z: V3, x: V3) -> u64 {
        let o = self.point(origin);
        let z = unit(z).unwrap_or(Z);
        let (zd, xd) = (self.direction(z), self.direction(across(x, z)));
        self.add(format_args!("AXIS2_PLACEMENT_3D('',#{o},#{zd},#{xd})"))
    }

    /// The length unit the context gives, as STEP writes it.
    fn length_unit(&mut self, units: Units) -> u64 {
        match units {
            Units::Millimetres => self.add(format_args!("(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.))")),
            Units::Centimetres => self.add(format_args!("(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.CENTI.,.METRE.))")),
            Units::Metres => self.add(format_args!("(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.))")),
            Units::Inches | Units::FeetInches => {
                let mm = self.add(format_args!("(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.))"));
                let dims = self.add(format_args!("DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.)"));
                let factor = self.add(format_args!("LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#{mm})"));
                self.add(format_args!("(CONVERSION_BASED_UNIT('INCH',#{factor}) LENGTH_UNIT() NAMED_UNIT(#{dims}))"))
            }
        }
    }

    /// The presentation style for a colour, written once per colour.
    fn look(&mut self, rgb: [u8; 3]) -> u64 {
        if let Some(&id) = self.looks.get(&rgb) {
            return id;
        }
        let [r, g, b] = rgb.map(|c| real(c as f64 / 255.0));
        let colour = self.add(format_args!("COLOUR_RGB('',{r},{g},{b})"));
        let fill = self.add(format_args!("FILL_AREA_STYLE_COLOUR('',#{colour})"));
        let area = self.add(format_args!("FILL_AREA_STYLE('',(#{fill}))"));
        let surface = self.add(format_args!("SURFACE_STYLE_FILL_AREA(#{area})"));
        let side = self.add(format_args!("SURFACE_SIDE_STYLE('',(#{surface}))"));
        let usage = self.add(format_args!("SURFACE_STYLE_USAGE(.BOTH.,#{side})"));
        let style = self.add(format_args!("PRESENTATION_STYLE_ASSIGNMENT((#{usage}))"));
        self.looks.insert(rgb, style);
        style
    }

    fn paint(&mut self, item: u64, rgb: [u8; 3]) {
        let style = self.look(rgb);
        let s = self.add(format_args!("STYLED_ITEM('color',(#{style}),#{item})"));
        self.styled.push(s);
    }

    /// A mesh's faces as solids and other shells (for an ADVANCED_BREP_SHAPE_REPRESENTATION and a surface model), and its
    /// loose lines as a GEOMETRIC_CURVE_SET (for a wireframe representation). Its soft edges are kept for the "Soft edges"
    /// layer, and what is on each layer for that layer.
    fn geometry(&mut self, mesh: &Mesh, tally: &mut Tally) -> (Vec<u64>, Vec<u64>, Option<u64>) {
        let (polys, inner) = polys(mesh, tally);
        // soft: the mesh's own soft edges, and those inside a face written as triangles
        let soft: HashSet<(u32, u32)> = mesh.seams.iter().map(|&[a, b]| (a.min(b), a.max(b))).chain(inner).collect();
        // the layer of each edge and loose line not on Layer0 (the first the mesh gives for one, as `Mesh::edge_layer` does)
        let edge_layers: HashMap<(u32, u32), u16> = mesh.edge_layers.iter().rev().map(|&([a, b], l)| ((a.min(b), a.max(b)), l)).collect();
        let mut points: HashMap<u32, u64> = HashMap::new();
        let (mut solids, mut others) = (Vec::new(), Vec::new());
        for shell in shells(mesh, &polys) {
            let s = self.shell(mesh, &polys, &shell, &mut points, &soft, &edge_layers);
            tally.faces += shell.faces.len();
            if shell.solid {
                solids.push(self.add(format_args!("MANIFOLD_SOLID_BREP('',#{s})")));
                tally.solids += 1;
            } else {
                others.push(s);
                tally.shells += 1;
            }
        }
        let wire = self.wireframe(mesh, &mut points, tally, &edge_layers);
        (solids, others, wire)
    }

    /// A mesh's loose lines, as POLYLINEs (chained where they meet end to end along one layer) in one GEOMETRIC_CURVE_SET;
    /// their corners are the same CARTESIAN_POINTs as the faces' where they meet them.
    fn wireframe(
        &mut self,
        mesh: &Mesh,
        points: &mut HashMap<u32, u64>,
        tally: &mut Tally,
        edge_layers: &HashMap<(u32, u32), u16>,
    ) -> Option<u64> {
        let pos = &mesh.positions;
        let n = pos.len();
        let lines: Vec<[u32; 2]> = mesh
            .lines
            .iter()
            .copied()
            .filter(|&[a, b]| (a as usize) < n && (b as usize) < n && pos[a as usize] != pos[b as usize])
            .collect();
        tally.lines_dropped += mesh.lines.len() - lines.len();
        if lines.is_empty() {
            return None;
        }
        let mut on: BTreeMap<u16, Vec<[u32; 2]>> = BTreeMap::new();
        for [a, b] in lines {
            on.entry(edge_layers.get(&(a.min(b), a.max(b))).copied().unwrap_or(0)).or_default().push([a, b]);
        }
        let mut curves = Vec::new();
        for (layer, lines) in on {
            for chain in chains(&lines) {
                let corners: Vec<u64> = chain.iter().map(|&v| self.cartesian(mesh, v, points)).collect();
                let curve = self.add(format_args!("POLYLINE('',{})", id_list(&corners)));
                curves.push(curve);
                self.layered.entry(layer).or_default().push(curve);
            }
        }
        Some(self.add(format_args!("GEOMETRIC_CURVE_SET('',{})", id_list(&curves))))
    }

    fn cartesian(&mut self, mesh: &Mesh, v: u32, points: &mut HashMap<u32, u64>) -> u64 {
        if let Some(&id) = points.get(&v) {
            return id;
        }
        let id = self.point(mesh.positions[v as usize]);
        points.insert(v, id);
        id
    }

    fn vertex(&mut self, mesh: &Mesh, v: u32, points: &mut HashMap<u32, u64>, vertices: &mut HashMap<u32, u64>) -> u64 {
        if let Some(&id) = vertices.get(&v) {
            return id;
        }
        let p = self.cartesian(mesh, v, points);
        let id = self.add(format_args!("VERTEX_POINT('',#{p})"));
        vertices.insert(v, id);
        id
    }

    /// The edge from vertex `a` to `b` (a < b), a LINE between them.
    fn edge(&mut self, mesh: &Mesh, (a, b): (u32, u32), points: &mut HashMap<u32, u64>, vertices: &mut HashMap<u32, u64>) -> u64 {
        let (va, vb) = (self.vertex(mesh, a, points, vertices), self.vertex(mesh, b, points, vertices));
        let d = sub(mesh.positions[b as usize], mesh.positions[a as usize]);
        let l = length(d);
        let dir = self.direction(times(d, 1.0 / l));
        let magnitude = real(self.unit.number(l));
        let vector = self.add(format_args!("VECTOR('',#{dir},{magnitude})"));
        let start = self.cartesian(mesh, a, points);
        let line = self.add(format_args!("LINE('',#{start},#{vector})"));
        self.add(format_args!("EDGE_CURVE('',#{va},#{vb},#{line},.T.)"))
    }

    /// One shell: its faces, each edge and corner written once (a shell's own; its points are shared with the part's other
    /// shells). Its edges in `soft` go to the soft-edges layer; its faces, and its edges in `edge_layers`, to their layers.
    fn shell(
        &mut self,
        mesh: &Mesh,
        polys: &[Poly],
        shell: &Shell,
        points: &mut HashMap<u32, u64>,
        soft: &HashSet<(u32, u32)>,
        edge_layers: &HashMap<(u32, u32), u16>,
    ) -> u64 {
        let mut vertices: HashMap<u32, u64> = HashMap::new();
        let mut edges: HashMap<(u32, u32), u64> = HashMap::new();
        let mut faces = Vec::with_capacity(shell.faces.len());
        for &k in &shell.faces {
            let p = &polys[k];
            let mut bounds = Vec::with_capacity(p.loops.len());
            for (li, l) in p.loops.iter().enumerate() {
                let mut used = Vec::with_capacity(l.len());
                for i in 0..l.len() {
                    let (a, b) = (l[i], l[(i + 1) % l.len()]);
                    let key = (a.min(b), a.max(b));
                    let e = match edges.get(&key) {
                        Some(&e) => e,
                        None => {
                            let e = self.edge(mesh, key, points, &mut vertices);
                            edges.insert(key, e);
                            if soft.contains(&key) {
                                self.soft.push(e);
                            }
                            if let Some(&l) = edge_layers.get(&key) {
                                self.layered.entry(l).or_default().push(e);
                            }
                            e
                        }
                    };
                    used.push(self.add(format_args!("ORIENTED_EDGE('',*,*,#{e},{})", if a < b { ".T." } else { ".F." })));
                }
                let lp = self.add(format_args!("EDGE_LOOP('',{})", id_list(&used)));
                let kind = if li == 0 { "FACE_OUTER_BOUND" } else { "FACE_BOUND" };
                bounds.push(self.add(format_args!("{kind}('',#{lp},.T.)")));
            }
            // the plane through the first corner, facing out, its x along the first edge
            let (first, second) = (p.loops[0][0], p.loops[0][1]);
            let origin = self.cartesian(mesh, first, points);
            let x = across(sub(mesh.positions[second as usize], mesh.positions[first as usize]), p.normal);
            let (z, x) = (self.direction(p.normal), self.direction(x));
            let axes = self.add(format_args!("AXIS2_PLACEMENT_3D('',#{origin},#{z},#{x})"));
            let plane = self.add(format_args!("PLANE('',#{axes})"));
            let face = self.add(format_args!("ADVANCED_FACE('',{},#{plane},.T.)", id_list(&bounds)));
            if let Some(rgb) = p.rgb {
                self.paint(face, rgb);
            }
            self.layered.entry(p.layer).or_default().push(face);
            faces.push(face);
        }
        let kind = if shell.closed { "CLOSED_SHELL" } else { "OPEN_SHELL" };
        self.add(format_args!("{kind}('',{})", id_list(&faces)))
    }
}

/// A PRODUCT's id: its name, or what it is when it has none, made unique in the file (a reader may take two products with
/// one id for the same part).
fn product_id(name: &str, kind: Kind, taken: &mut HashSet<String>) -> String {
    let base = if name.trim().is_empty() { kind.word().to_string() } else { name.to_string() };
    let mut id = base.clone();
    let mut n = 1;
    while !taken.insert(id.clone()) {
        n += 1;
        id = format!("{base} ({n})");
    }
    id
}

/// Writes a whole model to STEP: see the module's notes for how, and [`Written::left_out`] for what it cannot hold.
pub fn write(scene: &Scene, opts: &WriteOptions) -> Result<Written, IoError> {
    let finite = |c: &Context| {
        c.mesh.positions.iter().flatten().all(|v| v.is_finite())
            && c.instances.iter().all(|i| i.xf.0.iter().flatten().all(|v| v.is_finite()))
    };
    if !std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).all(finite) {
        return Err(IoError::Unsupported("the model has a point or a placement that is not a finite number".into()));
    }
    let stem = std::path::Path::new(&opts.name).file_stem().map(|s| s.to_string_lossy().to_string()).filter(|s| !s.trim().is_empty());
    let plan = Plan::new(scene, stem.unwrap_or_else(|| "Model".into()));
    let order = plan.order();
    let unit = Scale::of(opts.units);
    let tolerance = plan.parts.iter().map(|p| p.mesh.tolerance()).fold(1e-10, f64::max);

    let mut w = Writer::new(unit);
    let app = w.add(format_args!("APPLICATION_CONTEXT('core data for automotive mechanical design processes')"));
    w.add(format_args!("APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000,#{app})"));
    let product_ctx = w.add(format_args!("PRODUCT_CONTEXT('',#{app},'mechanical')"));
    let definition_ctx = w.add(format_args!("PRODUCT_DEFINITION_CONTEXT('part definition',#{app},'design')"));
    let length_unit = w.length_unit(opts.units);
    let angle_unit = w.add(format_args!("(NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.))"));
    let solid_angle_unit = w.add(format_args!("(NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT())"));
    let uncertainty = w.add(format_args!(
        "UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE({}),#{length_unit},'distance_accuracy_value','confusion accuracy')",
        real(unit.number(tolerance))
    ));
    let ctx = w.add(format_args!(
        "(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#{uncertainty})) GLOBAL_UNIT_ASSIGNED_CONTEXT((#{length_unit},#{angle_unit},#{solid_angle_unit})) REPRESENTATION_CONTEXT('','3D'))"
    ));

    struct Ids {
        definition: u64,
        shape: u64,
        origin: u64,
        placed: Vec<u64>,
    }
    let mut ids: Vec<Option<Ids>> = (0..plan.parts.len()).map(|_| None).collect();
    let mut tally = Tally::default();
    let mut products = Vec::with_capacity(order.len());
    let mut taken = HashSet::new();
    for &pi in &order {
        let part = &plan.parts[pi];
        let (solids, shells, wire) = w.geometry(&part.mesh, &mut tally);
        // its shape: its own axes, where each part in it is placed, and its solids and surfaces beside them
        let origin = w.placement([0.0; 3], Z, X);
        let placed: Vec<u64> = part.children.iter().map(|(_, xf, _)| w.placement(xf.origin(), column(xf, 2), column(xf, 0))).collect();
        // a copy is on its layer by the axes it is placed at: its own, where its part is written once for every copy
        for (&at, &(_, _, layer)) in placed.iter().zip(&part.children) {
            w.layered.entry(layer).or_default().push(at);
        }
        let items: Vec<u64> = std::iter::once(origin).chain(placed.iter().copied()).collect();
        let shape = w.add(format_args!("SHAPE_REPRESENTATION('',{},#{ctx})", id_list(&items)));
        if !solids.is_empty() {
            let rep = w.add(format_args!("ADVANCED_BREP_SHAPE_REPRESENTATION('',{},#{ctx})", id_list(&solids)));
            w.add(format_args!("SHAPE_REPRESENTATION_RELATIONSHIP('','',#{shape},#{rep})"));
        }
        if !shells.is_empty() {
            let model = w.add(format_args!("SHELL_BASED_SURFACE_MODEL('',{})", id_list(&shells)));
            let rep = w.add(format_args!("MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#{model}),#{ctx})"));
            w.add(format_args!("SHAPE_REPRESENTATION_RELATIONSHIP('','',#{shape},#{rep})"));
        }
        // loose lines are wireframe: what other programs show them as
        if let Some(set) = wire {
            let rep = w.add(format_args!("GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION('',(#{set}),#{ctx})"));
            w.add(format_args!("SHAPE_REPRESENTATION_RELATIONSHIP('','',#{shape},#{rep})"));
        }
        let id = product_id(&part.name, part.kind, &mut taken);
        let product =
            w.add(format_args!("PRODUCT({},{},{},(#{product_ctx}))", string(&id), string(&part.name), string(&part.kind.description())));
        let formation = w.add(format_args!("PRODUCT_DEFINITION_FORMATION('','',#{product})"));
        let definition = w.add(format_args!("PRODUCT_DEFINITION('design','',#{formation},#{definition_ctx})"));
        let definition_shape = w.add(format_args!("PRODUCT_DEFINITION_SHAPE('','',#{definition})"));
        w.add(format_args!("SHAPE_DEFINITION_REPRESENTATION(#{definition_shape},#{shape})"));
        products.push(product);
        ids[pi] = Some(Ids { definition, shape, origin, placed });
    }
    // every copy: its part, used in the part holding it, its axes taken to where it is placed
    let mut usage = 0;
    for &pi in &order {
        for (k, &(c, _, _)) in plan.parts[pi].children.iter().enumerate() {
            let (Some(holder), Some(child)) = (&ids[pi], &ids[c]) else { continue };
            let (holder_def, holder_shape, at) = (holder.definition, holder.shape, holder.placed[k]);
            let (child_def, child_shape, child_origin) = (child.definition, child.shape, child.origin);
            usage += 1;
            let nauo = w.add(format_args!("NEXT_ASSEMBLY_USAGE_OCCURRENCE('{usage}','','',#{holder_def},#{child_def},$)"));
            let used_shape = w.add(format_args!("PRODUCT_DEFINITION_SHAPE('','',#{nauo})"));
            let transform = w.add(format_args!("ITEM_DEFINED_TRANSFORMATION('','',#{child_origin},#{at})"));
            let relation = w.add(format_args!(
                "(REPRESENTATION_RELATIONSHIP('','',#{child_shape},#{holder_shape}) REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#{transform}) SHAPE_REPRESENTATION_RELATIONSHIP())"
            ));
            w.add(format_args!("CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#{relation},#{used_shape})"));
        }
    }
    if !w.styled.is_empty() {
        let styled = std::mem::take(&mut w.styled);
        w.add(format_args!("MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',{},#{ctx})", id_list(&styled)));
    }
    // soft edges: a layer of the edges drawn smooth, made invisible (edges only, never faces)
    if !w.soft.is_empty() {
        let soft = std::mem::take(&mut w.soft);
        let layer = w.add(format_args!("PRESENTATION_LAYER_ASSIGNMENT({},{},{})", string(SOFT_LAYER), string(SOFT_NOTE), id_list(&soft)));
        w.add(format_args!("INVISIBILITY((#{layer}))"));
    }
    // the model's layers: what is on each, its colour, made invisible when it is off; Layer0 only when it is off or has a
    // colour of its own (what is on no layer is on it anyway)
    let layered = std::mem::take(&mut w.layered);
    let wanted = |l: usize| scene.layers.get(l).is_some_and(|x| l != 0 || !x.visible || x.color != layer_color(0));
    let mut off = Vec::new();
    for (&l, items) in layered.iter().filter(|(&l, _)| wanted(l as usize)) {
        let layer = &scene.layers[l as usize];
        let name = if l == 0 { LAYER0 } else { layer.name.as_str() };
        let [r, g, b] = layer.color;
        let description = format!("{OUR_LAYER} {r} {g} {b}");
        let a = w.add(format_args!("PRESENTATION_LAYER_ASSIGNMENT({},{},{})", string(name), string(&description), id_list(items)));
        if !layer.visible {
            off.push(a);
        }
    }
    if !off.is_empty() {
        w.add(format_args!("INVISIBILITY({})", id_list(&off)));
    }
    tally.empty_layers = (0..scene.layers.len()).filter(|&l| wanted(l) && !layered.contains_key(&(l as u16))).count();
    w.add(format_args!("PRODUCT_RELATED_PRODUCT_CATEGORY('part',$,{})", id_list(&products)));

    let mut text = String::with_capacity(w.data.len() + 512);
    text.push_str("ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('Daedalus CAD model'),'2;1');\n");
    // Daedalus's own version: the VERSION file at the top of the repository, read when this is built
    let program = format!("Daedalus CAD {}", include_str!("../../../VERSION").trim_ascii());
    let _ = writeln!(text, "FILE_NAME({},{},(''),(''),{},'Daedalus CAD','');", string(&opts.name), string(&now()), string(&program));
    let _ = writeln!(text, "FILE_SCHEMA(('{SCHEMA}'));");
    text.push_str("ENDSEC;\nDATA;\n");
    text.push_str(&w.data);
    text.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    let left_out = left_out(scene, &plan, &tally);
    Ok(Written { text, products: products.len(), solids: tally.solids, shells: tally.shells, faces: tally.faces, left_out })
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What a STEP file of the scene does not hold, one line each.
fn left_out(scene: &Scene, plan: &Plan, tally: &Tally) -> Vec<String> {
    let mut out = Vec::new();
    let n = &scene.notes;
    for (k, one, many) in [
        (n.guides.len(), "guide", "guides"),
        (n.dims.len(), "dimension", "dimensions"),
        (n.labels.len(), "text note", "text notes"),
        (n.screen_texts.len(), "screen text", "screen texts"),
        (scene.section_count(), "section plane", "section planes"),
    ] {
        if k > 0 {
            out.push(count(k, one, many));
        }
    }
    if !n.axes.is_default() {
        out.push("the drawing axes".into());
    }
    if tally.empty_layers > 0 {
        out.push(format!("{} (STEP keeps a layer only with something on it)", count(tally.empty_layers, "empty layer", "empty layers")));
    }
    if !scene.pages.is_empty() {
        out.push(count(scene.pages.len(), "scene", "scenes"));
    }
    if n.stress.is_some() {
        out.push("the Stress Test study and its results".into());
    }
    if !scene.textures.is_empty() {
        out.push(format!("{} (the faces keep their colours)", count(scene.textures.len(), "texture", "textures")));
    }
    if plan.dynamic > 0 {
        out.push(format!("Dynamic Component attributes ({} written as they are drawn now)", count(plan.dynamic, "copy", "copies")));
    }
    let parts = scene.defs.iter().enumerate().filter(|(i, d)| d.part.is_some() && plan.reached[*i]).count();
    if parts > 0 {
        out.push(format!(
            "{} (as their faces; File > Export STEP for Fabrication writes them exact)",
            count(parts, "sheet-metal part", "sheet-metal parts")
        ));
    }
    let unplaced = plan.reached.iter().filter(|r| !**r).count();
    if unplaced > 0 {
        out.push(count(unplaced, "group or component placed nowhere", "groups or components placed nowhere"));
    }
    if plan.reshaped > 0 {
        out.push(format!(
            "{} (each written as a part of its own)",
            count(plan.reshaped, "scaled or mirrored copy", "scaled or mirrored copies")
        ));
    }
    if plan.painted > 0 {
        out.push(format!(
            "the paint of {} (each written as a part of its own for each paint, the paint on its faces and lines with none)",
            count(plan.painted, "group or component", "groups and components")
        ));
    }
    if plan.broken > 0 {
        out.push(count(plan.broken, "copy of a missing or self-holding definition", "copies of missing or self-holding definitions"));
    }
    if tally.split > 0 {
        out.push(format!("{} (written as triangles)", count(tally.split, "face not flat", "faces not flat")));
    }
    if tally.degenerate > 0 {
        out.push(count(tally.degenerate, "face with no area", "faces with no area"));
    }
    if tally.holes_dropped > 0 {
        out.push(count(tally.holes_dropped, "hole with no area", "holes with no area"));
    }
    if tally.lines_dropped > 0 {
        out.push(count(tally.lines_dropped, "loose line with no length", "loose lines with no length"));
    }
    // a line or an edge is written with no colour of its own
    let coloured: usize = plan.parts.iter().map(|p| p.mesh.colored_edge_count()).sum();
    if coloured > 0 {
        out.push(format!("the colours of {}", count(coloured, "line or edge", "lines and edges")));
    }
    out
}

/// A real as Part 21 writes one: always with a full stop (`1.`, `-0.25`, `1.5E-12`), in the fewest digits that read back as
/// the same number.
fn real(x: f64) -> String {
    let x = if x == 0.0 { 0.0 } else { x };
    let a = x.abs();
    if a != 0.0 && !(1e-5..1e15).contains(&a) {
        let s = format!("{x:E}");
        return match s.split_once('E') {
            Some((m, e)) if !m.contains('.') => format!("{m}.E{e}"),
            _ => s,
        };
    }
    let s = x.to_string();
    if s.contains('.') {
        s
    } else {
        s + "."
    }
}

/// Text as a Part 21 string: in quotes, a quote or a backslash doubled, and anything outside printable ASCII as `\X2\...\X0\`
/// (four hex digits a character) or, beyond the 16-bit range, `\X4\...\X0\` (eight).
fn string(t: &str) -> String {
    let mut s = String::with_capacity(t.len() + 2);
    s.push('\'');
    // inside a \X2\ run (false) or a \X4\ one (true)
    let mut run: Option<bool> = None;
    for c in t.chars() {
        if (' '..='~').contains(&c) {
            if run.take().is_some() {
                s.push_str("\\X0\\");
            }
            match c {
                '\'' => s.push_str("''"),
                '\\' => s.push_str("\\\\"),
                c => s.push(c),
            }
        } else {
            let wide = c as u32 > 0xFFFF;
            if run != Some(wide) {
                if run.is_some() {
                    s.push_str("\\X0\\");
                }
                s.push_str(if wide { "\\X4\\" } else { "\\X2\\" });
                run = Some(wide);
            }
            let _ = if wide { write!(s, "{:08X}", c as u32) } else { write!(s, "{:04X}", c as u32) };
        }
    }
    if run.is_some() {
        s.push_str("\\X0\\");
    }
    s.push('\'');
    s
}

/// Now, as ISO 8601 says it, in UTC: `2026-11-08T14:03:12+00:00`.
fn now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d) = civil((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", s / 3600, s % 3600 / 60, s % 60)
}

/// The calendar date `days` after 1970-01-01.
fn civil(days: i64) -> (i64, u32, u32) {
    // counted in 400-year cycles of 146 097 days from 1 March of year 0, so each leap day comes at the end of its year
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u32;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 } as u32;
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

// ---------------------------------------------------------------------------------------------------------------------
// Part 21 reading: the file as entities and their parameters

/// A parameter of an entity, as Part 21 writes it.
#[derive(Debug, Clone, PartialEq)]
enum P {
    /// `$`, and `*` (a value the schema works out)
    Null,
    Derived,
    Int(i64),
    Real(f64),
    Str(String),
    /// `.T.` as "T"
    Enum(String),
    Ref(u64),
    List(Vec<P>),
    /// `LENGTH_MEASURE(1.E-07)`
    Typed(String, Box<P>),
    /// binary and constants, not used here
    Other,
}

/// An entity: one record (`#1=PLANE(...)`) or several (`#2=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(...))`), by type number.
enum Ent {
    One(u32, Vec<P>),
    Many(Vec<(u32, Vec<P>)>),
}

#[derive(Default)]
struct File {
    names: Vec<String>,
    lookup: HashMap<Box<[u8]>, u32>,
    ents: Vec<(u64, Ent)>,
    index: HashMap<u64, u32>,
}

impl File {
    fn name(&self, n: u32) -> &str {
        &self.names[n as usize]
    }

    fn intern(&mut self, w: &[u8]) -> u32 {
        if let Some(&n) = self.lookup.get(w) {
            return n;
        }
        let n = self.names.len() as u32;
        self.names.push(String::from_utf8_lossy(w).to_ascii_uppercase());
        self.lookup.insert(w.into(), n);
        n
    }

    fn get(&self, id: u64) -> Option<&Ent> {
        self.index.get(&id).map(|&i| &self.ents[i as usize].1)
    }

    /// A one-record entity's type and parameters.
    fn simple(&self, id: u64) -> Option<(&str, &[P])> {
        match self.get(id)? {
            Ent::One(n, p) => Some((self.name(*n), p)),
            Ent::Many(_) => None,
        }
    }

    /// The parameters of the record of that type: the entity itself, or that part of a complex one.
    fn rec(&self, id: u64, name: &str) -> Option<&[P]> {
        self.part(self.get(id)?, name)
    }

    fn part<'a>(&'a self, e: &'a Ent, name: &str) -> Option<&'a [P]> {
        match e {
            Ent::One(n, p) => (self.name(*n) == name).then_some(p.as_slice()),
            Ent::Many(parts) => parts.iter().find(|(n, _)| self.name(*n) == name).map(|(_, p)| p.as_slice()),
        }
    }

    /// An entity's type for a message; of a complex one, its most telling part (RATIONAL_B_SPLINE_SURFACE, not SURFACE).
    fn type_name(&self, id: u64) -> String {
        const PLAIN: [&str; 9] = [
            "BOUNDED_CURVE",
            "BOUNDED_SURFACE",
            "CURVE",
            "SURFACE",
            "GEOMETRIC_REPRESENTATION_ITEM",
            "REPRESENTATION_ITEM",
            "TOPOLOGICAL_REPRESENTATION_ITEM",
            "B_SPLINE_CURVE",
            "B_SPLINE_SURFACE",
        ];
        match self.get(id) {
            None => format!("#{id} (not in the file)"),
            Some(Ent::One(n, _)) => self.name(*n).to_string(),
            Some(Ent::Many(parts)) => {
                let names: Vec<&str> = parts.iter().map(|(n, _)| self.name(*n)).collect();
                let telling = names
                    .iter()
                    .find(|n| n.starts_with("RATIONAL_"))
                    .or_else(|| names.iter().find(|n| n.ends_with("_WITH_KNOTS")))
                    .or_else(|| names.iter().find(|n| !PLAIN.contains(n)));
                telling.or(names.first()).map(|s| s.to_string()).unwrap_or_default()
            }
        }
    }

    fn instance(&mut self, lx: &mut Lexer) -> Result<(), String> {
        lx.i += 1; // the '#'
        let id = lx.digits()?;
        lx.expect(b'=')?;
        let ent = if lx.eat(b'(') {
            let mut parts = Vec::new();
            while !lx.eat(b')') {
                let name = lx.word();
                if name.is_empty() {
                    return Err(lx.error(&format!("#{id}: a record name expected")));
                }
                let n = self.intern(name);
                parts.push((n, lx.list(0)?));
            }
            Ent::Many(parts)
        } else {
            let name = lx.word();
            if name.is_empty() {
                return Err(lx.error(&format!("#{id} has no entity name")));
            }
            let n = self.intern(name);
            Ent::One(n, lx.list(0)?)
        };
        lx.expect(b';')?;
        if self.index.insert(id, self.ents.len() as u32).is_some() {
            return Err(lx.error(&format!("#{id} is defined twice")));
        }
        self.ents.push((id, ent));
        Ok(())
    }
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl<'a> Lexer<'a> {
    /// Past white space and comments.
    fn skip(&mut self) {
        loop {
            while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
                self.i += 1;
            }
            if !self.s[self.i.min(self.s.len())..].starts_with(b"/*") {
                return;
            }
            self.i = match find(&self.s[self.i + 2..], b"*/") {
                Some(k) => self.i + 2 + k + 2,
                None => self.s.len(),
            };
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.error(&format!("'{}' expected", c as char)))
        }
    }

    /// A keyword: an entity or section name (`ISO-10303-21` too).
    fn word(&mut self) -> &'a [u8] {
        self.skip();
        let start = self.i;
        while self.s.get(self.i).is_some_and(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'!')) {
            self.i += 1;
        }
        &self.s[start..self.i]
    }

    fn error(&self, what: &str) -> String {
        let line = 1 + self.s[..self.i.min(self.s.len())].iter().filter(|&&b| b == b'\n').count();
        format!("line {line}: {what}")
    }

    fn digits(&mut self) -> Result<u64, String> {
        let start = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|t| t.parse().ok()).ok_or_else(|| self.error("an entity number expected"))
    }

    fn list(&mut self, depth: usize) -> Result<Vec<P>, String> {
        self.expect(b'(')?;
        let mut v = Vec::new();
        if self.eat(b')') {
            return Ok(v);
        }
        loop {
            v.push(self.param(depth)?);
            if self.eat(b',') {
                continue;
            }
            self.expect(b')')?;
            return Ok(v);
        }
    }

    fn param(&mut self, depth: usize) -> Result<P, String> {
        if depth > 64 {
            return Err(self.error("lists nested too deep"));
        }
        match self.peek() {
            Some(b'$') => {
                self.i += 1;
                Ok(P::Null)
            }
            Some(b'*') => {
                self.i += 1;
                Ok(P::Derived)
            }
            Some(b'#') => {
                self.i += 1;
                self.digits().map(P::Ref)
            }
            Some(b'\'') => self.string().map(P::Str),
            Some(b'"') => {
                self.i += 1;
                while self.s.get(self.i).is_some_and(|&c| c != b'"') {
                    self.i += 1;
                }
                self.i += 1;
                Ok(P::Other)
            }
            Some(b'(') => self.list(depth + 1).map(P::List),
            Some(b'.') if self.s.get(self.i + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') => {
                let start = self.i + 1;
                let Some(k) = self.s[start..].iter().position(|&c| c == b'.') else {
                    return Err(self.error("an enumeration is not closed"));
                };
                self.i = start + k + 1;
                Ok(P::Enum(String::from_utf8_lossy(&self.s[start..start + k]).to_ascii_uppercase()))
            }
            Some(b'@') => {
                self.i += 1;
                self.word();
                Ok(P::Other)
            }
            Some(c) if c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.') => self.number(),
            Some(c) if c.is_ascii_alphabetic() || c == b'!' => {
                let name = String::from_utf8_lossy(self.word()).to_ascii_uppercase();
                let mut inner = self.list(depth + 1)?;
                let value = if inner.len() == 1 { inner.pop().unwrap_or(P::Null) } else { P::List(inner) };
                Ok(P::Typed(name, Box::new(value)))
            }
            _ => Err(self.error("a parameter expected")),
        }
    }

    fn number(&mut self) -> Result<P, String> {
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
            self.i += 1;
        }
        let mut real = false;
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' {
                real = true;
                self.i += 1;
            } else if c == b'E' || c == b'e' {
                real = true;
                self.i += 1;
                if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        let t = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
        let value = if real {
            t.parse::<f64>().ok().map(P::Real)
        } else {
            t.parse::<i64>().ok().map(P::Int).or_else(|| t.parse::<f64>().ok().map(P::Real))
        };
        value.ok_or_else(|| self.error(&format!("{t:?} is not a number")))
    }

    /// A string, its quotes doubled and its `\X2\`, `\X4\`, `\X\`, `\S\` and `\\` directives decoded; line breaks inside it
    /// are not part of it. Bytes outside ASCII are taken as UTF-8, else as ISO 8859-1.
    fn string(&mut self) -> Result<String, String> {
        fn flush(out: &mut String, raw: &mut Vec<u8>) {
            match std::str::from_utf8(raw) {
                Ok(s) => out.push_str(s),
                Err(_) => out.extend(raw.iter().map(|&b| b as char)),
            }
            raw.clear();
        }
        fn hex(s: &[u8]) -> Option<u32> {
            u32::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
        }
        self.i += 1; // the opening quote
        let mut out = String::new();
        let mut raw: Vec<u8> = Vec::new();
        loop {
            let Some(&b) = self.s.get(self.i) else { return Err(self.error("a text in quotes is not closed")) };
            self.i += 1;
            match b {
                b'\'' if self.s.get(self.i) == Some(&b'\'') => {
                    raw.push(b'\'');
                    self.i += 1;
                }
                b'\'' => {
                    flush(&mut out, &mut raw);
                    return Ok(out);
                }
                b'\r' | b'\n' => {}
                b'\\' => {
                    flush(&mut out, &mut raw);
                    let rest = &self.s[self.i..];
                    if rest.starts_with(b"\\") {
                        out.push('\\');
                        self.i += 1;
                    } else if rest.starts_with(b"X2\\") || rest.starts_with(b"X4\\") {
                        let width = if rest[1] == b'2' { 4 } else { 8 };
                        let Some(end) = find(&rest[3..], b"\\X0\\") else { return Err(self.error("a \\X2\\ or \\X4\\ run is not closed")) };
                        let digits: Vec<u8> = rest[3..3 + end].iter().copied().filter(|c| !c.is_ascii_whitespace()).collect();
                        let codes: Vec<u32> = digits.chunks(width).filter_map(hex).collect();
                        if width == 4 {
                            out.extend(
                                char::decode_utf16(codes.iter().map(|&c| c as u16)).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                            );
                        } else {
                            out.extend(codes.iter().map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER)));
                        }
                        self.i += 3 + end + 4;
                    } else if rest.starts_with(b"X\\") && rest.len() >= 4 {
                        out.push(hex(&rest[2..4]).and_then(char::from_u32).unwrap_or(char::REPLACEMENT_CHARACTER));
                        self.i += 4;
                    } else if rest.starts_with(b"S\\") && rest.len() >= 3 {
                        out.push(char::from_u32(rest[2] as u32 + 128).unwrap_or(char::REPLACEMENT_CHARACTER));
                        self.i += 3;
                    } else if rest.len() >= 3 && rest[0] == b'P' && rest[2] == b'\\' {
                        self.i += 3; // a code page for \S\ (ISO 8859-1 taken)
                    } else {
                        out.push('\\');
                    }
                }
                _ => raw.push(b),
            }
        }
    }
}

/// Reads a Part 21 exchange structure.
fn parse(bytes: &[u8]) -> Result<File, String> {
    let mut lx = Lexer { s: bytes, i: 0 };
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        lx.i = 3;
    }
    if lx.word() != b"ISO-10303-21" {
        return Err("not a STEP file (it does not start with ISO-10303-21)".into());
    }
    lx.expect(b';')?;
    let mut file = File::default();
    loop {
        match lx.word() {
            b"HEADER" => {
                lx.expect(b';')?;
                loop {
                    let name = lx.word();
                    if name == b"ENDSEC" {
                        lx.expect(b';')?;
                        break;
                    }
                    if name.is_empty() {
                        return Err(lx.error("a header entry expected"));
                    }
                    // FILE_DESCRIPTION, FILE_NAME, FILE_SCHEMA: what is in the file says more than they do
                    lx.list(0)?;
                    lx.expect(b';')?;
                }
            }
            b"DATA" => {
                if lx.peek() == Some(b'(') {
                    lx.list(0)?;
                }
                lx.expect(b';')?;
                loop {
                    if lx.peek() == Some(b'#') {
                        file.instance(&mut lx)?;
                        continue;
                    }
                    let w = lx.word();
                    if w == b"ENDSEC" {
                        lx.expect(b';')?;
                        break;
                    }
                    if w.is_empty() && lx.peek().is_none() {
                        return Err(lx.error("the DATA section has no ENDSEC"));
                    }
                    return Err(lx.error(&format!("{:?} where an entity was expected", String::from_utf8_lossy(w))));
                }
            }
            b"END-ISO-10303-21" => break,
            // Part 21's third edition: sections of no use here
            b"ANCHOR" | b"REFERENCE" | b"SIGNATURE" => match find(&bytes[lx.i..], b"ENDSEC") {
                Some(k) => {
                    lx.i += k + 6;
                    lx.expect(b';')?;
                }
                None => break,
            },
            // no END-ISO-10303-21: the end of the file is taken for it
            b"" if lx.peek().is_none() => break,
            other => return Err(lx.error(&format!("{:?} is not a section", String::from_utf8_lossy(other)))),
        }
    }
    Ok(file)
}

fn at(p: &[P], i: usize) -> Option<u64> {
    match p.get(i) {
        Some(P::Ref(id)) => Some(*id),
        _ => None,
    }
}

fn list(p: &[P], i: usize) -> &[P] {
    match p.get(i) {
        Some(P::List(v)) => v,
        _ => &[],
    }
}

fn ids(p: &[P], i: usize) -> impl Iterator<Item = u64> + '_ {
    list(p, i).iter().filter_map(|x| if let P::Ref(id) = x { Some(*id) } else { None })
}

fn num(p: Option<&P>) -> Option<f64> {
    match p? {
        P::Real(x) => Some(*x),
        P::Int(i) => Some(*i as f64),
        P::Typed(_, inner) => num(Some(inner)),
        _ => None,
    }
}

fn flag(p: &[P], i: usize) -> Option<bool> {
    match p.get(i) {
        Some(P::Enum(e)) if e == "T" => Some(true),
        Some(P::Enum(e)) if e == "F" => Some(false),
        _ => None,
    }
}

fn enumeration(p: &[P], i: usize) -> Option<&str> {
    match p.get(i) {
        Some(P::Enum(e)) => Some(e),
        _ => None,
    }
}

fn text(p: &[P], i: usize) -> &str {
    match p.get(i) {
        Some(P::Str(s)) => s,
        _ => "",
    }
}

/// A count (a degree, a multiplicity): a whole number not below 0.
fn whole(p: Option<&P>) -> Option<usize> {
    num(p).filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v < 1e9).map(|v| v as usize)
}

fn wholes(p: &[P]) -> Option<Vec<usize>> {
    p.iter().map(|x| whole(Some(x))).collect()
}

fn reals(p: &[P]) -> Option<Vec<f64>> {
    p.iter().map(|x| num(Some(x))).collect()
}

/// A list of lists, as a B-spline surface's control points and weights are written.
fn rows(p: &[P]) -> Option<Vec<&[P]>> {
    p.iter().map(|r| if let P::List(r) = r { Some(r.as_slice()) } else { None }).collect()
}

/// A rectangular trim's first and second value one way, and whether it runs the way the surface does.
type Trim = (f64, f64, bool);

/// The part of its surface the trims round a face keep, which a face with no loops of its own is.
enum Kept {
    /// All of it: nothing trims it.
    All,
    /// What a rectangular trim keeps: its values and ways along u and v, as `curved::Surface::trim` takes them.
    Rect(Trim, Trim),
    /// What is not read, and why.
    Unread(&'static str),
}

/// A face on a curved surface as `Reader::curved_face` reads it.
struct CurvedFace<'f> {
    /// The face (an ADVANCED_FACE or FACE_SURFACE).
    id: u64,
    bounds: &'f [P],
    /// Whether it faces along its surface's normal (its same_sense, turned again when a trim turns the normal).
    same: bool,
    /// Used turned.
    flip: bool,
    kept: Kept,
}

/// A way a curved face is read, kept out of the mesh until it is put in: the vertices it adds (numbered from its `start`
/// on) and its triangles.
type Reading = (Vec<V3>, Vec<[u32; 3]>);

/// A face on a surface that closes on itself whose outer bound ran against its sense, though the faces beside it in its
/// shell run along the bound's edges the other way: it is the side of the bound away from its inside (a sphere with one
/// hole), or its sense is wrong. The shell, once read, says which (`Reader::settle`).
struct Pending {
    /// How many vertices the mesh had when it was read.
    start: u32,
    /// Read as its sense says.
    away: Reading,
    /// Read inside its outer bound.
    inside: Reading,
    /// Facing along its surface's normal, as its sense says.
    out: bool,
    look: Look,
    /// The kind of surface, for a note.
    name: &'static str,
}

/// The records a B-spline curve or surface is read from (see `Reader::spline`).
struct Spline<'f> {
    /// Its degree (two for a surface), control points and the flags after them.
    own: &'f [P],
    /// Its multiplicities and knots, or the form that implies them.
    knots: Result<&'f [P], nurbs::Implied>,
    weights: Option<&'f [P]>,
}

// ---------------------------------------------------------------------------------------------------------------------
// Reading: products, shapes and colours

/// A STEP file read, and what could not be.
#[derive(Debug, Clone, Default)]
pub struct Read {
    pub scene: Scene,
    /// The file's length unit, when it is one Daedalus shows (millimetres, centimetres, metres, inches; feet as feet and inches).
    pub units: Option<Units>,
    /// What is in the file but was not read, with how many ("24 faces on CYLINDRICAL_SURFACE"); empty when all was.
    pub skipped: Vec<String>,
    /// What was put right or passed over on the way ("2 faces with no area").
    pub notes: Vec<String>,
}

/// The surfaces faces are read on, for a message.
const SURFACES_READ: &str = "planes, cylinders, cones, spheres, tori, surfaces of revolution and extrusion, B-spline and offset surfaces";

/// Reads a STEP file whole, as Daedalus opens it: refuses one with anything it cannot read (a curved face, say), naming what,
/// rather than open the model with parts of it missing. [`read`] takes what it can and lists the rest.
pub fn read_scene(bytes: &[u8]) -> Result<Scene, IoError> {
    let r = read(bytes)?;
    if !r.skipped.is_empty() {
        return Err(IoError::Unsupported(format!(
            "this STEP file has what Daedalus cannot read yet: {} (faces on {SURFACES_READ} so far)",
            r.skipped.join(", ")
        )));
    }
    Ok(r.scene)
}

/// Reads a STEP file: products as groups and components (the top one as the model itself), their faces, placements, colours
/// and units. Faces on surfaces not read (and curved faces that could not be made), and what else is not read, are listed in
/// [`Read::skipped`].
pub fn read(bytes: &[u8]) -> Result<Read, IoError> {
    let r = read_any(bytes)?;
    crate::finite_read(&r.scene)?;
    Ok(r)
}

fn read_any(bytes: &[u8]) -> Result<Read, IoError> {
    let file = parse(bytes).map_err(IoError::Parse)?;
    let index = Index::of(&file);
    let mut r = Reader::new(&file, &index);
    let mut scene = Scene::default();
    if index.pds.is_empty() {
        // no products: every shape representation's geometry, loose at the top
        let reps: Vec<u64> = file
            .ents
            .iter()
            .filter(|(id, _)| !index.mapped.contains(id))
            .filter(|(_, e)| matches!(e, Ent::One(n, _) if file.name(*n).ends_with("SHAPE_REPRESENTATION") && file.name(*n) != "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION"))
            .map(|(id, _)| *id)
            .collect();
        let mut b = Builder::default();
        for rep in reps {
            r.rep_items(rep, &mut b, 0);
        }
        scene.root = b.finish();
    } else {
        let children: HashSet<u64> = index.usages.iter().map(|u| u.2).collect();
        let roots: Vec<u64> = index.pds.iter().copied().filter(|pd| !children.contains(pd)).collect();
        // one product at the top is the model; several are each placed in it as they are
        let top = if roots.len() == 1 { Some(roots[0]) } else { None };
        let mut def_of: HashMap<u64, usize> = HashMap::new();
        for &pd in &index.pds {
            if Some(pd) != top {
                def_of.insert(pd, r.defs.len());
                let d = r.product(pd);
                r.defs.push(d);
            }
        }
        for &pd in &index.pds {
            let ctx = r.product_context(pd, &def_of);
            match def_of.get(&pd) {
                Some(&d) => r.defs[d].ctx = ctx,
                None => scene.root = ctx,
            }
        }
        if top.is_none() {
            for pd in roots {
                scene.root.instances.push(Instance { def: def_of[&pd], xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
            }
        }
    }
    scene.defs = std::mem::take(&mut r.defs);
    scene.layers.clone_from(&index.layers);
    scene.sync_layers();
    if let Some(d) = holds_itself(&scene) {
        return Err(IoError::Parse(format!("the assembly is a loop: {:?} holds itself", scene.defs[d].name)));
    }
    scene.check_placed().map_err(IoError::Parse)?;
    let lines = |m: &BTreeMap<String, usize>| m.iter().map(|(what, &n)| counted(n, what)).collect::<Vec<_>>();
    Ok(Read { units: r.first_scale.and_then(Scale::units), skipped: lines(&r.skipped), notes: lines(&r.notes), scene })
}

/// "2 faces on CYLINDRICAL_SURFACE", "1 face on ...": `what` starts with the plural of what is counted.
fn counted(n: usize, what: &str) -> String {
    if n != 1 {
        return format!("{n} {what}");
    }
    let (word, rest) = what.split_once(' ').unwrap_or((what, ""));
    let one = word.strip_suffix('s').unwrap_or(word);
    if rest.is_empty() {
        format!("1 {one}")
    } else {
        format!("1 {one} {rest}")
    }
}

/// A definition that holds itself, through the copies placed in it (only in a damaged file): one walk down from each
/// definition not yet walked, a definition met again while its own walk is still open being in a loop.
fn holds_itself(scene: &Scene) -> Option<usize> {
    let count = scene.defs.len();
    // 0: not walked yet, 1: its walk is open, 2: done
    let mut state = vec![0u8; count];
    for start in 0..count {
        if state[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        state[start] = 1;
        while let Some(&mut (d, ref mut next)) = stack.last_mut() {
            match scene.defs[d].ctx.instances.get(*next) {
                Some(i) => {
                    *next += 1;
                    match state.get(i.def) {
                        Some(1) => return Some(i.def),
                        Some(0) => {
                            state[i.def] = 1;
                            stack.push((i.def, 0));
                        }
                        _ => {}
                    }
                }
                None => {
                    state[d] = 2;
                    stack.pop();
                }
            }
        }
    }
    None
}

/// Who refers to whom, gathered in one pass over the file.
#[derive(Default)]
struct Index {
    /// Product definitions, in the file's order.
    pds: Vec<u64>,
    /// A product definition's or a usage's PRODUCT_DEFINITION_SHAPEs.
    shapes_of: HashMap<u64, Vec<u64>>,
    /// A PRODUCT_DEFINITION_SHAPE's representations (SHAPE_DEFINITION_REPRESENTATION).
    reps_of: HashMap<u64, Vec<u64>>,
    /// Representations one shape is made of (SHAPE_REPRESENTATION_RELATIONSHIPs with no transformation), both ways.
    linked: HashMap<u64, Vec<u64>>,
    /// Assembly usages: (the usage, the product holding, the product held), and by the product holding: (usage, held).
    usages: Vec<(u64, u64, u64)>,
    used_in: HashMap<u64, Vec<(u64, u64)>>,
    /// A usage's PRODUCT_DEFINITION_SHAPE -> the relationship placing it (CONTEXT_DEPENDENT_SHAPE_REPRESENTATION).
    placed_by: HashMap<u64, u64>,
    /// Styled items, and whether each over-rides another.
    styled: Vec<(u64, bool)>,
    /// Representations used by MAPPED_ITEMs (read through them, not on their own).
    mapped: HashSet<u64>,
    /// What is drawn smooth: the items of the "Soft edges" layer, and of another program's layer of edges alone made
    /// invisible (of them, edges become soft edges).
    soft: HashSet<u64>,
    /// The model's layers the file's other layers are (Layer0 first, always there), and the layer each item they list is on
    /// (the first one that lists it).
    layers: Vec<Layer>,
    layer_of: HashMap<u64, u16>,
}

impl Index {
    fn of(file: &File) -> Index {
        let mut x = Index::default();
        let mut assignments: Vec<(u64, &[P])> = Vec::new();
        let mut hidden: HashSet<u64> = HashSet::new();
        let link = |x: &mut Index, a: Option<u64>, b: Option<u64>| {
            if let (Some(a), Some(b)) = (a, b) {
                x.linked.entry(a).or_default().push(b);
                x.linked.entry(b).or_default().push(a);
            }
        };
        for (id, e) in &file.ents {
            let id = *id;
            match e {
                Ent::One(n, p) => match file.name(*n) {
                    "PRODUCT_DEFINITION" | "PRODUCT_DEFINITION_WITH_ASSOCIATED_DOCUMENTS" => x.pds.push(id),
                    "PRODUCT_DEFINITION_SHAPE" | "PROPERTY_DEFINITION" => {
                        if let Some(d) = at(p, 2) {
                            x.shapes_of.entry(d).or_default().push(id);
                        }
                    }
                    "SHAPE_DEFINITION_REPRESENTATION" => {
                        if let (Some(d), Some(r)) = (at(p, 0), at(p, 1)) {
                            x.reps_of.entry(d).or_default().push(r);
                        }
                    }
                    "SHAPE_REPRESENTATION_RELATIONSHIP" => link(&mut x, at(p, 2), at(p, 3)),
                    "NEXT_ASSEMBLY_USAGE_OCCURRENCE" | "ASSEMBLY_COMPONENT_USAGE" => {
                        if let (Some(a), Some(b)) = (at(p, 3), at(p, 4)) {
                            x.usages.push((id, a, b));
                            x.used_in.entry(a).or_default().push((id, b));
                        }
                    }
                    "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION" => {
                        if let (Some(rel), Some(shape)) = (at(p, 0), at(p, 1)) {
                            x.placed_by.insert(shape, rel);
                        }
                    }
                    "STYLED_ITEM" => x.styled.push((id, false)),
                    "OVER_RIDING_STYLED_ITEM" => x.styled.push((id, true)),
                    "REPRESENTATION_MAP" => {
                        if let Some(r) = at(p, 1) {
                            x.mapped.insert(r);
                        }
                    }
                    "PRESENTATION_LAYER_ASSIGNMENT" => assignments.push((id, p)),
                    "INVISIBILITY" => hidden.extend(ids(p, 0)),
                    _ => {}
                },
                Ent::Many(_) => {
                    if file.part(e, "PRODUCT_DEFINITION").is_some() {
                        x.pds.push(id);
                    }
                    // a shape made of others; with a transformation it is an assembly placement instead
                    if file.part(e, "SHAPE_REPRESENTATION_RELATIONSHIP").is_some()
                        && file.part(e, "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION").is_none()
                    {
                        if let Some(p) = file.part(e, "REPRESENTATION_RELATIONSHIP") {
                            link(&mut x, at(p, 2), at(p, 3));
                        }
                    }
                }
            }
        }
        x.layers = vec![Layer::new(LAYER0, true, 0)];
        let edge = |i: &u64| matches!(file.simple(*i), Some(("EDGE_CURVE" | "EDGE" | "ORIENTED_EDGE" | "SUBEDGE", _)));
        for (id, p) in assignments {
            let items: Vec<u64> = ids(p, 2).collect();
            let words: Vec<&str> = text(p, 1).split_whitespace().collect();
            let ours = words.iter().take(2).copied().eq(OUR_LAYER.split(' '));
            let off = hidden.contains(&id);
            let name = text(p, 0).trim();
            // the soft edges, and edges another program hides by a layer of their own: not drawn, so drawn smooth
            if !ours && (name.eq_ignore_ascii_case(SOFT_LAYER) || (off && items.iter().all(edge))) {
                x.soft.extend(items);
                continue;
            }
            // one layer of the model for each name (as Daedalus names them: in any case the same), a nameless one named
            // after its place
            let name = if name.is_empty() { format!("Layer {}", x.layers.len()) } else { name.to_string() };
            let n = match x.layers.iter().position(|l| l.name.eq_ignore_ascii_case(&name)) {
                Some(n) => n,
                // past the most layers a model can have: what is on the rest stays on Layer0
                None if x.layers.len() > u16::MAX as usize => continue,
                None => {
                    x.layers.push(Layer::new(name, true, x.layers.len()));
                    x.layers.len() - 1
                }
            };
            let rgb: Option<Vec<u8>> = words.get(2..5).and_then(|c| c.iter().map(|w| w.parse().ok()).collect());
            if let (true, Some(&[r, g, b])) = (ours, rgb.as_deref()) {
                x.layers[n].color = [r, g, b];
            }
            if off {
                x.layers[n].visible = false;
            }
            for i in items {
                x.layer_of.entry(i).or_insert(n as u16);
            }
        }
        x
    }
}

/// An edge read: its first and last vertex and those along it between; or what kind of curve could not be read (None: an
/// edge with nothing to read).
type EdgeRead = Result<(u32, u32, Vec<u32>), Option<String>>;

/// One context's geometry as it is read.
#[derive(Default)]
struct Builder {
    mesh: Mesh,
    instances: Vec<Instance>,
    /// CARTESIAN_POINT -> vertex
    points: HashMap<u64, u32>,
    edges: HashMap<u64, EdgeRead>,
    /// Soft edges already marked (two faces share each).
    soft_done: HashSet<u64>,
    /// The layer of each edge and loose line not on Layer0, by its ends (low, high): the first one found.
    edge_layers: BTreeMap<(u32, u32), u16>,
}

impl Builder {
    /// Puts the segments of `run` (an edge or a curve, vertex after vertex) on `layer`, those not on one already.
    fn layer_run(&mut self, run: &[u32], layer: u16) {
        if layer != 0 {
            for w in run.windows(2).filter(|w| w[0] != w[1]) {
                self.edge_layers.entry((w[0].min(w[1]), w[0].max(w[1]))).or_insert(layer);
            }
        }
    }

    /// Triangles of a curved face, facing along its surface's normal when `out` (against it when not), every edge two of
    /// them share soft so they shade smooth, painted and on a layer as `look` says.
    fn put_triangles(&mut self, tris: Vec<[u32; 3]>, out: bool, look: Look) {
        let mut shared: HashMap<(u32, u32), usize> = HashMap::new();
        for t in &tris {
            for k in 0..3 {
                let (x, y) = (t[k], t[(k + 1) % 3]);
                *shared.entry((x.min(y), x.max(y))).or_default() += 1;
            }
        }
        for t in tris {
            let n = self.mesh.faces.len();
            self.mesh.add_face(if out { vec![t[0], t[1], t[2]] } else { vec![t[0], t[2], t[1]] });
            if let Some(c) = look.colour {
                self.mesh.set_color(n, Some(Paint::from(c)));
            }
            self.mesh.set_layer(n, look.layer);
        }
        let mut inner: Vec<[u32; 2]> = shared.into_iter().filter(|(_, n)| *n >= 2).map(|((x, y), _)| [x, y]).collect();
        inner.sort_unstable();
        self.mesh.seams.extend(inner);
    }

    /// A reading of a curved face kept out of the mesh (see `Pending`): its vertices added, its triangles put in.
    fn put_reading(&mut self, start: u32, (added, tris): &Reading, out: bool, look: Look) {
        let base = self.mesh.positions.len() as u32;
        self.mesh.positions.extend_from_slice(added);
        let tris = tris.iter().map(|t| t.map(|v| if v >= start { v - start + base } else { v })).collect();
        self.put_triangles(tris, out, look);
    }

    /// The geometry read, as a context.
    fn finish(mut self) -> Context {
        self.mesh.edge_layers = self.edge_layers.into_iter().map(|((a, b), l)| ([a, b], l)).collect();
        Context { mesh: self.mesh, instances: self.instances }
    }
}

/// What a face or a curve takes from the items round it: a colour, the layer it is on, and the layer its edges go on when
/// they are on none of their own: that of a solid, shell or representation on a layer, which holds its edges too (a face on
/// a layer by itself has only itself on it, as Daedalus keeps faces and edges on layers apart).
#[derive(Debug, Clone, Copy, Default)]
struct Look {
    colour: Option<[u8; 3]>,
    layer: u16,
    edges: u16,
}

struct Reader<'f> {
    f: &'f File,
    index: &'f Index,
    /// Styled items' colours, by what they style (a face, a shell, a solid).
    colour: HashMap<u64, [u8; 3]>,
    /// Representation context -> its length unit.
    scales: HashMap<u64, Scale>,
    first_scale: Option<Scale>,
    reps: HashMap<u64, Vec<u64>>,
    defs: Vec<Definition>,
    /// Mapped representations' definitions.
    of_rep: HashMap<u64, usize>,
    building: Vec<u64>,
    skipped: BTreeMap<String, usize>,
    notes: BTreeMap<String, usize>,
    /// The edges of the shell being read: each with the faces that run along it, and whether along its curve (as each face
    /// is used, turned where it is used turned).
    uses: HashMap<u64, Vec<(u64, bool)>>,
    /// The faces of the shell being read that wait for it to settle their sense.
    pending: Vec<Pending>,
}

/// The volume the faces from `first` on hold when they close (each edge run along once each way): positive when they face
/// out of it.
fn closed_volume(m: &Mesh, first: usize) -> Option<f64> {
    let mut runs: HashMap<(u32, u32), i32> = HashMap::new();
    let mut held = 0.0;
    for f in first..m.faces.len() {
        for r in m.loops(f) {
            for i in 0..r.len() {
                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                if a != b {
                    *runs.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
                }
            }
            let p = |i: usize| m.positions[r[i] as usize];
            held += (1..r.len().saturating_sub(1)).map(|i| dot(p(0), cross(p(i), p(i + 1)))).sum::<f64>() / 6.0;
        }
    }
    runs.values().all(|&n| n == 0).then_some(held)
}

/// A transform from axes: x, y and z its columns, `o` where its origin lands.
fn frame(x: V3, y: V3, z: V3, o: V3) -> Xform {
    Xform([[x[0], y[0], z[0], o[0]], [x[1], y[1], z[1], o[1]], [x[2], y[2], z[2], o[2]]])
}

impl<'f> Reader<'f> {
    fn new(f: &'f File, index: &'f Index) -> Reader<'f> {
        let mut r = Reader {
            f,
            index,
            colour: HashMap::new(),
            scales: HashMap::new(),
            first_scale: None,
            reps: HashMap::new(),
            defs: Vec::new(),
            of_rep: HashMap::new(),
            building: Vec::new(),
            skipped: BTreeMap::new(),
            notes: BTreeMap::new(),
            uses: HashMap::new(),
            pending: Vec::new(),
        };
        // plain styles first, so an over-riding one wins
        let mut styled = index.styled.clone();
        styled.sort_by_key(|&(_, over)| over);
        for (s, _) in styled {
            if let Some((_, p)) = f.simple(s) {
                if let (Some(item), Some(c)) = (at(p, 2), r.style_colour(p)) {
                    r.colour.insert(item, c);
                }
            }
        }
        r
    }

    fn skip(&mut self, what: String) {
        *self.skipped.entry(what).or_default() += 1;
    }

    fn note(&mut self, what: &str) {
        *self.notes.entry(what.to_string()).or_default() += 1;
    }

    /// The layer an item is on, if a layer lists it.
    fn layer(&self, id: u64) -> Option<u16> {
        self.index.layer_of.get(&id).copied()
    }

    /// What item `id` takes from `around`, with its own colour and layer where it has them; `whole`: an item that holds its
    /// edges (see [`Look`]).
    fn look(&self, id: u64, around: Look, whole: bool) -> Look {
        let layer = self.layer(id);
        Look {
            colour: self.colour.get(&id).copied().or(around.colour),
            layer: layer.unwrap_or(around.layer),
            edges: if whole { layer.unwrap_or(around.edges) } else { around.edges },
        }
    }

    /// A STYLED_ITEM's surface colour: through its presentation styles to a COLOUR_RGB or a pre-defined colour.
    fn style_colour(&self, p: &[P]) -> Option<[u8; 3]> {
        let f = self.f;
        for psa in ids(p, 1) {
            // PRESENTATION_STYLE_ASSIGNMENT(styles), or PRESENTATION_STYLE_BY_CONTEXT(styles, context)
            let Some((_, q)) = f.simple(psa) else { continue };
            for style in ids(q, 0) {
                let side = match f.simple(style) {
                    Some(("SURFACE_STYLE_USAGE", s)) => at(s, 1),
                    Some(("SURFACE_SIDE_STYLE", _)) => Some(style),
                    _ => None,
                };
                let Some(("SURFACE_SIDE_STYLE", s)) = side.and_then(|id| f.simple(id)) else { continue };
                for element in ids(s, 1) {
                    let colour = match f.simple(element) {
                        Some(("SURFACE_STYLE_FILL_AREA", e)) => at(e, 0).and_then(|a| f.simple(a)).and_then(|(_, area)| {
                            ids(area, 1).find_map(|fill| f.rec(fill, "FILL_AREA_STYLE_COLOUR").and_then(|c| at(c, 1)))
                        }),
                        Some(("SURFACE_STYLE_RENDERING" | "SURFACE_STYLE_RENDERING_WITH_PROPERTIES", e)) => at(e, 1),
                        _ => None,
                    };
                    if let Some(c) = colour.and_then(|c| self.rgb(c)) {
                        return Some(c);
                    }
                }
            }
        }
        None
    }

    fn rgb(&self, c: u64) -> Option<[u8; 3]> {
        let to = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(p) = self.f.rec(c, "COLOUR_RGB") {
            return Some([to(num(p.get(1))?), to(num(p.get(2))?), to(num(p.get(3))?)]);
        }
        let p = self.f.rec(c, "DRAUGHTING_PRE_DEFINED_COLOUR")?;
        Some(match text(p, 0) {
            "red" => [255, 0, 0],
            "green" => [0, 255, 0],
            "blue" => [0, 0, 255],
            "yellow" => [255, 255, 0],
            "magenta" => [255, 0, 255],
            "cyan" => [0, 255, 255],
            "black" => [0, 0, 0],
            "white" => [255, 255, 255],
            _ => return None,
        })
    }

    /// The length unit of a representation, from its context (millimetres when the file gives none).
    fn rep_scale(&mut self, rep: u64) -> Scale {
        let ctx = self.rep_params(rep).and_then(|p| at(p, 2));
        let Some(ctx) = ctx else { return Scale::MM };
        if let Some(&s) = self.scales.get(&ctx) {
            return s;
        }
        let f = self.f;
        let units = f.rec(ctx, "GLOBAL_UNIT_ASSIGNED_CONTEXT");
        let found = units.and_then(|p| ids(p, 0).find_map(|u| self.length_unit(u, 0)));
        let mut s = found.unwrap_or_else(|| {
            self.note("representations with no length unit (millimetres taken)");
            Scale::MM
        });
        // angles in radians unless the context names another plane angle unit (degrees, say)
        s.angle = units.and_then(|p| ids(p, 0).find_map(|u| self.angle_unit(u, 0))).unwrap_or(1.0);
        self.first_scale.get_or_insert(s);
        self.scales.insert(ctx, s);
        s
    }

    fn length_unit(&self, u: u64, depth: usize) -> Option<Scale> {
        let f = self.f;
        if depth > 8 {
            return None;
        }
        if let Some(p) = f.rec(u, "SI_UNIT") {
            if enumeration(p, 1) != Some("METRE") {
                return None;
            }
            let (mul, div) = match enumeration(p, 0) {
                Some("MILLI") => (1.0, 1e3),
                Some("CENTI") => (1.0, 1e2),
                Some("DECI") => (1.0, 1e1),
                Some("MICRO") => (1.0, 1e6),
                Some("NANO") => (1.0, 1e9),
                Some("DECA") => (1e1, 1.0),
                Some("HECTO") => (1e2, 1.0),
                Some("KILO") => (1e3, 1.0),
                _ => (1.0, 1.0),
            };
            return Some(Scale { mul, div, angle: 1.0 });
        }
        let p = f.rec(u, "CONVERSION_BASED_UNIT")?;
        // an inch or a foot, say; angles are converted units too
        f.rec(u, "LENGTH_UNIT")?;
        let measure = at(p, 1)?;
        let q = f.simple(measure).map(|(_, q)| q).or_else(|| f.rec(measure, "MEASURE_WITH_UNIT"))?;
        let value = num(q.first())?;
        let base = self.length_unit(at(q, 1)?, depth + 1)?;
        Some(Scale { mul: value * base.mul, div: base.div, angle: 1.0 })
    }

    /// Radians in a plane angle unit: a radian, or a unit converted from one (a degree), as a context names it.
    fn angle_unit(&self, u: u64, depth: usize) -> Option<f64> {
        let f = self.f;
        if depth > 8 {
            return None;
        }
        f.rec(u, "PLANE_ANGLE_UNIT")?;
        if let Some(p) = f.rec(u, "SI_UNIT") {
            return (enumeration(p, 1) == Some("RADIAN") && enumeration(p, 0).is_none()).then_some(1.0);
        }
        let p = f.rec(u, "CONVERSION_BASED_UNIT")?;
        let measure = at(p, 1)?;
        let q = f.simple(measure).map(|(_, q)| q).or_else(|| f.rec(measure, "MEASURE_WITH_UNIT"))?;
        let value = num(q.first())?;
        let base = self.angle_unit(at(q, 1)?, depth + 1)?;
        let k = value * base;
        (k.is_finite() && k > 0.0).then_some(k)
    }

    /// A representation's name, items and context.
    fn rep_params(&self, rep: u64) -> Option<&'f [P]> {
        let f = self.f;
        f.simple(rep).map(|(_, p)| p).or_else(|| f.rec(rep, "REPRESENTATION"))
    }

    /// The representations a product definition's shape is made of: those it names and those linked to them.
    fn reps(&mut self, pd: u64) -> Vec<u64> {
        if let Some(r) = self.reps.get(&pd) {
            return r.clone();
        }
        let x = self.index;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut queue: VecDeque<u64> =
            x.shapes_of.get(&pd).into_iter().flatten().flat_map(|s| x.reps_of.get(s).into_iter().flatten()).copied().collect();
        while let Some(r) = queue.pop_front() {
            if !seen.insert(r) {
                continue;
            }
            out.push(r);
            queue.extend(x.linked.get(&r).into_iter().flatten().copied());
        }
        self.reps.insert(pd, out.clone());
        out
    }

    /// A product definition's PRODUCT as a definition: its name (its id when it has none) and, if Daedalus wrote it, what it was.
    fn product(&self, pd: u64) -> Definition {
        let f = self.f;
        let product = f
            .rec(pd, "PRODUCT_DEFINITION")
            .and_then(|p| at(p, 2))
            .and_then(|formation| f.simple(formation))
            .and_then(|(_, q)| at(q, 2))
            .and_then(|p| f.rec(p, "PRODUCT"));
        let (id, name, description) = product.map(|p| (text(p, 0), text(p, 1), text(p, 2))).unwrap_or(("", "", ""));
        let words: Vec<&str> = description.split_whitespace().collect();
        let ours = words.first() == Some(&"Daedalus");
        Definition {
            name: if name.is_empty() && !ours { id.to_string() } else { name.to_string() },
            component: !(ours && words.get(1) == Some(&"group")),
            glue: ours && words.contains(&"glue"),
            cut: ours && words.contains(&"cut"),
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context::default(),
        }
    }

    /// A product's own faces and the products placed in it.
    fn product_context(&mut self, pd: u64, def_of: &HashMap<u64, usize>) -> Context {
        let mut b = Builder::default();
        let reps = self.reps(pd);
        // a shape given only as a tessellation (AP242) is not read; beside an exact one it is a copy of it
        let (tessellated, exact): (Vec<u64>, Vec<u64>) = reps.into_iter().partition(|&r| self.f.type_name(r).contains("TESSELLATED"));
        for &rep in &exact {
            self.rep_items(rep, &mut b, 0);
        }
        if b.mesh.faces.is_empty() && b.instances.is_empty() && !tessellated.is_empty() {
            for &r in &tessellated {
                let t = self.f.type_name(r);
                self.skip(format!("shapes of type {t}"));
            }
        }
        let x = self.index;
        for &(usage, held) in x.used_in.get(&pd).into_iter().flatten() {
            let Some(&def) = def_of.get(&held) else { continue };
            let (xf, at) = self.usage_placement(usage, held).unwrap_or_else(|| {
                self.note("parts with no placement given (put at the origin)");
                (Xform::IDENTITY, None)
            });
            // the copy's layer: the usage's, or that of the axes it is placed at
            let layer = self.layer(usage).or_else(|| at.and_then(|a| self.layer(a))).unwrap_or(0);
            b.instances.push(Instance { def, xf, hidden: false, layer, paint: None, id: 0 });
        }
        b.finish()
    }

    /// Where a usage places the part it uses, in the coordinates of the one holding it, and the axes it is placed at there
    /// when an ITEM_DEFINED_TRANSFORMATION names them (that copy's own, in the shape holding it).
    fn usage_placement(&mut self, usage: u64, held: u64) -> Option<(Xform, Option<u64>)> {
        let f = self.f;
        let x = self.index;
        let relation = x.shapes_of.get(&usage)?.iter().find_map(|s| x.placed_by.get(s).copied())?;
        let rel = f.rec(relation, "REPRESENTATION_RELATIONSHIP")?;
        let (r1, r2) = (at(rel, 2)?, at(rel, 3)?);
        let op = f.rec(relation, "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION").and_then(|p| at(p, 0))?;
        let (s1, s2) = (self.rep_scale(r1), self.rep_scale(r2));
        let (t, items) = match f.rec(op, "ITEM_DEFINED_TRANSFORMATION") {
            Some(p) => {
                let (i1, i2) = (at(p, 2)?, at(p, 3)?);
                let (a1, a2) = (self.axes(i1, s1), self.axes(i2, s2));
                (a2.after(&a1.inverse()?), Some((i1, i2)))
            }
            None => (self.operator(op, s2)?, None),
        };
        // the part's own shape first, the holder's second; some programs write them the other way round
        let own = self.reps(held);
        if !own.contains(&r1) && own.contains(&r2) {
            Some((t.inverse()?, items.map(|i| i.0)))
        } else {
            Some((t, items.map(|i| i.1)))
        }
    }

    /// An AXIS2_PLACEMENT_3D (or 2D) as the transform from its axes to the coordinates it is given in.
    fn axes(&self, id: u64, scale: Scale) -> Xform {
        let f = self.f;
        let Some((_, p)) = f.simple(id) else { return Xform::IDENTITY };
        let o = at(p, 1).and_then(|c| self.point(c)).map(|c| c.map(|v| scale.metres(v))).unwrap_or([0.0; 3]);
        let (z, x) = match f.simple(id) {
            Some(("AXIS2_PLACEMENT_3D", _)) => {
                (at(p, 2).and_then(|d| self.direction(d)).unwrap_or(Z), at(p, 3).and_then(|d| self.direction(d)))
            }
            _ => (Z, at(p, 2).and_then(|d| self.direction(d))),
        };
        let x = x.unwrap_or(if z[0].abs() > 1.0 - 1e-12 { [0.0, 1.0, 0.0] } else { X });
        let x = across(x, z);
        frame(x, cross(z, x), z, o)
    }

    /// A CARTESIAN_TRANSFORMATION_OPERATOR_3D: axes (which may be mirrored), an origin and a scale.
    fn operator(&self, id: u64, scale: Scale) -> Option<Xform> {
        let f = self.f;
        let p = f.rec(id, "CARTESIAN_TRANSFORMATION_OPERATOR_3D").or_else(|| f.rec(id, "CARTESIAN_TRANSFORMATION_OPERATOR"))?;
        // axis1, axis2, local_origin, scale, axis3, found by the origin among them (writers differ in the names before)
        let k = (0..p.len()).find(|&i| at(p, i).is_some_and(|c| f.rec(c, "CARTESIAN_POINT").is_some()))?;
        let dir = |i: Option<usize>| i.and_then(|i| at(p, i)).and_then(|d| self.direction(d));
        let o = self.point(at(p, k)?)?.map(|v| scale.metres(v));
        let s = num(p.get(k + 1)).unwrap_or(1.0);
        let z = dir(Some(k + 2)).unwrap_or(Z);
        let x = across(dir(k.checked_sub(2)).unwrap_or(if z[0].abs() > 1.0 - 1e-12 { [0.0, 1.0, 0.0] } else { X }), z);
        let y = match dir(k.checked_sub(1)) {
            Some(a2) => unit(sub(sub(a2, times(z, dot(a2, z))), times(x, dot(a2, x)))).unwrap_or(cross(z, x)),
            None => cross(z, x),
        };
        Some(frame(times(x, s), times(y, s), times(z, s), o))
    }

    fn point(&self, id: u64) -> Option<V3> {
        let p = self.f.rec(id, "CARTESIAN_POINT")?;
        let c = list(p, 1);
        let v = |i: usize| num(c.get(i));
        Some([v(0)?, v(1)?, v(2).unwrap_or(0.0)])
    }

    fn direction(&self, id: u64) -> Option<V3> {
        let p = self.f.rec(id, "DIRECTION")?;
        let c = list(p, 1);
        let v = |i: usize| num(c.get(i));
        unit([v(0)?, v(1)?, v(2).unwrap_or(0.0)])
    }

    /// A representation's items into `b`.
    fn rep_items(&mut self, rep: u64, b: &mut Builder, depth: usize) {
        let Some(p) = self.rep_params(rep) else { return };
        let scale = self.rep_scale(rep);
        let look = self.look(rep, Look::default(), true);
        for item in ids(p, 1) {
            self.item(item, scale, b, look, depth);
        }
    }

    fn item(&mut self, id: u64, scale: Scale, b: &mut Builder, look: Look, depth: usize) {
        let f = self.f;
        let look = self.look(id, look, true);
        let Some((kind, p)) = f.simple(id) else {
            let t = f.type_name(id);
            self.skip(format!("items of type {t}"));
            return;
        };
        match kind {
            "MANIFOLD_SOLID_BREP" | "FACETED_BREP" => {
                if let Some(s) = at(p, 1) {
                    self.shell(s, false, scale, b, look, 0);
                }
            }
            "BREP_WITH_VOIDS" => {
                for s in at(p, 1).into_iter().chain(ids(p, 2)) {
                    self.shell(s, false, scale, b, look, 0);
                }
            }
            "SHELL_BASED_SURFACE_MODEL" | "FACE_BASED_SURFACE_MODEL" => {
                for s in ids(p, 1) {
                    self.shell(s, false, scale, b, look, 0);
                }
            }
            "MAPPED_ITEM" => self.mapped(p, scale, b, depth, look.layer),
            // wireframe: loose lines, each curve's on its layer
            "GEOMETRIC_CURVE_SET" | "GEOMETRIC_SET" => {
                for c in ids(p, 1) {
                    let from = b.mesh.lines.len();
                    self.wire(c, scale, b);
                    let layer = self.look(c, look, true).layer;
                    for k in from..b.mesh.lines.len() {
                        let line = b.mesh.lines[k];
                        b.layer_run(&line, layer);
                    }
                }
            }
            // placements and points: nothing to draw
            "AXIS2_PLACEMENT_3D" | "AXIS2_PLACEMENT_2D" | "CARTESIAN_POINT" | "DIRECTION" => {}
            other => self.skip(format!("items of type {other}")),
        }
    }

    /// One curve of a wireframe as loose lines: a polyline's segments (a B-spline of degree 1 is one), a line trimmed at both
    /// ends, a circle or ellipse whole or trimmed at two points, and any other curve with two ends (a B-spline of a higher
    /// degree, rational too; a part of a curve trimmed by its parameters) in segments, as an edge along it is drawn. A point
    /// is passed over.
    fn wire(&mut self, c: u64, scale: Scale, b: &mut Builder) {
        let f = self.f;
        let chain = |b: &mut Builder, run: &[u32]| b.mesh.lines.extend(run.windows(2).filter(|w| w[0] != w[1]).map(|w| [w[0], w[1]]));
        let poly = |r: &mut Self, corners: &[u64], b: &mut Builder| {
            let run: Vec<u32> = corners.iter().filter_map(|&cp| r.vertex_at(cp, scale, b)).collect();
            chain(b, &run);
        };
        match f.simple(c) {
            Some(("POLYLINE", p)) => return poly(self, &ids(p, 1).collect::<Vec<u64>>(), b),
            Some(("B_SPLINE_CURVE_WITH_KNOTS" | "B_SPLINE_CURVE", p)) if num(p.get(1)) == Some(1.0) => {
                return poly(self, &ids(p, 2).collect::<Vec<u64>>(), b)
            }
            Some(("CARTESIAN_POINT", _)) => return,
            Some(("CIRCLE" | "ELLIPSE", p)) => {
                let Some(position) = at(p, 1) else { return };
                let r1 = num(p.get(2)).unwrap_or(0.0);
                let r2 = if f.simple(c).is_some_and(|(k, _)| k == "ELLIPSE") { num(p.get(3)).unwrap_or(0.0) } else { r1 };
                let ax = self.axes(position, scale);
                let start = plus(ax.origin(), times(column(&ax, 0), scale.metres(r1)));
                let first = b.mesh.add_vertex(start);
                let along = self.arc(position, r1, r2, true, start, start, true, scale, b);
                let run: Vec<u32> = std::iter::once(first).chain(along).chain(std::iter::once(first)).collect();
                return chain(b, &run);
            }
            Some(("TRIMMED_CURVE", p)) => {
                // TRIMMED_CURVE(name, basis, trim_1, trim_2, sense_agreement, master): a trim is a point, a parameter, or both
                let point = |trim: &[P]| {
                    trim.iter().find_map(|t| if let P::Ref(id) = t { f.rec(*id, "CARTESIAN_POINT").map(|_| *id) } else { None })
                };
                let parameter = |trim: &[P]| {
                    trim.iter().find_map(|t| {
                        if let P::Typed(name, v) = t {
                            (name == "PARAMETER_VALUE").then(|| num(Some(v))).flatten()
                        } else {
                            None
                        }
                    })
                };
                let (t1, t2) = (list(p, 2), list(p, 3));
                let basis = at(p, 1).and_then(|id| f.simple(id).map(|(k, q)| (id, k, q)));
                match basis {
                    Some((_, "LINE", q)) => {
                        // LINE(name, pnt, VECTOR(name, orientation, magnitude))
                        let origin = at(q, 1).and_then(|cp| self.point(cp));
                        let vector = at(q, 2)
                            .and_then(|v| f.simple(v))
                            .and_then(|(_, v)| Some((at(v, 1).and_then(|d| self.direction(d))?, num(v.get(2))?)));
                        let end = |r: &mut Self, trim: &[P], b: &mut Builder| match (point(trim), parameter(trim), origin, vector) {
                            (Some(cp), _, _, _) => r.vertex_at(cp, scale, b),
                            (None, Some(t), Some(o), Some((d, m))) => {
                                Some(b.mesh.add_vertex(plus(o, times(d, t * m)).map(|x| scale.metres(x))))
                            }
                            _ => None,
                        };
                        if let (Some(a), Some(z)) = (end(self, t1, b), end(self, t2, b)) {
                            return chain(b, &[a, z]);
                        }
                    }
                    Some((id, "CIRCLE" | "ELLIPSE", q)) => {
                        if let (Some(a), Some(z), Some(position)) = (point(t1), point(t2), at(q, 1)) {
                            let r1 = num(q.get(2)).unwrap_or(0.0);
                            let r2 = if f.simple(id).is_some_and(|(k, _)| k == "ELLIPSE") { num(q.get(3)).unwrap_or(0.0) } else { r1 };
                            if let (Some(va), Some(vz)) = (self.vertex_at(a, scale, b), self.vertex_at(z, scale, b)) {
                                let (pa, pz) = (b.mesh.positions[va as usize], b.mesh.positions[vz as usize]);
                                let along = self.arc(position, r1, r2, flag(p, 4).unwrap_or(true), pa, pz, va == vz, scale, b);
                                let run: Vec<u32> = std::iter::once(va).chain(along).chain(std::iter::once(vz)).collect();
                                return chain(b, &run);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if let Some((pts, closed)) = self.curve(c, scale, 0).and_then(|curve| curve.run()) {
            // its ends at the points the file has there, so that curves meeting at one join there
            let named = self.end_points(c, 0);
            let tol = 1e-9 * curved::spread(&pts);
            let last = pts.len() - 1;
            let mut run = Vec::with_capacity(pts.len() + 1);
            for (i, p) in pts.into_iter().enumerate() {
                let at_point = |cp: &u64| self.point(*cp).is_some_and(|q| length(sub(q.map(|x| scale.metres(x)), p)) <= tol);
                let cp = (i == 0 || (i == last && !closed)).then(|| named.iter().copied().find(at_point)).flatten();
                run.push(match cp.and_then(|cp| self.vertex_at(cp, scale, b)) {
                    Some(v) => v,
                    None => b.mesh.add_vertex(p),
                });
            }
            if closed {
                run.push(run[0]);
            }
            return chain(b, &run);
        }
        let t = match f.simple(c) {
            Some(("TRIMMED_CURVE", p)) => format!("TRIMMED_CURVE of {}", at(p, 1).map(|id| f.type_name(id)).unwrap_or_default()),
            _ => f.type_name(c),
        };
        self.skip(format!("wireframe curves of type {t}"));
    }

    /// The CARTESIAN_POINTs a curve may start or end at: a B-spline's first and last control points, a trimmed curve's
    /// trim points and those of the curve it trims, those of a surface curve's curve.
    fn end_points(&self, c: u64, depth: usize) -> Vec<u64> {
        let f = self.f;
        if depth > 8 {
            return Vec::new();
        }
        if let Some(s) = self.spline(c, "CURVE", 5) {
            let pts: Vec<u64> = ids(s.own, 1).collect();
            return pts.first().into_iter().chain(pts.last()).copied().collect();
        }
        match f.simple(c) {
            Some(("TRIMMED_CURVE", p)) => {
                let trims = list(p, 2).iter().chain(list(p, 3));
                let points = trims.filter_map(|t| if let P::Ref(id) = t { f.rec(*id, "CARTESIAN_POINT").map(|_| *id) } else { None });
                let mut out: Vec<u64> = points.collect();
                out.extend(at(p, 1).map(|basis| self.end_points(basis, depth + 1)).unwrap_or_default());
                out
            }
            Some(("SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE", p)) => {
                at(p, 1).map(|basis| self.end_points(basis, depth + 1)).unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    /// A MAPPED_ITEM: a copy of another representation, placed, on `layer`; that representation becomes a component, read
    /// once.
    fn mapped(&mut self, p: &[P], scale: Scale, b: &mut Builder, depth: usize, layer: u16) {
        let f = self.f;
        let Some(q) = at(p, 1).and_then(|m| f.rec(m, "REPRESENTATION_MAP")) else { return };
        let (Some(origin), Some(rep)) = (at(q, 0), at(q, 1)) else { return };
        let rep_scale = self.rep_scale(rep);
        let def = match self.of_rep.get(&rep) {
            Some(&d) => d,
            None => {
                if depth > 32 || self.building.contains(&rep) {
                    self.note("items mapped into themselves (left out)");
                    return;
                }
                let name = self.rep_params(rep).map(|p| text(p, 0)).filter(|n| !n.is_empty()).unwrap_or("Mapped item").to_string();
                let d = self.defs.len();
                self.defs.push(Definition {
                    name,
                    component: true,
                    glue: false,
                    cut: false,
                    attributes: Vec::new(),
                    part: None,
                    sections: Vec::new(),
                    ctx: Context::default(),
                });
                self.of_rep.insert(rep, d);
                self.building.push(rep);
                let mut inner = Builder::default();
                self.rep_items(rep, &mut inner, depth + 1);
                self.building.pop();
                self.defs[d].ctx = inner.finish();
                d
            }
        };
        let from = self.axes(origin, rep_scale);
        let to = match at(p, 2) {
            Some(t) if f.rec(t, "AXIS2_PLACEMENT_3D").is_some() => self.axes(t, scale),
            Some(t) => self.operator(t, scale).unwrap_or(Xform::IDENTITY),
            None => Xform::IDENTITY,
        };
        let xf = match from.inverse() {
            Some(inv) => to.after(&inv),
            None => to,
        };
        b.instances.push(Instance { def, xf, hidden: false, layer, paint: None, id: 0 });
    }

    /// A shell's faces (`flip`: used the other way round, as an inner void or an oriented shell may be).
    fn shell(&mut self, id: u64, flip: bool, scale: Scale, b: &mut Builder, look: Look, depth: usize) {
        let f = self.f;
        let look = self.look(id, look, true);
        match f.simple(id) {
            Some(("CLOSED_SHELL" | "OPEN_SHELL" | "CONNECTED_FACE_SET", p)) => {
                let mut uses: HashMap<u64, Vec<(u64, bool)>> = HashMap::new();
                for face in ids(p, 1) {
                    let (face, turned) = self.face_used(face, flip);
                    let bounds = f.simple(face).map(|(_, q)| list(q, 1)).unwrap_or_default();
                    for bound in bounds.iter().filter_map(|x| if let P::Ref(id) = x { Some(*id) } else { None }) {
                        for (edge, along) in self.bound_edges(bound, turned) {
                            uses.entry(edge).or_default().push((face, along));
                        }
                    }
                }
                let before = std::mem::replace(&mut self.uses, uses);
                let waiting = std::mem::take(&mut self.pending);
                let first = b.mesh.faces.len();
                for face in ids(p, 1) {
                    self.face(face, flip, scale, b, look, 0);
                }
                self.uses = before;
                let pending = std::mem::replace(&mut self.pending, waiting);
                if !pending.is_empty() {
                    self.settle(pending, flip, first, b);
                }
            }
            Some(("ORIENTED_CLOSED_SHELL" | "ORIENTED_OPEN_SHELL", p)) if depth < 8 => {
                if let Some(e) = at(p, 2) {
                    let along = flag(p, 3).unwrap_or(true);
                    self.shell(e, flip != !along, scale, b, look, depth + 1);
                }
            }
            _ => {
                let t = f.type_name(id);
                self.skip(format!("shells of type {t}"));
            }
        }
    }

    /// The face an entry of a shell is (past ORIENTED_FACEs), and whether it is used turned.
    fn face_used(&self, id: u64, flip: bool) -> (u64, bool) {
        let (mut id, mut flip) = (id, flip);
        for _ in 0..8 {
            let Some(("ORIENTED_FACE", p)) = self.f.simple(id) else { break };
            let Some(e) = at(p, 2) else { break };
            flip ^= !flag(p, 3).unwrap_or(true);
            id = e;
        }
        (id, flip)
    }

    /// The edges a face's bound runs along, each with whether the face runs along its curve (`flip`: the face is used
    /// turned, which turns its loops).
    fn bound_edges(&self, bound: u64, flip: bool) -> Vec<(u64, bool)> {
        let f = self.f;
        let Some((_, p)) = f.simple(bound) else { return Vec::new() };
        let turned = flip == flag(p, 2).unwrap_or(true);
        let Some(("EDGE_LOOP", lp)) = at(p, 1).and_then(|lp| f.simple(lp)) else { return Vec::new() };
        ids(lp, 1).filter_map(|oe| self.oriented_edge(oe, 0).ok()).map(|(e, along)| (e, along != turned)).collect()
    }

    fn face(&mut self, id: u64, flip: bool, scale: Scale, b: &mut Builder, look: Look, depth: usize) {
        let f = self.f;
        let look = self.look(id, look, false);
        match f.simple(id) {
            Some(("ORIENTED_FACE", p)) if depth < 8 => {
                if let Some(e) = at(p, 2) {
                    let along = flag(p, 3).unwrap_or(true);
                    self.face(e, flip != !along, scale, b, look, depth + 1);
                }
            }
            Some(("ADVANCED_FACE" | "FACE_SURFACE", p)) => {
                let same = flag(p, 3).unwrap_or(true);
                let normal = match at(p, 2) {
                    Some(s) => match self.plane_normal(s, 0) {
                        Ok(n) => n,
                        Err(t) => {
                            // the surface past what trims it, its sense turned where the trim turns its normal
                            let (base, turns, kept) = self.untrimmed(s, scale);
                            let surface = self.surface(base, scale, 0);
                            let why = match &surface {
                                Some(surface) => {
                                    let face = CurvedFace { id, bounds: list(p, 1), same: same != turns, flip, kept };
                                    match self.curved_face(&face, surface, scale, b, look) {
                                        Ok(()) => return,
                                        Err(why) => why,
                                    }
                                }
                                None => "a surface that could not be read".to_string(),
                            };
                            if t.contains("B_SPLINE") {
                                // outline only: its corners as one face, the surface between them not followed; its loops
                                // already run round the face's own normal (same_sense included), so only a face used
                                // turned is turned
                                self.note(&format!("faces on B-spline surfaces made from their outline only ({why})"));
                                return self.add_face(list(p, 1), None, flip, scale, b, look);
                            }
                            return match surface {
                                Some(surface) => self.skip(format!("faces on {} that could not be made ({why})", surface.name())),
                                None => self.skip(format!("faces on {t}{}", self.unread(s, scale, 0))),
                            };
                        }
                    },
                    None => return self.skip("faces with no surface".into()),
                };
                // the face's own normal: its surface's, turned when it says so, and again when it is used turned
                let normal = if same != flip { normal } else { times(normal, -1.0) };
                self.add_face(list(p, 1), Some(normal), flip, scale, b, look);
            }
            Some(("FACE", p)) => self.add_face(list(p, 1), None, flip, scale, b, look),
            _ => {
                let t = f.type_name(id);
                self.skip(format!("faces of type {t}"));
            }
        }
    }

    /// A curved surface in metres: a cylinder, cone, sphere or torus; a curve turned round an axis or moved along a vector; a
    /// B-spline surface (rational too); or one of these offset. None for a plane, or one that cannot be read.
    fn surface(&self, s: u64, scale: Scale, depth: usize) -> Option<curved::Surface> {
        use curved::{Kind, Surface};
        let f = self.f;
        if depth > 8 {
            return None;
        }
        let Some((name, p)) = f.simple(s) else { return Surface::spline(self.spline_surface(s, scale)?) };
        let len = |i: usize| num(p.get(i)).map(|v| scale.metres(v)).filter(|v| *v > 0.0);
        let kind = match name {
            "CYLINDRICAL_SURFACE" => Kind::Cylinder { r: len(2)? },
            "CONICAL_SURFACE" => {
                // the radius at the placement (0 is a cone's tip there) and the half angle between its axis and its side
                let r = num(p.get(2)).map(|v| scale.metres(v)).filter(|v| *v >= 0.0)?;
                let a = num(p.get(3))? * scale.angle;
                let tan = a.tan();
                if !(tan.is_finite() && tan.abs() > 1e-9 && a.abs() < std::f64::consts::FRAC_PI_2) {
                    return None;
                }
                Kind::Cone { r, tan }
            }
            "SPHERICAL_SURFACE" => Kind::Sphere { r: len(2)? },
            "TOROIDAL_SURFACE" => {
                let (major, minor) = (len(2)?, len(3)?);
                if minor >= major {
                    return None;
                }
                Kind::Torus { major, minor }
            }
            // (name, swept_curve, AXIS1_PLACEMENT(name, location, axis))
            "SURFACE_OF_REVOLUTION" => {
                let a = f.rec(at(p, 2)?, "AXIS1_PLACEMENT")?;
                let o = self.point(at(a, 1)?)?.map(|v| scale.metres(v));
                let z = at(a, 2).and_then(|d| self.direction(d)).unwrap_or(Z);
                return Surface::revolution(o, z, self.curve(at(p, 1)?, scale, depth + 1)?);
            }
            // (name, swept_curve, extrusion_axis: a VECTOR)
            "SURFACE_OF_LINEAR_EXTRUSION" => {
                return Surface::extrusion(self.curve(at(p, 1)?, scale, depth + 1)?, self.vector(at(p, 2)?, scale)?)
            }
            // (name, basis_surface, distance, self_intersect)
            "OFFSET_SURFACE" => return self.surface(at(p, 1)?, scale, depth + 1)?.offset(scale.metres(num(p.get(2))?)),
            _ => return Surface::spline(self.spline_surface(s, scale)?),
        };
        let ax = self.axes(at(p, 1)?, scale);
        Some(Surface::elementary(ax.origin(), column(&ax, 0), column(&ax, 1), column(&ax, 2), kind))
    }

    /// A face's surface past the RECTANGULAR_TRIMMED_SURFACEs and CURVE_BOUNDED_SURFACEs round it: the surface they trim;
    /// whether they turn its normal (a rectangular trim whose parameters run one with the surface's and one against them);
    /// and the part of it they keep.
    fn untrimmed(&self, s: u64, scale: Scale) -> (u64, bool, Kept) {
        let f = self.f;
        let (mut s, mut turns, mut rects, mut bounded) = (s, false, Vec::new(), false);
        for _ in 0..8 {
            match f.simple(s) {
                // (name, basis_surface, u1, u2, v1, v2, usense, vsense)
                Some(("RECTANGULAR_TRIMMED_SURFACE", p)) => {
                    let Some(basis) = at(p, 1) else { break };
                    turns ^= flag(p, 6).unwrap_or(true) != flag(p, 7).unwrap_or(true);
                    rects.push(p);
                    s = basis;
                }
                // (name, basis_surface, boundaries, implicit_outer)
                Some(("CURVE_BOUNDED_SURFACE", p)) => {
                    let Some(basis) = at(p, 1) else { break };
                    bounded = true;
                    s = basis;
                }
                _ => break,
            }
        }
        let kept = match rects.as_slice() {
            _ if bounded => Kept::Unread("the boundaries of a CURVE_BOUNDED_SURFACE are not read"),
            [] => Kept::All,
            [p] => self
                .param_units(s, scale, 0)
                .and_then(|[ku, kv]| {
                    let n = |i: usize, k: f64| num(p.get(i)).map(|x| x * k);
                    Some(Kept::Rect((n(2, ku)?, n(3, ku)?, flag(p, 6).unwrap_or(true)), (n(4, kv)?, n(5, kv)?, flag(p, 7).unwrap_or(true))))
                })
                .unwrap_or(Kept::Unread("a trim in parameters not read")),
            _ => Kept::Unread("a trim of a trim"),
        };
        (s, turns, kept)
    }

    /// What a number of a surface's u and of its v in the file is in Daedalus's own parameters for it: an angle in the
    /// file's angle unit in radians, a length in its length unit in metres, a B-spline's own as it is; None when that
    /// cannot be told (a part of a curve trimmed against its own way, swept).
    fn param_units(&self, s: u64, scale: Scale, depth: usize) -> Option<[f64; 2]> {
        if depth > 8 {
            return None;
        }
        match self.f.simple(s) {
            Some(("CYLINDRICAL_SURFACE" | "CONICAL_SURFACE", _)) => Some([scale.angle, scale.metres(1.0)]),
            Some(("SPHERICAL_SURFACE" | "TOROIDAL_SURFACE", _)) => Some([scale.angle; 2]),
            Some(("SURFACE_OF_REVOLUTION", p)) => Some([scale.angle, self.curve_units(at(p, 1)?, scale, depth + 1)?]),
            Some(("SURFACE_OF_LINEAR_EXTRUSION", p)) => Some([self.curve_units(at(p, 1)?, scale, depth + 1)?, 1.0]),
            Some(("OFFSET_SURFACE", p)) => self.param_units(at(p, 1)?, scale, depth + 1),
            _ => Some([1.0; 2]),
        }
    }

    /// Likewise for a curve's parameter: a circle's or ellipse's angle, a line's steps along its vector, a B-spline's own.
    fn curve_units(&self, c: u64, scale: Scale, depth: usize) -> Option<f64> {
        if depth > 8 {
            return None;
        }
        match self.f.simple(c) {
            Some(("CIRCLE" | "ELLIPSE", _)) => Some(scale.angle),
            Some(("TRIMMED_CURVE", p)) => flag(p, 4).unwrap_or(true).then(|| self.curve_units(at(p, 1)?, scale, depth + 1)).flatten(),
            Some(("SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE", p)) => self.curve_units(at(p, 1)?, scale, depth + 1),
            _ => Some(1.0),
        }
    }

    /// What a face's skip adds to the kind of surface it is on when that surface could not be read: on a kind that is read,
    /// that this one could not be (with the curve it sweeps when that is the part not read); for a surface trimmed, what
    /// trims it and why the surface it trims was not read; nothing for a kind not read at all.
    fn unread(&self, s: u64, scale: Scale, depth: usize) -> String {
        let f = self.f;
        let Some((name, p)) = f.simple(s) else { return String::new() };
        let not_read = " that could not be read".to_string();
        match name {
            "SURFACE_OF_REVOLUTION" | "SURFACE_OF_LINEAR_EXTRUSION" => match at(p, 1) {
                Some(c) if self.curve(c, scale, 1).is_none() => format!("{not_read} (a swept curve of type {})", f.type_name(c)),
                _ => not_read,
            },
            // offset from a surface not read: what that one was not read for
            "OFFSET_SURFACE" if depth < 8 => match at(p, 1) {
                Some(basis) if self.surface(basis, scale, 1).is_none() => self.unread(basis, scale, depth + 1),
                _ => not_read,
            },
            "CYLINDRICAL_SURFACE" | "CONICAL_SURFACE" | "SPHERICAL_SURFACE" | "TOROIDAL_SURFACE" => not_read,
            // trimmed: what the surface it trims was not read for
            "RECTANGULAR_TRIMMED_SURFACE" | "CURVE_BOUNDED_SURFACE" => match at(p, 1) {
                Some(basis) if depth < 8 => format!(" in a {name}{}", self.unread(basis, scale, depth + 1)),
                _ => format!(" in a {name}"),
            },
            _ => String::new(),
        }
    }

    /// A curve a surface is swept along, in metres: a line, circle or ellipse, a polyline, a B-spline, a part of one of these
    /// trimmed, or the curve in space of a curve on a surface.
    fn curve(&self, c: u64, scale: Scale, depth: usize) -> Option<curved::Curve> {
        use curved::Curve;
        let f = self.f;
        if depth > 8 {
            return None;
        }
        let Some((name, p)) = f.simple(c) else { return Some(Curve::spline(self.spline_curve(c, scale)?)) };
        let conic = |r1: f64, r2: f64| {
            let ax = self.axes(at(p, 1)?, scale);
            Curve::conic(ax.origin(), column(&ax, 0), column(&ax, 1), scale.metres(r1), scale.metres(r2))
        };
        match name {
            // (name, pnt, dir: a VECTOR)
            "LINE" => Curve::line(self.point(at(p, 1)?)?.map(|v| scale.metres(v)), self.vector(at(p, 2)?, scale)?),
            "CIRCLE" => conic(num(p.get(2))?, num(p.get(2))?),
            "ELLIPSE" => conic(num(p.get(2))?, num(p.get(3))?),
            // a polyline is a B-spline of degree 1 with a knot at each corner, one apart
            "POLYLINE" => {
                let pts = self.points(list(p, 1), scale)?;
                let n = pts.len();
                let mults: Vec<usize> = (0..n).map(|i| if i == 0 || i + 1 == n { 2 } else { 1 }).collect();
                let knots: Vec<f64> = (0..n).map(|i| i as f64).collect();
                Some(Curve::spline(nurbs::Curve::new(nurbs::Knots::new(1, &mults, &knots, n)?, &pts, None)?))
            }
            // (name, basis_curve, trim_1, trim_2, sense_agreement, master_representation): a trim is a point on the curve, a
            // parameter of it (an angle on a circle or ellipse), or both, the master saying which comes first
            "TRIMMED_CURVE" => {
                let basis = self.curve(at(p, 1)?, scale, depth + 1)?;
                let angle = matches!(at(p, 1).and_then(|id| f.simple(id)), Some(("CIRCLE" | "ELLIPSE", _)));
                let by_parameter = enumeration(p, 5) == Some("PARAMETER");
                let trim = |t: &[P]| {
                    let point = t.iter().find_map(|x| if let P::Ref(id) = x { self.point(*id) } else { None });
                    let point = point.map(|q| basis.param_of(q.map(|v| scale.metres(v))));
                    let value = t.iter().find_map(|x| match x {
                        P::Typed(n, v) if n == "PARAMETER_VALUE" => num(Some(v)),
                        _ => None,
                    });
                    let value = value.map(|v| if angle { v * scale.angle } else { v });
                    if by_parameter {
                        value.or(point)
                    } else {
                        point.or(value)
                    }
                };
                let (a, z) = (trim(list(p, 2))?, trim(list(p, 3))?);
                basis.trimmed(a, z, flag(p, 4).unwrap_or(true))
            }
            "SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE" => self.curve(at(p, 1)?, scale, depth + 1),
            _ => Some(Curve::spline(self.spline_curve(c, scale)?)),
        }
    }

    /// A VECTOR in metres: its direction times its length.
    fn vector(&self, id: u64, scale: Scale) -> Option<V3> {
        let p = self.f.rec(id, "VECTOR")?;
        Some(times(self.direction(at(p, 1)?)?, scale.metres(num(p.get(2))?)))
    }

    /// The points a list names, in metres; None when one is not a point.
    fn points(&self, p: &[P], scale: Scale) -> Option<Vec<V3>> {
        p.iter().map(|x| if let P::Ref(id) = x { self.point(*id).map(|q| q.map(|v| scale.metres(v))) } else { None }).collect()
    }

    /// What a B-spline curve or surface is read from: its own record (`what`: CURVE or SURFACE) or, of a complex entity, its
    /// B_SPLINE_ part; its knots, or the form that implies them (Bezier, uniform, quasi-uniform); and its weights if it is
    /// rational. `head` is how many parameters come before the knots in a simple *_WITH_KNOTS record, after its name.
    fn spline(&self, id: u64, what: &str, head: usize) -> Option<Spline<'f>> {
        use nurbs::Implied;
        let f = self.f;
        let forms = [("BEZIER_", Implied::Bezier), ("UNIFORM_", Implied::Uniform), ("QUASI_UNIFORM_", Implied::QuasiUniform)];
        match f.simple(id) {
            Some((name, p)) => {
                let own = p.get(1..)?;
                let knots = if name == format!("B_SPLINE_{what}_WITH_KNOTS") {
                    Ok(own.get(head..)?)
                } else {
                    Err(forms.iter().find(|(form, _)| name == format!("{form}{what}"))?.1)
                };
                Some(Spline { own, knots, weights: None })
            }
            None => {
                let own = f.rec(id, &format!("B_SPLINE_{what}"))?;
                let knots = match f.rec(id, &format!("B_SPLINE_{what}_WITH_KNOTS")) {
                    Some(k) => Ok(k),
                    None => Err(forms.iter().find(|(form, _)| f.rec(id, &format!("{form}{what}")).is_some())?.1),
                };
                let weights = f.rec(id, &format!("RATIONAL_B_SPLINE_{what}")).map(|w| list(w, 0));
                Some(Spline { own, knots, weights })
            }
        }
    }

    /// A B-spline curve, its control points in metres; None when it is not one or its parts do not fit together.
    fn spline_curve(&self, c: u64, scale: Scale) -> Option<nurbs::Curve> {
        // (degree, control_points_list, curve_form, closed_curve, self_intersect), then (knot_multiplicities, knots, spec)
        let s = self.spline(c, "CURVE", 5)?;
        let degree = whole(s.own.first())?;
        let pts = self.points(list(s.own, 1), scale)?;
        let knots = match s.knots {
            Ok(k) => nurbs::Knots::new(degree, &wholes(list(k, 0))?, &reals(list(k, 1))?, pts.len())?,
            Err(form) => nurbs::Knots::implied(form, degree, pts.len())?,
        };
        let weights = match s.weights {
            Some(w) => Some(reals(w)?),
            None => None,
        };
        nurbs::Curve::new(knots, &pts, weights.as_deref())
    }

    /// A B-spline surface, likewise.
    fn spline_surface(&self, s: u64, scale: Scale) -> Option<nurbs::Surface> {
        // (u_degree, v_degree, control_points_list, surface_form, u_closed, v_closed, self_intersect), then
        // (u_multiplicities, v_multiplicities, u_knots, v_knots, spec)
        let sp = self.spline(s, "SURFACE", 7)?;
        let (du, dv) = (whole(sp.own.first())?, whole(sp.own.get(1))?);
        let net: Vec<Vec<V3>> = rows(list(sp.own, 2))?.into_iter().map(|r| self.points(r, scale)).collect::<Option<_>>()?;
        let (nu, nv) = (net.len(), net.first()?.len());
        let (ku, kv) = match sp.knots {
            Ok(k) => (
                nurbs::Knots::new(du, &wholes(list(k, 0))?, &reals(list(k, 2))?, nu)?,
                nurbs::Knots::new(dv, &wholes(list(k, 1))?, &reals(list(k, 3))?, nv)?,
            ),
            Err(form) => (nurbs::Knots::implied(form, du, nu)?, nurbs::Knots::implied(form, dv, nv)?),
        };
        let weights = match sp.weights {
            Some(w) => Some(rows(w)?.into_iter().map(reals).collect::<Option<Vec<Vec<f64>>>>()?),
            None => None,
        };
        nurbs::Surface::new(ku, kv, &net, weights.as_deref())
    }

    /// A face on a curved surface as triangles on it, every edge between two of them soft so it shades smooth. A face with a
    /// bound that cannot be read is named here; the reason comes back when the surface cannot be filled between its bounds.
    /// One whose outer bound ran against its sense along edges the faces beside it run the other way waits for its shell
    /// to settle it (see `Pending`).
    fn curved_face(
        &mut self,
        face: &CurvedFace,
        surface: &curved::Surface,
        scale: Scale,
        b: &mut Builder,
        look: Look,
    ) -> Result<(), String> {
        let f = self.f;
        let mut rings: Vec<Vec<u32>> = Vec::new();
        // which of them is marked as the face's outer bound, and that bound
        let mut outer = None;
        let mut used = Vec::new();
        for bound in face.bounds.iter().filter_map(|x| if let P::Ref(id) = x { Some(*id) } else { None }) {
            let Some((kind, p)) = f.simple(bound) else { continue };
            let Some(lp) = at(p, 1) else { continue };
            let mut ring = match self.ring(lp, scale, b, &mut used) {
                Ok(r) => r,
                Err(Some(what)) => {
                    self.skip(format!("faces bounded by {what}"));
                    return Ok(());
                }
                Err(None) => continue,
            };
            if flag(p, 2) == Some(false) {
                ring.reverse();
            }
            let pos = &b.mesh.positions;
            ring.dedup_by(|x, y| pos[*x as usize] == pos[*y as usize]);
            while ring.len() > 1 && pos[ring[0] as usize] == pos[ring[ring.len() - 1] as usize] {
                ring.pop();
            }
            if ring.len() >= 3 {
                if kind == "FACE_OUTER_BOUND" && outer.is_none() {
                    outer = Some((rings.len(), bound));
                }
                rings.push(ring);
            }
        }
        // what the shell's other faces along the outer bound's edges say of the way it runs: Some(true) when they run along
        // them the other way, as the faces of a closed surface do along a loop that runs as the face's sense says
        let beside = outer.and_then(|(_, bound)| {
            let (mut other_way, mut same_way) = (0, 0);
            for (edge, along) in self.bound_edges(bound, face.flip) {
                for &(_, way) in self.uses.get(&edge).into_iter().flatten().filter(|(beside, _)| *beside != face.id) {
                    if way != along {
                        other_way += 1;
                    } else {
                        same_way += 1;
                    }
                }
            }
            (other_way != same_way).then_some(other_way > same_way)
        });
        let start = b.mesh.positions.len();
        // a face with no loops of its own on a trimmed surface is the part the trim keeps
        let (tris, turned) = match face.kept {
            Kept::Rect(u, v) if rings.is_empty() => {
                let (lo, hi) = surface.trim(u, v);
                (curved::tessellate_trim(surface, &mut b.mesh, lo, hi)?, false)
            }
            Kept::Unread(why) if rings.is_empty() => return Err(format!("no loops of its own, and {why}")),
            _ => curved::tessellate(surface, &mut b.mesh, &rings, outer.map(|(k, _)| k), face.same)?,
        };
        // facing the face's own way: the surface's normal, turned when the face says so, and again when it is used turned
        let out = face.same != face.flip;
        let tris = if turned && beside == Some(true) {
            // read inside its outer bound against its sense, though the faces beside it say the bound runs as the sense
            // says: read as its sense says as well, and the shell settles which it is once it is read
            let inside = (b.mesh.positions.split_off(start), tris);
            match curved::tessellate(surface, &mut b.mesh, &rings, None, face.same) {
                Ok((away, _)) => {
                    let away = (b.mesh.positions.split_off(start), away);
                    self.pending.push(Pending { start: start as u32, away, inside, out, look, name: surface.name() });
                    self.mark_edges(&used, look, b);
                    return Ok(());
                }
                // it cannot be read as its sense says: inside its outer bound, as a face alone
                Err(_) => {
                    b.mesh.positions.extend(inside.0);
                    inside.1
                }
            }
        } else {
            tris
        };
        if turned {
            self.note(&format!("faces on {} whose outer bound ran against the face (the face kept inside it)", surface.name()));
        }
        b.put_triangles(tris, out, look);
        self.mark_edges(&used, look, b);
        Ok(())
    }

    /// Settles the faces a shell just read left waiting (see `Pending`), `first` the first face it put in the mesh, `flip`
    /// whether it is used turned. They are read as their senses say (each the side of its outer bound away from its
    /// inside) when the shell then closes facing out of what it holds (into it when used turned). Otherwise each is inside
    /// its outer bound, noted: turned when the shell closes facing the other way (its sense ran against the shell), as its
    /// sense says when the shell does not close (a face alone cannot tell more).
    fn settle(&mut self, pending: Vec<Pending>, flip: bool, first: usize, b: &mut Builder) {
        let mark = (b.mesh.positions.len(), b.mesh.faces.len(), b.mesh.seams.len());
        for p in &pending {
            b.put_reading(p.start, &p.away, p.out, p.look);
        }
        let held = closed_volume(&b.mesh, first);
        let want = if flip { -1.0 } else { 1.0 };
        if held.is_some_and(|v| v * want > 0.0) {
            return;
        }
        // back to the shell as it was before them, and each inside its outer bound
        b.mesh.positions.truncate(mark.0);
        b.mesh.faces.truncate(mark.1);
        b.mesh.colors.truncate(mark.1);
        b.mesh.face_layers.truncate(mark.1);
        b.mesh.seams.truncate(mark.2);
        for p in pending {
            if held.is_some() {
                self.note(&format!(
                    "faces on {} whose sense ran against their shell (turned, the face kept inside its outer bound)",
                    p.name
                ));
                b.put_reading(p.start, &p.inside, !p.out, p.look);
            } else {
                self.note(&format!("faces on {} whose outer bound ran against the face (the face kept inside it)", p.name));
                b.put_reading(p.start, &p.inside, p.out, p.look);
            }
        }
    }

    /// The edges a face runs along, as read: soft again when drawn smooth (each segment of one; the faces either side share
    /// it: marked once), and on their layer, or on the one round the face that holds its edges.
    fn mark_edges(&self, used: &[u64], look: Look, b: &mut Builder) {
        for &e in used {
            let soft = self.index.soft.contains(&e) && b.soft_done.insert(e);
            let layer = self.layer(e).unwrap_or(look.edges);
            let Some(Ok((start, end, along))) = b.edges.get(&e).filter(|_| soft || layer != 0) else { continue };
            let run: Vec<u32> = std::iter::once(*start).chain(along.iter().copied()).chain(std::iter::once(*end)).collect();
            if soft {
                b.mesh.seams.extend(run.windows(2).filter(|w| w[0] != w[1]).map(|w| [w[0], w[1]]));
            }
            b.layer_run(&run, layer);
        }
    }

    /// The normal of a flat surface (a PLANE, maybe trimmed or offset), or the kind of surface it is if it is not flat.
    fn plane_normal(&self, s: u64, depth: usize) -> Result<V3, String> {
        let f = self.f;
        let basis = |p: &[P]| at(p, 1).ok_or_else(|| f.type_name(s));
        match f.simple(s) {
            Some(("PLANE", p)) => {
                Ok(at(p, 1).and_then(|a| f.simple(a)).and_then(|(_, q)| at(q, 2)).and_then(|d| self.direction(d)).unwrap_or(Z))
            }
            // its first and second parameters may run against the plane's, which turns it over
            Some(("RECTANGULAR_TRIMMED_SURFACE", p)) if depth < 8 => {
                let n = self.plane_normal(basis(p)?, depth + 1)?;
                Ok(if flag(p, 6).unwrap_or(true) == flag(p, 7).unwrap_or(true) { n } else { times(n, -1.0) })
            }
            Some(("OFFSET_SURFACE" | "CURVE_BOUNDED_SURFACE", p)) if depth < 8 => self.plane_normal(basis(p)?, depth + 1),
            _ => Err(f.type_name(s)),
        }
    }

    /// A face from its bounds: the outline wound counter-clockwise about its normal and its holes the other way, as Daedalus
    /// keeps faces (the normal: the surface's; for a FACE with no surface, its outline's).
    fn add_face(&mut self, bounds: &[P], normal: Option<V3>, flip: bool, scale: Scale, b: &mut Builder, look: Look) {
        let f = self.f;
        let mut outer: Option<Vec<u32>> = None;
        let mut rings: Vec<Vec<u32>> = Vec::new();
        let mut used = Vec::new();
        for bound in bounds.iter().filter_map(|x| if let P::Ref(id) = x { Some(*id) } else { None }) {
            let Some((kind, p)) = f.simple(bound) else { continue };
            let Some(lp) = at(p, 1) else { continue };
            let mut ring = match self.ring(lp, scale, b, &mut used) {
                Ok(r) => r,
                Err(Some(what)) => return self.skip(format!("faces bounded by {what}")),
                Err(None) => continue,
            };
            // a face used turned has its loops turned too
            if (flag(p, 2) == Some(false)) != flip {
                ring.reverse();
            }
            let pos = &b.mesh.positions;
            ring.dedup_by(|x, y| pos[*x as usize] == pos[*y as usize]);
            while ring.len() > 1 && pos[ring[0] as usize] == pos[ring[ring.len() - 1] as usize] {
                ring.pop();
            }
            if ring.len() < 3 {
                continue;
            }
            if kind == "FACE_OUTER_BOUND" && outer.is_none() {
                outer = Some(ring);
            } else {
                rings.push(ring);
            }
        }
        let pos = &b.mesh.positions;
        let marked = outer.is_some();
        let normal = match normal {
            Some(n) => n,
            None => outer.as_ref().or(rings.first()).and_then(|r| unit(area_normal(pos, r))).unwrap_or(Z),
        };
        let mut outer = match outer {
            Some(o) => o,
            None => {
                // no bound marked as the outline: the one round the most area is
                let along = |r: &Vec<u32>| dot(area_normal(pos, r), normal).abs();
                let Some(k) = (0..rings.len()).max_by(|&i, &j| along(&rings[i]).total_cmp(&along(&rings[j]))) else {
                    return self.note("faces with no area");
                };
                rings.remove(k)
            }
        };
        if dot(area_normal(pos, &outer), normal) < 0.0 {
            outer.reverse();
            if marked {
                self.note("faces whose loops ran against the plane (turned to match)");
            }
        }
        for h in &mut rings {
            if dot(area_normal(pos, h), normal) > 0.0 {
                h.reverse();
            }
        }
        let face = b.mesh.faces.len();
        b.mesh.add_face(outer);
        b.mesh.set_holes(face, rings);
        if let Some(c) = look.colour {
            b.mesh.set_color(face, Some(Paint::from(c)));
        }
        b.mesh.set_layer(face, look.layer);
        self.mark_edges(&used, look, b);
    }

    /// A loop's vertices in order, or what kind of edge or loop could not be read (None: a loop of no length, a VERTEX_LOOP);
    /// the edges it runs along are added to `used`.
    fn ring(&mut self, lp: u64, scale: Scale, b: &mut Builder, used: &mut Vec<u64>) -> Result<Vec<u32>, Option<String>> {
        let f = self.f;
        match f.simple(lp) {
            Some(("EDGE_LOOP", p)) => {
                let mut out = Vec::new();
                for oe in ids(p, 1) {
                    let (edge, forward) = self.oriented_edge(oe, 0)?;
                    let (start, end, along) = self.edge(edge, scale, b)?;
                    used.push(edge);
                    if forward {
                        out.push(start);
                        out.extend_from_slice(&along);
                    } else {
                        out.push(end);
                        out.extend(along.iter().rev());
                    }
                }
                Ok(out)
            }
            Some(("POLY_LOOP", p)) => ids(p, 1).map(|c| self.vertex_at(c, scale, b).ok_or(None)).collect(),
            Some(("VERTEX_LOOP", _)) => Err(None),
            _ => Err(Some(format!("{} loops", f.type_name(lp)))),
        }
    }

    /// An ORIENTED_EDGE's edge, and whether the loop runs along it (from its start) or against it.
    fn oriented_edge(&self, oe: u64, depth: usize) -> Result<(u64, bool), Option<String>> {
        let f = self.f;
        match f.simple(oe) {
            Some(("ORIENTED_EDGE", p)) if depth < 8 => {
                let e = at(p, 3).ok_or(None)?;
                let along = flag(p, 4).unwrap_or(true);
                if f.simple(e).is_some_and(|(k, _)| k == "ORIENTED_EDGE") {
                    let (inner, a) = self.oriented_edge(e, depth + 1)?;
                    return Ok((inner, a == along));
                }
                Ok((e, along))
            }
            Some(("EDGE_CURVE" | "EDGE", _)) => Ok((oe, true)),
            _ => Err(Some(format!("{} edges", f.type_name(oe)))),
        }
    }

    /// An edge's first and last vertex and the vertices along it between (its curve in segments), read once.
    fn edge(&mut self, id: u64, scale: Scale, b: &mut Builder) -> EdgeRead {
        if let Some(e) = b.edges.get(&id) {
            return e.clone();
        }
        let made = self.read_edge(id, scale, b);
        b.edges.insert(id, made.clone());
        made
    }

    fn read_edge(&mut self, id: u64, scale: Scale, b: &mut Builder) -> EdgeRead {
        let f = self.f;
        let Some((kind, p)) = f.simple(id) else { return Err(Some(format!("{} edges", f.type_name(id)))) };
        let (vs, ve) = (at(p, 1).ok_or(None)?, at(p, 2).ok_or(None)?);
        let start = self.vertex(vs, scale, b).ok_or(None)?;
        let end = self.vertex(ve, scale, b).ok_or(None)?;
        let along = match (kind, at(p, 3)) {
            ("EDGE_CURVE", Some(curve)) => self.curve_points(curve, flag(p, 4).unwrap_or(true), start, end, vs == ve, scale, b)?,
            _ => Vec::new(),
        };
        Ok((start, end, along))
    }

    fn vertex(&mut self, id: u64, scale: Scale, b: &mut Builder) -> Option<u32> {
        let p = self.f.rec(id, "VERTEX_POINT")?;
        self.vertex_at(at(p, 1)?, scale, b)
    }

    /// The vertex at a CARTESIAN_POINT, one per point.
    fn vertex_at(&mut self, cp: u64, scale: Scale, b: &mut Builder) -> Option<u32> {
        if let Some(&v) = b.points.get(&cp) {
            return Some(v);
        }
        let p = self.point(cp)?.map(|c| scale.metres(c));
        let v = b.mesh.add_vertex(p);
        b.points.insert(cp, v);
        Some(v)
    }

    /// The vertices along an edge's curve between its ends, from `start` to `end` (`same`: the edge runs the curve's way):
    /// none for a line, a polyline's corners, a circle, ellipse or B-spline in segments.
    #[allow(clippy::too_many_arguments)]
    fn curve_points(
        &mut self,
        curve: u64,
        same: bool,
        start: u32,
        end: u32,
        closed: bool,
        scale: Scale,
        b: &mut Builder,
    ) -> Result<Vec<u32>, Option<String>> {
        let f = self.f;
        let (mut c, mut same) = (curve, same);
        // past what only wraps a curve: on a surface, trimmed (its trimming runs against it, maybe)
        for _ in 0..8 {
            match f.simple(c) {
                Some(("SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE", p)) => c = at(p, 1).ok_or(None)?,
                Some(("TRIMMED_CURVE", p)) => {
                    if flag(p, 4) == Some(false) {
                        same = !same;
                    }
                    c = at(p, 1).ok_or(None)?;
                }
                _ => break,
            }
        }
        let closed = closed || start == end;
        let (ps, pe) = (b.mesh.positions[start as usize], b.mesh.positions[end as usize]);
        // a B-spline's degree and control points: from its own record, or from the B_SPLINE_CURVE part of a complex one
        let spline = match f.simple(c) {
            Some(("B_SPLINE_CURVE_WITH_KNOTS" | "B_SPLINE_CURVE" | "BEZIER_CURVE" | "UNIFORM_CURVE" | "QUASI_UNIFORM_CURVE", p)) => {
                Some((num(p.get(1)), ids(p, 2).collect::<Vec<u64>>()))
            }
            Some(_) => None,
            None => f.rec(c, "B_SPLINE_CURVE").map(|p| (num(p.first()), ids(p, 1).collect())),
        };
        match f.simple(c) {
            // a line has no corners between its ends, and a pole's edge (where a surface closes to a point) no length
            Some(("LINE" | "DEGENERATE_PCURVE" | "EVALUATED_DEGENERATE_PCURVE", _)) => return Ok(Vec::new()),
            Some(("POLYLINE", p)) => {
                let corners: Vec<u64> = ids(p, 1).collect();
                return self.polyline(&corners, same, ps, pe, closed, scale, b);
            }
            Some(("CIRCLE", p)) => {
                let r = num(p.get(2)).ok_or(None)?;
                return Ok(self.arc(at(p, 1).ok_or(None)?, r, r, same, ps, pe, closed, scale, b));
            }
            Some(("ELLIPSE", p)) => {
                let (r1, r2) = (num(p.get(2)).ok_or(None)?, num(p.get(3)).ok_or(None)?);
                return Ok(self.arc(at(p, 1).ok_or(None)?, r1, r2, same, ps, pe, closed, scale, b));
            }
            _ => {}
        }
        // a B-spline of degree 1 is the polyline of its control points
        if let Some((Some(degree), corners)) = spline {
            if degree == 1.0 {
                return self.polyline(&corners, same, ps, pe, closed, scale, b);
            }
        }
        // one of a higher degree in segments that turn at most 1/24 of a turn each, as circles are drawn
        if let Some(curve) = self.spline_curve(c, scale) {
            let along = curved::Curve::spline(curve).edge_points(ps, pe, same, closed);
            return Ok(along.into_iter().map(|p| b.mesh.add_vertex(p)).collect());
        }
        Err(Some(format!("{} edges", f.type_name(c))))
    }

    #[allow(clippy::too_many_arguments)]
    fn polyline(
        &mut self,
        corners: &[u64],
        same: bool,
        ps: V3,
        pe: V3,
        closed: bool,
        scale: Scale,
        b: &mut Builder,
    ) -> Result<Vec<u32>, Option<String>> {
        let mut pts: Vec<(u64, V3)> = corners.iter().filter_map(|&c| Some((c, self.point(c)?.map(|v| scale.metres(v))))).collect();
        if pts.len() < 2 {
            return Ok(Vec::new());
        }
        if !same {
            pts.reverse();
        }
        let d = |a: V3, b: V3| length(sub(a, b));
        let (first, last) = (pts[0].1, pts[pts.len() - 1].1);
        // the edge's ends tell which way it runs, whatever the file says
        if !closed && d(first, pe) + d(last, ps) < d(first, ps) + d(last, pe) {
            pts.reverse();
        }
        let size = pts.iter().fold(0.0f64, |m, (_, p)| m.max(d(*p, ps)));
        let tol = 1e-9 * size + 1e-12;
        if d(pts[0].1, ps) <= tol {
            pts.remove(0);
        }
        if pts.last().is_some_and(|&(_, p)| d(p, pe) <= tol) {
            pts.pop();
        }
        Ok(pts.into_iter().filter_map(|(c, _)| self.vertex_at(c, scale, b)).collect())
    }

    /// The points along a circle or ellipse from `ps` to `pe`, counter-clockwise about its axis when `same` (the whole way
    /// round when `closed`), in segments of at most 1/24 of a turn.
    #[allow(clippy::too_many_arguments)]
    fn arc(
        &mut self,
        position: u64,
        r1: f64,
        r2: f64,
        same: bool,
        ps: V3,
        pe: V3,
        closed: bool,
        scale: Scale,
        b: &mut Builder,
    ) -> Vec<u32> {
        let ax = self.axes(position, scale);
        let (c, x, y) = (ax.origin(), column(&ax, 0), column(&ax, 1));
        let (r1, r2) = (scale.metres(r1), scale.metres(r2));
        if !(r1 > 0.0 && r2 > 0.0) {
            return Vec::new();
        }
        let angle = |p: V3| {
            let d = sub(p, c);
            (dot(d, y) / r2).atan2(dot(d, x) / r1)
        };
        let tau = std::f64::consts::TAU;
        let a0 = angle(ps);
        let ccw = if closed { tau } else { (angle(pe) - a0).rem_euclid(tau) };
        let ccw = if ccw == 0.0 { tau } else { ccw };
        let sweep = if same { ccw } else { -(if closed { tau } else { tau - ccw }) };
        let n = ((sweep.abs() / tau) * CIRCLE_SEGMENTS).ceil().max(1.0) as usize;
        (1..n)
            .map(|k| {
                let t = a0 + sweep * k as f64 / n as f64;
                b.mesh.add_vertex(plus(c, plus(times(x, r1 * t.cos()), times(y, r2 * t.sin()))))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daedalus_core::dynamic::Attribute;
    use daedalus_core::scene::{Guide, Texture};

    /// A prism from z0 up to z1: `outline` counter-clockwise from above, `holes` clockwise; every face facing out.
    fn prism(outline: &[[f64; 2]], holes: &[Vec<[f64; 2]>], z0: f64, z1: f64) -> Mesh {
        let mut m = Mesh::new();
        let loops: Vec<&[[f64; 2]]> = std::iter::once(outline).chain(holes.iter().map(Vec::as_slice)).collect();
        let (mut lo, mut hi) = (Vec::new(), Vec::new());
        for l in &loops {
            lo.push(l.iter().map(|p| m.add_vertex([p[0], p[1], z0])).collect::<Vec<u32>>());
            hi.push(l.iter().map(|p| m.add_vertex([p[0], p[1], z1])).collect::<Vec<u32>>());
        }
        // the top as given, the bottom the other way round, then the sides
        m.add_face(hi[0].clone());
        m.set_holes(0, hi[1..].to_vec());
        m.add_face(lo[0].iter().rev().copied().collect());
        m.set_holes(1, lo[1..].iter().map(|h| h.iter().rev().copied().collect()).collect());
        for (l, h) in lo.iter().zip(&hi) {
            for i in 0..l.len() {
                let j = (i + 1) % l.len();
                m.add_face(vec![l[i], l[j], h[j], h[i]]);
            }
        }
        m
    }

    fn square(x: f64, y: f64, s: f64) -> Vec<[f64; 2]> {
        vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]]
    }

    fn hole(x: f64, y: f64, s: f64) -> Vec<[f64; 2]> {
        square(x, y, s).into_iter().rev().collect()
    }

    fn cube(s: f64) -> Mesh {
        prism(&square(0.0, 0.0, s), &[], 0.0, s)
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

    /// A turn by `degrees` about `axis` through `at`.
    fn turn(axis: V3, degrees: f64, at: V3) -> Xform {
        let k = unit(axis).unwrap();
        let (s, c) = degrees.to_radians().sin_cos();
        Xform::from_fn(|p| {
            let v = sub(p, at);
            plus(plus(plus(times(v, c), times(cross(k, v), s)), times(k, dot(k, v) * (1.0 - c))), at)
        })
    }

    fn key(p: V3) -> [i64; 3] {
        p.map(|c| (c * 1e7).round() as i64)
    }

    /// A loop as its corners' positions, from its lowest corner on.
    fn corners(m: &Mesh, r: &[u32]) -> Vec<V3> {
        let mut pts: Vec<V3> = r.iter().map(|&v| m.positions[v as usize]).collect();
        let first = (0..pts.len()).min_by_key(|&i| key(pts[i])).unwrap();
        pts.rotate_left(first);
        pts
    }

    type Face = (Vec<V3>, Vec<Vec<V3>>, Option<[u8; 3]>);

    /// A mesh's faces in an order and form that survive a write and a read: outline, holes, colour.
    fn faces(m: &Mesh) -> Vec<Face> {
        let mut out: Vec<Face> = (0..m.faces.len())
            .map(|f| {
                let mut holes: Vec<Vec<V3>> = m.holes_of(f).iter().map(|h| corners(m, h)).collect();
                holes.sort_by_key(|h| key(h[0]));
                (corners(m, &m.faces[f]), holes, m.color_of(f).map(|c| c.rgb))
            })
            .collect();
        out.sort_by_key(|(o, _, _)| o.iter().map(|&p| key(p)).collect::<Vec<_>>());
        out
    }

    /// The same faces: as many, each corner within 1e-9 m, wound the same way, the same holes and colours.
    fn assert_same_faces(a: &Mesh, b: &Mesh) {
        let (fa, fb) = (faces(a), faces(b));
        assert_eq!(fa.len(), fb.len(), "how many faces");
        let near = |p: &[V3], q: &[V3]| p.len() == q.len() && p.iter().zip(q).all(|(x, y)| length(sub(*x, *y)) < 1e-9);
        for (x, y) in fa.iter().zip(&fb) {
            assert!(near(&x.0, &y.0), "outline {:?} came back as {:?}", x.0, y.0);
            assert_eq!(x.1.len(), y.1.len(), "holes of {:?}", x.0);
            for (h, k) in x.1.iter().zip(&y.1) {
                assert!(near(h, k), "hole {h:?} came back as {k:?}");
            }
            assert_eq!(x.2, y.2, "colour of {:?}", x.0);
        }
    }

    fn assert_same_xf(a: &Xform, b: &Xform) {
        assert!((0..3).all(|r| (0..4).all(|c| (a.0[r][c] - b.0[r][c]).abs() < 1e-9)), "{a:?} came back as {b:?}");
    }

    /// How many entities of a type the text defines.
    fn n(text: &str, entity: &str) -> usize {
        text.matches(&format!("={entity}(")).count()
    }

    /// Every entity defined once and every one referred to defined; the header Part 21 asks for; the end.
    fn check_structure(text: &str) {
        assert!(text.starts_with("ISO-10303-21;\nHEADER;\n"), "the start");
        assert!(text.ends_with("ENDSEC;\nEND-ISO-10303-21;\n"), "the end");
        let (header, data) = text.split_once("DATA;\n").expect("a DATA section");
        assert!(header.contains("FILE_DESCRIPTION(("));
        assert!(header.contains("FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));"));
        let file_name = header.lines().find(|l| l.starts_with("FILE_NAME(")).expect("FILE_NAME");
        assert!(file_name.ends_with(",'Daedalus CAD','');"), "{file_name}");
        assert!(
            file_name.contains(&format!("'Daedalus CAD {}'", include_str!("../../../VERSION").trim())),
            "the program and Daedalus's VERSION: {file_name}"
        );
        // the time it was written, in ISO 8601: 2026-11-08T14:03:12+00:00
        let stamp = file_name.split('\'').nth(3).unwrap();
        assert_eq!(stamp.len(), 25, "{stamp}");
        for (i, c) in stamp.chars().enumerate() {
            let want = match i {
                4 | 7 => '-',
                10 => 'T',
                13 | 16 | 22 => ':',
                19 => '+',
                _ => '0',
            };
            assert!(if want == '0' { c.is_ascii_digit() } else { c == want }, "{stamp}");
        }
        let data = data.strip_suffix("ENDSEC;\nEND-ISO-10303-21;\n").unwrap();
        let mut defined = HashSet::new();
        let mut used = Vec::new();
        for line in data.lines() {
            assert!(line.ends_with(';'), "{line}");
            let (id, body) = line.split_once('=').expect("#n=...");
            let id: u64 = id.strip_prefix('#').and_then(|i| i.parse().ok()).expect("#n");
            assert!(defined.insert(id), "#{id} is written twice");
            // the references, outside quoted text
            let b = body.as_bytes();
            let (mut quoted, mut i) = (false, 0);
            while i < b.len() {
                match b[i] {
                    b'\'' => quoted = !quoted,
                    b'#' if !quoted => {
                        let start = i + 1;
                        i = start;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                        used.push(body[start..i].parse::<u64>().unwrap());
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        for r in used {
            assert!(defined.contains(&r), "#{r} is referred to but not written");
        }
    }

    fn written(scene: &Scene) -> Written {
        let w = write(scene, &WriteOptions::default()).unwrap();
        check_structure(&w.text);
        w
    }

    fn read_back(w: &Written) -> Read {
        let r = read(w.text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        r
    }

    #[test]
    fn a_cube_is_one_solid() {
        let m = cube(1.0);
        let w = written(&Scene::from_mesh(m.clone()));
        assert_eq!((w.products, w.solids, w.shells, w.faces), (1, 1, 0, 6));
        assert_eq!(
            (
                n(&w.text, "MANIFOLD_SOLID_BREP"),
                n(&w.text, "CLOSED_SHELL"),
                n(&w.text, "OPEN_SHELL"),
                n(&w.text, "SHELL_BASED_SURFACE_MODEL")
            ),
            (1, 1, 0, 0)
        );
        // each face once, each edge and corner once though two or three faces share it
        assert_eq!(
            (
                n(&w.text, "ADVANCED_FACE"),
                n(&w.text, "PLANE"),
                n(&w.text, "EDGE_CURVE"),
                n(&w.text, "VERTEX_POINT"),
                n(&w.text, "ORIENTED_EDGE")
            ),
            (6, 6, 12, 8, 24)
        );
        assert_eq!((n(&w.text, "FACE_OUTER_BOUND"), n(&w.text, "FACE_BOUND")), (6, 0));
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        let back = read_back(&w);
        assert_eq!(back.units, Some(Units::Millimetres));
        assert_same_faces(&m, &back.scene.root.mesh);
        assert!((daedalus_core::inspect::signed_volume(&back.scene.root.mesh) - 1.0).abs() < 1e-9, "faces out round the volume");
        assert!(back.scene.defs.is_empty() && back.scene.root.instances.is_empty());
    }

    #[test]
    fn an_open_box_is_a_surface_model() {
        let mut m = cube(1.0);
        m.remove_face(0);
        let w = written(&Scene::from_mesh(m.clone()));
        assert_eq!((w.solids, w.shells, w.faces), (0, 1, 5));
        assert_eq!(
            (n(&w.text, "SHELL_BASED_SURFACE_MODEL"), n(&w.text, "OPEN_SHELL"), n(&w.text, "MANIFOLD_SURFACE_SHAPE_REPRESENTATION")),
            (1, 1, 1)
        );
        assert_eq!(
            (n(&w.text, "MANIFOLD_SOLID_BREP"), n(&w.text, "CLOSED_SHELL"), n(&w.text, "ADVANCED_BREP_SHAPE_REPRESENTATION")),
            (0, 0, 0)
        );
        assert_same_faces(&m, &read_back(&w).scene.root.mesh);
    }

    #[test]
    fn an_inside_out_box_is_no_solid() {
        let mut m = cube(1.0);
        for f in &mut m.faces {
            f.reverse();
        }
        let w = written(&Scene::from_mesh(m.clone()));
        assert_eq!((w.solids, w.shells), (0, 1), "closed, but round no volume");
        assert_eq!((n(&w.text, "CLOSED_SHELL"), n(&w.text, "SHELL_BASED_SURFACE_MODEL")), (1, 1));
        assert_same_faces(&m, &read_back(&w).scene.root.mesh);
    }

    #[test]
    fn a_face_keeps_both_its_holes() {
        // a plate with two square holes through it: a solid whose top and bottom each have two holes
        let plate = prism(&square(0.0, 0.0, 10.0), &[hole(2.0, 1.5, 1.0), hole(6.0, 1.5, 1.0)], 0.0, 1.0);
        let w = written(&Scene::from_mesh(plate.clone()));
        assert_eq!((w.solids, w.faces), (1, 14));
        assert_eq!((n(&w.text, "FACE_OUTER_BOUND"), n(&w.text, "FACE_BOUND")), (14, 4));
        let back = read_back(&w).scene.root.mesh;
        assert_same_faces(&plate, &back);
        assert_eq!(back.holes.iter().filter(|h| h.len() == 2).count(), 2);
        assert!((daedalus_core::inspect::signed_volume(&back) - 98.0).abs() < 1e-9);
        // and a lone face with two holes
        let mut face = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [1.0, 0.5, 0.0],
            [1.0, 1.5, 0.0],
            [1.5, 1.5, 0.0],
            [1.5, 0.5, 0.0],
            [2.5, 0.5, 0.0],
            [2.5, 1.5, 0.0],
            [3.0, 1.0, 0.0],
        ] {
            face.add_vertex(p);
        }
        face.add_face(vec![0, 1, 2, 3]);
        face.set_holes(0, vec![vec![4, 5, 6, 7], vec![8, 9, 10]]);
        let w = written(&Scene::from_mesh(face.clone()));
        assert_eq!((w.shells, n(&w.text, "FACE_BOUND")), (1, 2));
        assert_same_faces(&face, &read_back(&w).scene.root.mesh);
    }

    #[test]
    fn a_component_used_five_times_is_written_once() {
        let mut s = Scene::default();
        s.defs.push(def("Bolt", true, cube(0.1), Vec::new()));
        let places = [
            Xform::IDENTITY,
            Xform::translation([1.0, 0.0, 0.0]),
            turn([0.0, 0.0, 1.0], 30.0, [2.0, 0.0, 0.0]),
            turn([1.0, 2.0, 3.0], 137.0, [0.5, -0.25, 3.0]),
            Xform::translation([0.0, 0.0, -4.5]).after(&turn([1.0, 0.0, 0.0], 90.0, [0.0; 3])),
        ];
        s.root.instances = places.iter().map(|&xf| Instance { def: 0, xf, hidden: false, layer: 0, paint: None, id: 0 }).collect();
        let w = written(&s);
        assert_eq!(
            (n(&w.text, "PRODUCT"), n(&w.text, "NEXT_ASSEMBLY_USAGE_OCCURRENCE"), n(&w.text, "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION")),
            (2, 5, 5)
        );
        assert_eq!((n(&w.text, "ADVANCED_FACE"), n(&w.text, "MANIFOLD_SOLID_BREP")), (6, 1), "the bolt's faces once");
        let back = read_back(&w).scene;
        assert_eq!(back.defs.len(), 1);
        assert_eq!((back.defs[0].name.as_str(), back.defs[0].component), ("Bolt", true));
        assert_same_faces(&s.defs[0].ctx.mesh, &back.defs[0].ctx.mesh);
        assert_eq!(back.root.instances.len(), 5);
        for (a, b) in s.root.instances.iter().zip(&back.root.instances) {
            assert_eq!(b.def, 0);
            assert_same_xf(&a.xf, &b.xf);
        }
    }

    #[test]
    fn a_model_comes_back_whole() {
        let mut leg = prism(&square(0.0, 0.0, 0.05), &[], 0.0, 0.7);
        for f in 0..leg.faces.len() {
            leg.set_color(f, Some([120, 80, 40].into()));
        }
        leg.set_color(1, Some([30, 30, 30].into()));
        let top = prism(&square(0.0, 0.0, 1.2), &[], 0.7, 0.74);
        let shelf = prism(&square(0.0, 0.0, 0.8), &[hole(0.1, 0.1, 0.2), hole(0.5, 0.3, 0.2)], 0.0, 0.02);
        let mut triangle = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [0.3, 0.0, 0.1], [0.0, 0.3, 0.2]] {
            triangle.add_vertex(p);
        }
        triangle.add_face(vec![0, 1, 2]);
        // the model's own geometry: an open box, painted in part, and a face with two holes above it
        let mut root = cube(1.0);
        root.remove_face(0);
        root.set_color(2, Some([10, 200, 30].into()));
        root.set_color(3, Some([10, 200, 30].into()));
        let at = root.positions.len() as u32;
        for p in [
            [0.0, 0.0, 2.0],
            [4.0, 0.0, 2.0],
            [4.0, 2.0, 2.0],
            [0.0, 2.0, 2.0],
            [1.0, 0.5, 2.0],
            [1.0, 1.5, 2.0],
            [1.5, 1.5, 2.0],
            [1.5, 0.5, 2.0],
            [2.5, 0.5, 2.0],
            [2.5, 1.5, 2.0],
            [3.0, 1.0, 2.0],
        ] {
            root.add_vertex(p);
        }
        root.add_face(vec![at, at + 1, at + 2, at + 3]);
        let f = root.faces.len() - 1;
        root.set_holes(f, vec![vec![at + 4, at + 5, at + 6, at + 7], vec![at + 8, at + 9, at + 10]]);
        root.set_color(f, Some([0, 0, 255].into()));

        let mut s = Scene::from_mesh(root);
        s.defs.push(def("Leg", true, leg, Vec::new()));
        let legs = vec![
            Instance { def: 0, xf: Xform::translation([0.05, 0.05, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 0, xf: Xform::translation([1.1, 0.05, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance {
                def: 0,
                xf: turn([0.0, 0.0, 1.0], 90.0, [1.125, 1.125, 0.0]).after(&Xform::translation([1.1, 1.1, 0.0])),
                hidden: false,
                layer: 0,
                paint: None,
                id: 0,
            },
            Instance { def: 0, xf: Xform::translation([0.05, 1.1, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
        ];
        s.defs.push(def("Table", false, top, legs));
        let mut shelf_def = def("Shelf 'A' \"Tür\" \\ #1 € 😀", true, shelf, Vec::new());
        shelf_def.glue = true;
        shelf_def.cut = true;
        s.defs.push(shelf_def);
        s.defs.push(def("", false, triangle, Vec::new()));
        s.root.instances = vec![
            Instance { def: 1, xf: Xform::translation([3.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 0, xf: turn([1.0, 2.0, 3.0], 37.0, [0.5, 0.5, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance {
                def: 2,
                xf: Xform::translation([0.0, 5.0, 1.0]).after(&turn([0.0, 0.0, 1.0], 90.0, [0.0; 3])),
                hidden: false,
                layer: 0,
                paint: None,
                id: 0,
            },
            Instance { def: 3, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 },
        ];

        let w = written(&s);
        assert_eq!(w.products, 5, "the model and four definitions, each once");
        assert_eq!(n(&w.text, "NEXT_ASSEMBLY_USAGE_OCCURRENCE"), 8);
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        let back = read_back(&w).scene;
        assert_same_faces(&s.root.mesh, &back.root.mesh);
        assert_eq!(back.defs.len(), s.defs.len());
        for (a, b) in s.defs.iter().zip(&back.defs) {
            assert_eq!((&a.name, a.component, a.glue, a.cut), (&b.name, b.component, b.glue, b.cut));
            assert_same_faces(&a.ctx.mesh, &b.ctx.mesh);
            assert_eq!(a.ctx.instances.len(), b.ctx.instances.len());
            for (x, y) in a.ctx.instances.iter().zip(&b.ctx.instances) {
                assert_eq!(x.def, y.def);
                assert_same_xf(&x.xf, &y.xf);
            }
        }
        assert_eq!(back.root.instances.len(), s.root.instances.len());
        for (x, y) in s.root.instances.iter().zip(&back.root.instances) {
            assert_eq!(x.def, y.def);
            assert_same_xf(&x.xf, &y.xf);
        }
        assert_same_faces(&s.flatten(), &back.flatten());
    }

    #[test]
    fn scaled_and_mirrored_copies_become_parts_of_their_own() {
        let bracket = prism(&[[0.0, 0.0], [0.3, 0.0], [0.3, 0.1], [0.1, 0.1], [0.1, 0.4], [0.0, 0.4]], &[], 0.0, 0.05);
        let mut s = Scene::default();
        s.defs.push(def("Bracket", true, bracket, Vec::new()));
        let mirror = Xform::from_fn(|p| [1.0 - p[0], p[1], p[2]]);
        let stretch = turn([0.0, 0.0, 1.0], 30.0, [0.0; 3]).after(&Xform::from_fn(|p| [2.0 * p[0], p[1] + 1.0, 0.5 * p[2]]));
        let slant = Xform::from_fn(|p| [p[0] + 0.5 * p[1], p[1] - 2.0, p[2]]);
        s.root.instances = [Xform::IDENTITY, mirror, stretch, slant]
            .iter()
            .map(|&xf| Instance { def: 0, xf, hidden: false, layer: 0, paint: None, id: 0 })
            .collect();
        let w = written(&s);
        assert_eq!(w.products, 5, "the model, the bracket, and three brackets reshaped");
        assert_eq!(w.left_out, vec!["3 scaled or mirrored copies (each written as a part of its own)".to_string()]);
        let back = read_back(&w).scene;
        assert_same_faces(&s.flatten(), &back.flatten());
        for i in &back.root.instances {
            assert!((i.xf.det() - 1.0).abs() < 1e-9, "placed by a turn and a move");
        }
        let volume = daedalus_core::inspect::signed_volume(&s.flatten());
        assert!((daedalus_core::inspect::signed_volume(&back.flatten()) - volume).abs() < 1e-9, "faces still out");
    }

    /// DAE-96: a painted copy is a part of its own for each paint, its paint on the faces with none (and on those of the
    /// copies in it with no paint of their own); copies in the same paint share one, and the save says so.
    #[test]
    fn painted_copies_become_parts_of_their_own_in_their_paint() {
        let mut box_ = cube(1.0);
        box_.set_color(0, Some([255, 0, 0].into()));
        let mut s = Scene::default();
        s.defs.push(def("Box", true, box_, Vec::new()));
        s.defs.push(def(
            "Holder",
            false,
            Mesh::new(),
            vec![Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 }],
        ));
        let copy = |def: usize, x: f64, paint: Option<[u8; 3]>| Instance {
            def,
            xf: Xform::translation([x, 0.0, 0.0]),
            hidden: false,
            layer: 0,
            paint: paint.map(Paint::from),
            id: 0,
        };
        let (blue, green) = ([0, 0, 255], [0, 255, 0]);
        s.root.instances = vec![copy(0, 0.0, None), copy(0, 2.0, Some(blue)), copy(0, 4.0, Some(blue)), copy(1, 6.0, Some(green))];
        let w = written(&s);
        assert_eq!(w.products, 5, "the model, the box, the box in blue, the holder and the box in it in green");
        assert_eq!(
            w.left_out,
            ["the paint of 3 groups and components (each written as a part of its own for each paint, the paint on its faces and \
              lines with none)"]
        );
        let back = read_back(&w).scene;
        let flat = back.flatten();
        assert_same_faces(&s.flatten(), &flat);
        let count = |c: Option<[u8; 3]>| (0..flat.faces.len()).filter(|&f| flat.color_of(f).map(|p| p.rgb) == c).count();
        assert_eq!((count(None), count(Some(blue)), count(Some(green)), count(Some([255, 0, 0]))), (5, 10, 5, 4));
    }

    #[test]
    fn a_dynamic_component_is_written_as_it_is_drawn() {
        let a = |name: &str, formula: &str| Attribute { name: name.into(), formula: formula.into(), label: None };
        let mut post = def("Post", true, cube(1.0), Vec::new());
        post.attributes = vec![a("Copies", "2"), a("X", "=COPY*1.5"), a("Material", "#00ff00")];
        let mut ghost = def("Ghost", true, cube(1.0), Vec::new());
        ghost.attributes = vec![a("Hidden", "true")];
        let mut s = Scene { defs: vec![post, ghost], ..Default::default() };
        s.root.instances = vec![
            Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 1, xf: Xform::translation([5.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
        ];
        let drawn = s.flatten();
        assert_eq!(drawn.faces.len(), 18, "three posts, no ghost");
        let w = written(&s);
        assert_eq!(w.left_out, vec!["Dynamic Component attributes (2 copies written as they are drawn now)".to_string()]);
        assert_same_faces(&drawn, &read_back(&w).scene.flatten());
    }

    /// DAE-91: a Dynamic Component copy is written whole whichever layers are off, Layer0 too, as the rest of the model is:
    /// what is on a layer that is off in it stays on that layer, and what is on Layer0 in a group inside it goes on the
    /// group's layer.
    #[test]
    fn a_dynamic_component_keeps_what_is_on_a_layer_that_is_off() {
        let a = |name: &str, formula: &str| Attribute { name: name.into(), formula: formula.into(), label: None };
        // a post (a Dynamic Component) with a face on Lids and a knob in it, a group on Knobs; its copy on Posts
        let mut post = cube(1.0);
        post.set_layer(0, 2);
        let knob = Instance { def: 1, xf: Xform::translation([0.4, 0.4, 1.0]), hidden: false, layer: 3, paint: None, id: 0 };
        let mut post = def("Post", true, post, vec![knob]);
        post.attributes = vec![a("Material", "#00ff00")];
        let mut s = Scene { defs: vec![post, def("Knob", false, cube(0.2), Vec::new())], ..Default::default() };
        s.layers.extend([Layer::new("Posts", true, 1), Layer::new("Lids", false, 2), Layer::new("Knobs", false, 3)]);
        s.root.instances = vec![Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 1, paint: None, id: 0 }];
        for layer0 in [true, false] {
            s.layers[0].visible = layer0;
            s.sync_layers();
            let w = written(&s);
            assert!(w.left_out.contains(&"Dynamic Component attributes (1 copy written as they are drawn now)".to_string()));
            let back = read_back(&w).scene;
            assert_eq!(back.layers, s.layers, "Layer0 on: {layer0}");
            assert_eq!(back.root.instances.iter().map(|i| i.layer).collect::<Vec<_>>(), [1], "the copy on Posts");
            let m = &back.defs[back.root.instances[0].def].ctx.mesh;
            let on = |l: u16| (0..m.faces.len()).filter(|&f| m.layer_of(f) == l).count();
            assert_eq!((m.faces.len(), on(0), on(2), on(3)), (12, 5, 1, 6), "the post with its lid and the knob, Layer0 on: {layer0}");
            let hidden = (0..m.faces.len()).filter(|&f| m.is_hidden(f)).count();
            assert_eq!(hidden, if layer0 { 7 } else { 12 }, "what is on a layer that is off is hidden");
        }
    }

    #[test]
    fn lengths_are_in_the_units_asked_for() {
        let m = cube(0.0254);
        for (units, unit) in [
            (Units::Millimetres, "(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.))"),
            (Units::Centimetres, "(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.CENTI.,.METRE.))"),
            (Units::Metres, "(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.))"),
            (Units::Inches, "(CONVERSION_BASED_UNIT('INCH',#"),
            (Units::FeetInches, "(CONVERSION_BASED_UNIT('INCH',#"),
        ] {
            let w = write(&Scene::from_mesh(m.clone()), &WriteOptions { units, name: "cube.step".into() }).unwrap();
            check_structure(&w.text);
            assert!(w.text.contains(unit), "{units:?}");
            assert!(w.text.contains("FILE_NAME('cube.step',"));
            assert!(w.text.contains("=PRODUCT('cube','cube','Daedalus model',"));
            let back = read_back(&w);
            assert_eq!(back.units, Some(if units == Units::FeetInches { Units::Inches } else { units }));
            assert_same_faces(&m, &back.scene.root.mesh);
        }
        let inches = write(&Scene::from_mesh(m.clone()), &WriteOptions { units: Units::Inches, name: String::new() }).unwrap().text;
        assert!(inches.contains("LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#"));
        assert!(inches.contains("CARTESIAN_POINT('',(1.,1.,1.))"), "an inch is 1.");
        let mm = write_scene(&Scene::from_mesh(m)).unwrap();
        assert!(String::from_utf8(mm).unwrap().contains("CARTESIAN_POINT('',(25.4,25.4,25.4))"));
    }

    #[test]
    fn a_face_not_flat_is_written_as_its_triangles() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.2], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        let w = written(&Scene::from_mesh(m));
        assert_eq!(w.faces, 2);
        assert_eq!(w.left_out, vec!["1 face not flat (written as triangles)".to_string()]);
        let back = read_back(&w).scene.root.mesh;
        assert_eq!(back.faces.len(), 2);
        assert_eq!(back.seams.len(), 1, "the edge between the two triangles is soft: it still looks one face");
    }

    /// Loose lines or soft edges as pairs of corner positions, in an order that survives a write and a read.
    fn pairs(m: &Mesh, list: &[[u32; 2]]) -> Vec<[[i64; 3]; 2]> {
        let mut out: Vec<[[i64; 3]; 2]> = list
            .iter()
            .map(|&[a, b]| {
                let (p, q) = (key(m.positions[a as usize]), key(m.positions[b as usize]));
                if p <= q {
                    [p, q]
                } else {
                    [q, p]
                }
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn loose_lines_and_soft_edges_come_back() {
        let mut m = cube(1.0);
        // a chain of three lines from a corner of the cube, a ring of three, three lines meeting at a point, one of no length
        let chain = [[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 1.0, 0.0]].map(|p| m.add_vertex(p));
        m.lines.extend([[0, chain[0]], [chain[0], chain[1]], [chain[1], chain[2]]]);
        let ring = [[5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [5.0, 1.0, 0.0]].map(|p| m.add_vertex(p));
        m.lines.extend([[ring[0], ring[1]], [ring[1], ring[2]], [ring[2], ring[0]]]);
        let hub = m.add_vertex([8.0, 0.0, 0.0]);
        let spokes = [[9.0, 0.0, 0.0], [8.0, 1.0, 0.0], [8.0, 0.0, 1.0]].map(|p| m.add_vertex(p));
        m.lines.extend(spokes.map(|s| [hub, s]));
        m.lines.push([hub, hub]);
        // two edges of the cube drawn smooth
        m.seams = vec![[0, 1], [5, 6]];
        let w = written(&Scene::from_mesh(m.clone()));
        assert_eq!(w.left_out, vec!["1 loose line with no length".to_string()]);
        let t = &w.text;
        assert_eq!(
            (n(t, "GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION"), n(t, "GEOMETRIC_CURVE_SET"), n(t, "POLYLINE")),
            (1, 1, 5),
            "a chain, a ring, three spokes"
        );
        let layer = t.lines().find(|l| l.contains("=PRESENTATION_LAYER_ASSIGNMENT('Soft edges',")).expect("the soft edges' layer");
        assert_eq!(layer.matches('#').count(), 3, "its own number and the two edges: {layer}");
        assert_eq!(n(t, "INVISIBILITY"), 1);
        let back = read_back(&w).scene.root.mesh;
        m.lines.pop();
        assert_eq!(pairs(&back, &back.lines), pairs(&m, &m.lines));
        assert_eq!(pairs(&back, &back.seams), pairs(&m, &m.seams));
        assert_eq!(back.positions.len(), 8 + 3 + 3 + 4, "a line meeting the cube shares its corner");
        assert_same_faces(&m, &back);
    }

    #[test]
    fn a_scaled_copy_keeps_its_soft_edges_and_lines() {
        let mut m = cube(1.0);
        m.seams = vec![[0, 1], [5, 6], [2, 6]];
        let v = m.add_vertex([2.0, 0.0, 0.0]);
        m.lines.push([1, v]);
        let mut s = Scene::default();
        s.defs.push(def("Box", true, m, Vec::new()));
        s.root.instances.push(Instance {
            def: 0,
            xf: Xform::from_fn(|p| [2.0 * p[0], p[1], 3.0 * p[2]]),
            hidden: false,
            layer: 0,
            paint: None,
            id: 0,
        });
        s.root.instances.push(Instance {
            def: 0,
            xf: Xform::from_fn(|p| [-p[0], p[1], p[2]]),
            hidden: false,
            layer: 0,
            paint: None,
            id: 0,
        });
        let w = written(&s);
        let back = read_back(&w).scene.flatten();
        let flat = s.flatten();
        assert_eq!(pairs(&back, &back.seams), pairs(&flat, &flat.seams));
        assert_eq!(pairs(&back, &back.lines), pairs(&flat, &flat.lines));
    }

    /// Each face by its corners with the layer it is on, and each edge and loose line on a layer besides Layer0 by its ends
    /// with that layer: in an order that survives a write and a read.
    type OnLayers = (Vec<(Vec<[i64; 3]>, u16)>, Vec<([[i64; 3]; 2], u16)>);

    fn on_layers(m: &Mesh) -> OnLayers {
        let mut faces: Vec<(Vec<[i64; 3]>, u16)> = (0..m.faces.len())
            .map(|f| {
                let mut c: Vec<[i64; 3]> = m.faces[f].iter().map(|&v| key(m.positions[v as usize])).collect();
                c.sort_unstable();
                (c, m.layer_of(f))
            })
            .collect();
        faces.sort_unstable();
        let mut edges: Vec<([[i64; 3]; 2], u16)> =
            m.edge_layers.iter().map(|&(e, l)| (pairs(m, &[e])[0], l)).filter(|&(_, l)| l != 0).collect();
        edges.sort_unstable();
        (faces, edges)
    }

    /// DAE-91: the model's layers are written as STEP's own, each listing the faces, edges, loose lines and copies on it, its
    /// colour in its description and made invisible when it is off; they come back as they were.
    #[test]
    fn layers_come_back_with_what_is_on_them() {
        let mut s = Scene::default();
        s.layers.push(Layer { name: "Walls".into(), visible: true, color: [200, 30, 40] });
        s.layers.push(Layer::new("Doors", false, 2));
        s.layers.push(Layer::new("Floor", true, 3));
        // a component with a face of its own on Floor, a copy of it on Walls and another on Doors
        let mut post = cube(0.5);
        post.set_layer(2, 3);
        s.defs.push(def("Post", true, post, Vec::new()));
        s.root.instances = vec![
            Instance { def: 0, xf: Xform::translation([2.0, 0.0, 0.0]), hidden: false, layer: 1, paint: None, id: 0 },
            Instance { def: 0, xf: Xform::translation([4.0, 0.0, 0.0]), hidden: false, layer: 2, paint: None, id: 0 },
        ];
        // loose faces: the top and bottom of a cube on Floor, the rest on Layer0; an edge of the top on Floor with it, an
        // edge of the bottom on Walls without it; a loose line on Doors running on into one on Layer0
        let mut root = cube(1.0);
        root.set_layer(0, 3);
        root.set_layer(1, 3);
        root.set_edge_layer(4, 5, 3);
        root.set_edge_layer(0, 1, 1);
        let a = root.add_vertex([0.0, -1.0, 0.0]);
        let b = root.add_vertex([0.0, -2.0, 0.0]);
        root.lines.extend([[0, a], [a, b]]);
        root.set_edge_layer(0, a, 2);
        s.root.mesh = root;
        s.sync_layers();

        let w = written(&s);
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        let t = &w.text;
        assert_eq!(n(t, "PRESENTATION_LAYER_ASSIGNMENT"), 3, "Layer0, on and in the colour it was given, is not written");
        assert!(t.contains("=PRESENTATION_LAYER_ASSIGNMENT('Walls','Daedalus layer 200 30 40',("), "{t}");
        let doors = t.lines().find(|l| l.contains("=PRESENTATION_LAYER_ASSIGNMENT('Doors',")).expect("the Doors layer");
        let doors = doors.split('=').next().unwrap();
        assert!(t.contains(&format!("=INVISIBILITY(({doors}));")), "Doors is off");
        assert_eq!(n(t, "POLYLINE"), 2, "a loose line is chained only along its own layer");

        let back = read_back(&w).scene;
        assert_eq!(back.layers, s.layers, "names, colours, and which are off");
        assert_eq!(back.root.instances.iter().map(|i| i.layer).collect::<Vec<_>>(), [1, 2], "each copy on its own layer");
        assert_eq!(on_layers(&back.root.mesh), on_layers(&s.root.mesh));
        assert_eq!(on_layers(&back.defs[0].ctx.mesh), on_layers(&s.defs[0].ctx.mesh));
        assert_eq!(back.root.mesh.layers_off, [2], "what is on Doors is hidden");
        assert_eq!(back.flatten().faces.len(), 6 + 6, "the loose cube and the copy on Walls are shown");
        assert_same_faces(&s.root.mesh, &back.root.mesh);
    }

    /// DAE-91: Layer0 is written as a layer only when it is off or has a colour of its own; a layer with nothing on it cannot
    /// be written (a STEP layer lists what is on it), Layer0 off or recoloured either, and the save says so.
    #[test]
    fn layer0_is_written_when_it_is_off_or_recoloured_and_an_empty_layer_is_named() {
        let mut s = Scene::from_mesh(cube(1.0));
        s.layers.push(Layer::new("Spare", true, 1));
        let w = written(&s);
        assert_eq!(n(&w.text, "PRESENTATION_LAYER_ASSIGNMENT"), 0);
        assert_eq!(w.left_out, ["1 empty layer (STEP keeps a layer only with something on it)"]);
        assert_eq!(read_back(&w).scene.layers.len(), 1);
        s.layers[0].visible = false;
        s.sync_layers();
        let back = read_back(&written(&s)).scene;
        assert!(!back.layers[0].visible, "Layer0 is off");
        assert_eq!((back.layers.len(), back.root.mesh.faces.len()), (1, 6));
        assert!((0..6).all(|f| back.root.mesh.is_hidden(f)), "what is on it is hidden");
        s.layers[0] = Layer { name: LAYER0.into(), visible: true, color: [1, 2, 3] };
        s.sync_layers();
        let back = read_back(&written(&s)).scene;
        assert_eq!(back.layers[0], s.layers[0]);
        // everything on Spare: Layer0 holds nothing, so recoloured or off it is named, and comes back as a new one
        (0..6).for_each(|f| s.root.mesh.set_layer(f, 1));
        let empty = ["1 empty layer (STEP keeps a layer only with something on it)"];
        let w = written(&s);
        assert_eq!(w.left_out, empty, "recoloured");
        assert_eq!(read_back(&w).scene.layers[0], Layer::new(LAYER0, true, 0));
        s.layers[0] = Layer::new(LAYER0, false, 0);
        s.sync_layers();
        assert_eq!(written(&s).left_out, empty, "off");
        s.layers[0].visible = true;
        s.sync_layers();
        assert!(written(&s).left_out.is_empty(), "as it is given: nothing to say");
    }

    #[test]
    fn wireframe_and_hidden_edges_from_another_program_read() {
        // a square face whose edge along x is in a layer made invisible, a line trimmed by parameters, a whole circle, a
        // polyline, and a point
        let text = format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#4),#2);
#4=SHELL_BASED_SURFACE_MODEL('',(#5));
#5=OPEN_SHELL('',(#10));
#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=PLANE('',#14);
#13=EDGE_LOOP('',(#20,#21,#22,#23));
#14=AXIS2_PLACEMENT_3D('',#40,$,$);
#20=ORIENTED_EDGE('',*,*,#30,.T.);
#21=ORIENTED_EDGE('',*,*,#31,.T.);
#22=ORIENTED_EDGE('',*,*,#32,.T.);
#23=ORIENTED_EDGE('',*,*,#33,.T.);
#30=EDGE_CURVE('',#50,#51,#60,.T.);
#31=EDGE_CURVE('',#51,#52,#60,.T.);
#32=EDGE_CURVE('',#52,#53,#60,.T.);
#33=EDGE_CURVE('',#53,#50,#60,.T.);
#40=CARTESIAN_POINT('',(0.,0.,0.));
#41=CARTESIAN_POINT('',(10.,0.,0.));
#42=CARTESIAN_POINT('',(10.,10.,0.));
#43=CARTESIAN_POINT('',(0.,10.,0.));
#50=VERTEX_POINT('',#40);
#51=VERTEX_POINT('',#41);
#52=VERTEX_POINT('',#42);
#53=VERTEX_POINT('',#43);
#60=LINE('',#40,#61);
#61=VECTOR('',#62,1.);
#62=DIRECTION('',(1.,0.,0.));
#70=PRESENTATION_LAYER_ASSIGNMENT('construction','',(#30));
#71=INVISIBILITY((#70));
#80=GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION('',(#81),#2);
#81=GEOMETRIC_SET('',(#82,#84,#86,#43));
#82=TRIMMED_CURVE('',#60,(PARAMETER_VALUE(20.)),(PARAMETER_VALUE(25.)),.T.,.PARAMETER.);
#84=CIRCLE('',#85,2.);
#85=AXIS2_PLACEMENT_3D('',#42,$,$);
#86=POLYLINE('',(#41,#87,#88));
#87=CARTESIAN_POINT('',(20.,10.,0.));
#88=CARTESIAN_POINT('',(20.,20.,0.));
{TAIL}"
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        assert_eq!(pairs(m, &m.seams), vec![[key([0.0; 3]), key([0.01, 0.0, 0.0])]], "the hidden edge is soft");
        assert_eq!(r.scene.layers.len(), 1, "an invisible layer of edges alone gives soft edges, not a layer");
        // 1 line + 24 round the circle + 2 of the polyline
        assert_eq!(m.lines.len(), 1 + 24 + 2);
        let line = pairs(m, &m.lines[..1]);
        assert_eq!(line, vec![[key([0.02, 0.0, 0.0]), key([0.025, 0.0, 0.0])]]);
        assert!(
            m.lines[1..25].iter().flatten().all(|&v| (length(sub(m.positions[v as usize], [0.01, 0.01, 0.0])) - 0.002).abs() < 1e-12),
            "round the circle"
        );
    }

    #[test]
    fn a_face_listing_a_hole_first_is_written_the_right_way_round() {
        // as some converted faces are: a small square given as the outline, the big one round it as the "hole"
        let mut m = Mesh::new();
        for p in [
            [4.0, 4.0, 0.0],
            [5.0, 4.0, 0.0],
            [5.0, 5.0, 0.0],
            [4.0, 5.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 9.0, 0.0],
            [9.0, 9.0, 0.0],
            [9.0, 0.0, 0.0],
        ] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.set_holes(0, vec![vec![4, 5, 6, 7]]);
        let w = written(&Scene::from_mesh(m));
        // the big square, clockwise from above, is the outline: the face faces down, the small square its hole
        assert!(w.text.contains("DIRECTION('',(0.,0.,-1.))"));
        let back = read_back(&w).scene.root.mesh;
        let mut want = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [0.0, 9.0, 0.0],
            [9.0, 9.0, 0.0],
            [9.0, 0.0, 0.0],
            [4.0, 4.0, 0.0],
            [5.0, 4.0, 0.0],
            [5.0, 5.0, 0.0],
            [4.0, 5.0, 0.0],
        ] {
            want.add_vertex(p);
        }
        want.add_face(vec![0, 1, 2, 3]);
        want.set_holes(0, vec![vec![4, 5, 6, 7]]);
        assert_same_faces(&want, &back);
    }

    #[test]
    fn a_face_a_few_micrometres_off_flat_stays_one_face() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 5e-6], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        let w = written(&Scene::from_mesh(m.clone()));
        assert!(w.left_out.is_empty(), "{:?}", w.left_out);
        assert_same_faces(&m, &read_back(&w).scene.root.mesh);
    }

    #[test]
    fn what_step_cannot_hold_is_listed() {
        let mut m = cube(1.0);
        let v = m.add_vertex([3.0, 0.0, 0.0]);
        m.lines.push([0, v]);
        m.seams.push([0, 1]);
        m.set_color(0, Some(Paint { rgb: [10, 20, 30], texture: Some(0) }));
        m.set_edge_color(0, v, Some([255, 0, 0]));
        let mut s = Scene::from_mesh(m);
        s.notes.guides.push(Guide::Point([1.0, 2.0, 3.0]));
        s.textures.push(Texture { name: "Brick".into(), path: "/brick.png".into(), size: [1.0, 1.0] });
        s.defs.push(def("Spare", true, cube(1.0), Vec::new()));
        let w = written(&s);
        assert_eq!(
            w.left_out,
            vec![
                "1 guide",
                "1 texture (the faces keep their colours)",
                "1 group or component placed nowhere",
                "the colours of 1 line or edge"
            ]
        );
        assert_eq!(w.products, 1, "the spare component is not written");
        let back = read_back(&w).scene.root.mesh;
        assert_eq!(back.color_of(0).map(|c| c.rgb), Some([10, 20, 30]), "a textured face keeps its colour");
        assert_eq!((back.lines.len(), back.seams.len()), (1, 1), "the loose line and the soft edge are kept");
    }

    #[test]
    fn numbers_and_text_read_back_as_written() {
        assert_eq!([real(1.0), real(-0.25), real(0.0), real(-0.0), real(100.0)], ["1.", "-0.25", "0.", "0.", "100."]);
        assert_eq!([real(1.5e-12), real(1e-12), real(2.5e20)], ["1.5E-12", "1.E-12", "2.5E20"]);
        for x in [1.0, -0.25, 0.1 + 0.2, 1.0 / 3.0, 1.5e-12, 1e-300, 6.02e23, -123456.789, 25.4] {
            let t = real(x);
            assert_eq!(Lexer { s: t.as_bytes(), i: 0 }.param(0).unwrap(), P::Real(x), "{t}");
        }
        for t in ["plain", "it's", "back\\slash", "Tür", "€ and 😀", "a line\nbreak", ""] {
            let s = string(t);
            assert!(s.bytes().all(|b| (0x20..0x7f).contains(&b)), "{s}");
            assert_eq!(Lexer { s: s.as_bytes(), i: 0 }.param(0).unwrap(), P::Str(t.into()));
        }
        assert_eq!(string("Tür €😀"), "'T\\X2\\00FC\\X0\\r \\X2\\20AC\\X0\\\\X4\\0001F600\\X0\\'");
        // as other programs write it: \X\ and \S\ for ISO 8859-1, and plain UTF-8
        let other = "'caf\\X\\E9 caf\\S\\i caf\u{e9}'";
        assert_eq!(Lexer { s: other.as_bytes(), i: 0 }.param(0).unwrap(), P::Str("café café café".into()));
        assert_eq!(
            Lexer { s: b"LENGTH_MEASURE(1.E-07)", i: 0 }.param(0).unwrap(),
            P::Typed("LENGTH_MEASURE".into(), Box::new(P::Real(1e-7)))
        );
    }

    #[test]
    fn dates_count_from_1970() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
        assert_eq!(civil(10_957), (2000, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_765), (2026, 11, 8));
    }

    #[test]
    fn step_files_save_and_open_by_their_ending() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("daedalus-step-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Scene::from_mesh(cube(1.0));
        s.defs.push(def("Box", true, cube(0.5), Vec::new()));
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([2.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        for name in ["model.step", "model.STP"] {
            let path = dir.join(name);
            crate::save_scene(&s, &path).unwrap();
            let back = crate::open_scene(&path).unwrap();
            assert_eq!(back.defs.len(), 1);
            assert_same_faces(&s.flatten(), &back.flatten());
            assert_eq!(crate::import_mesh(&path).unwrap().faces.len(), 12);
            crate::export_mesh(&cube(2.0), &path).unwrap();
            assert_eq!(crate::open_scene(&path).unwrap().root.mesh.faces.len(), 6);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const HEAD: &str = "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n";
    const TAIL: &str = "ENDSEC;\nEND-ISO-10303-21;\n";

    /// A tetrahedron (an inch along each axis) placed twice in an assembly, written in other programs' ways: inches, an
    /// AP203 schema, a FACE_SURFACE, a bound reversed, a plane facing in with same_sense false, a loop the wrong way round, a
    /// polyline edge stored the other way, a usage naming its shapes the other way round, a colour on the solid and another
    /// over-riding it on one face, comments and an entity over two lines.
    const FOREIGN: &str = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('a part from elsewhere'),'2;1');
FILE_NAME('tri.stp','2020-01-01T00:00:00',('someone'),(''),'other','other','');
FILE_SCHEMA(('CONFIG_CONTROL_DESIGN'));
ENDSEC;
DATA;
/* lengths in inches */
#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#1);
#3=DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.);
#4=(CONVERSION_BASED_UNIT('INCH',#2)LENGTH_UNIT()NAMED_UNIT(#3));
#5=(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));
#6=(NAMED_UNIT(*)SI_UNIT($,.STERADIAN.)SOLID_ANGLE_UNIT());
#7=UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06),#4,'distance_accuracy_value','');
#8=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#7))
   GLOBAL_UNIT_ASSIGNED_CONTEXT((#4,#5,#6))REPRESENTATION_CONTEXT('',''));
#10=APPLICATION_CONTEXT('configuration controlled 3d designs of mechanical parts and assemblies');
#11=PRODUCT_CONTEXT('',#10,'mechanical');
#12=PRODUCT_DEFINITION_CONTEXT('part definition',#10,'design');
#13=PRODUCT('ASM-001','Assembly','',(#11));
#14=PRODUCT_DEFINITION_FORMATION_WITH_SPECIFIED_SOURCE('','',#13,.NOT_KNOWN.);
#15=PRODUCT_DEFINITION('design','',#14,#12);
#16=PRODUCT_DEFINITION_SHAPE('','',#15);
#17=SHAPE_DEFINITION_REPRESENTATION(#16,#18);
#18=SHAPE_REPRESENTATION('',(#19,#20,#21),#8);
#19=AXIS2_PLACEMENT_3D('',#22,$,$);
#20=AXIS2_PLACEMENT_3D('',#22,$,$);
#21=AXIS2_PLACEMENT_3D('',#23,#24,#25);
#22=CARTESIAN_POINT('',(0.,0.,0.));
#23=CARTESIAN_POINT('',(10.,0.,0.));
#24=DIRECTION('',(0.,0.,1.));
#25=DIRECTION('',(0.,1.,0.));
#30=PRODUCT('TRI-7','','',(#11));
#31=PRODUCT_DEFINITION_FORMATION('','',#30);
#32=PRODUCT_DEFINITION('design','',#31,#12);
#33=PRODUCT_DEFINITION_SHAPE('','',#32);
#34=SHAPE_DEFINITION_REPRESENTATION(#33,#35);
#35=SHAPE_REPRESENTATION('',(#36),#8);
#36=AXIS2_PLACEMENT_3D('',#22,$,$);
#37=SHAPE_REPRESENTATION_RELATIONSHIP('','',#38,#35);
#38=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#40,#36),#8);
/* placed twice; the first usage names its two shapes the other way round */
#50=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','','',#15,#32,$);
#51=PRODUCT_DEFINITION_SHAPE('','',#50);
#52=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#53,#51);
#53=(REPRESENTATION_RELATIONSHIP('','',#18,#35)REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#54)SHAPE_REPRESENTATION_RELATIONSHIP());
#54=ITEM_DEFINED_TRANSFORMATION('','',#20,#36);
#55=NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','','',#15,#32,$);
#56=PRODUCT_DEFINITION_SHAPE('','',#55);
#57=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#58,#56);
#58=(REPRESENTATION_RELATIONSHIP('','',#35,#18)REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#59)SHAPE_REPRESENTATION_RELATIONSHIP());
#59=ITEM_DEFINED_TRANSFORMATION('','',#36,#21);
#40=MANIFOLD_SOLID_BREP('tri',#41);
#41=CLOSED_SHELL('',(#200,#210,#220,#230));
#60=VERTEX_POINT('',#22);
#61=VERTEX_POINT('',#62);
#62=CARTESIAN_POINT('',(1.,0.,0.));
#63=VERTEX_POINT('',#64);
#64=CARTESIAN_POINT('',(0.,1.,0.));
#65=VERTEX_POINT('',#66);
#66=CARTESIAN_POINT('',(0.,0.,1.));
#67=CARTESIAN_POINT('',(0.5,0.5,0.));
#70=DIRECTION('',(1.,0.,0.));
#71=DIRECTION('',(-1.,0.,1.));
#72=DIRECTION('',(0.,-1.,1.));
#80=EDGE_CURVE('',#60,#61,#81,.T.);
#81=LINE('',#22,#82);
#82=VECTOR('',#70,1.);
#83=EDGE_CURVE('',#60,#63,#84,.T.);
#84=LINE('',#22,#85);
#85=VECTOR('',#25,1.);
#86=EDGE_CURVE('',#60,#65,#87,.T.);
#87=LINE('',#22,#88);
#88=VECTOR('',#24,1.);
/* from the third corner to the second, along a polyline that runs the other way */
#89=EDGE_CURVE('',#63,#61,#90,.F.);
#90=POLYLINE('',(#62,#67,#64));
#91=EDGE_CURVE('',#61,#65,#92,.T.);
#92=LINE('',#62,#93);
#93=VECTOR('',#71,1.4142135623730951);
#94=EDGE_CURVE('',#63,#65,#95,.T.);
#95=LINE('',#64,#96);
#96=VECTOR('',#72,1.4142135623730951);
/* the bottom: its plane faces up, the face down; its loop runs counter-clockwise from above and its bound reverses it */
#200=ADVANCED_FACE('',(#201),#203,.F.);
#201=FACE_OUTER_BOUND('',#202,.F.);
#202=EDGE_LOOP('',(#300,#301,#302));
#300=ORIENTED_EDGE('',*,*,#80,.T.);
#301=ORIENTED_EDGE('',*,*,#89,.F.);
#302=ORIENTED_EDGE('',*,*,#83,.F.);
#203=PLANE('',#204);
#204=AXIS2_PLACEMENT_3D('',#22,#24,#70);
/* the front (y = 0): a FACE_SURFACE with a plain FACE_BOUND */
#210=FACE_SURFACE('',(#211),#213,.T.);
#211=FACE_BOUND('',#212,.T.);
#212=EDGE_LOOP('',(#310,#311,#312));
#310=ORIENTED_EDGE('',*,*,#80,.T.);
#311=ORIENTED_EDGE('',*,*,#91,.T.);
#312=ORIENTED_EDGE('',*,*,#86,.F.);
#213=PLANE('',#214);
#214=AXIS2_PLACEMENT_3D('',#22,#215,#70);
#215=DIRECTION('',(0.,-1.,0.));
/* the side (x = 0): its loop runs the wrong way round for its plane */
#220=ADVANCED_FACE('',(#221),#223,.T.);
#221=FACE_OUTER_BOUND('',#222,.T.);
#222=EDGE_LOOP('',(#320,#321,#322));
#320=ORIENTED_EDGE('',*,*,#83,.T.);
#321=ORIENTED_EDGE('',*,*,#94,.T.);
#322=ORIENTED_EDGE('',*,*,#86,.F.);
#223=PLANE('',#224);
#224=AXIS2_PLACEMENT_3D('',#22,#225,#25);
#225=DIRECTION('',(-1.,0.,0.));
/* the slanted face */
#230=ADVANCED_FACE('',(#231),#233,.T.);
#231=FACE_OUTER_BOUND('',#232,.T.);
#232=EDGE_LOOP('',(#330,#331,#332));
#330=ORIENTED_EDGE('',*,*,#89,.F.);
#331=ORIENTED_EDGE('',*,*,#94,.T.);
#332=ORIENTED_EDGE('',*,*,#91,.F.);
#233=PLANE('',#234);
#234=AXIS2_PLACEMENT_3D('',#62,#235,$);
#235=DIRECTION('',(1.,1.,1.));
/* red all over, the slanted face blue */
#120=STYLED_ITEM('',(#121),#40);
#121=PRESENTATION_STYLE_ASSIGNMENT((#122));
#122=SURFACE_STYLE_USAGE(.BOTH.,#123);
#123=SURFACE_SIDE_STYLE('',(#124));
#124=SURFACE_STYLE_FILL_AREA(#125);
#125=FILL_AREA_STYLE('',(#126));
#126=FILL_AREA_STYLE_COLOUR('',#127);
#127=DRAUGHTING_PRE_DEFINED_COLOUR('red');
#130=OVER_RIDING_STYLED_ITEM('',(#131),#230,#120);
#131=PRESENTATION_STYLE_ASSIGNMENT((#132));
#132=SURFACE_STYLE_USAGE(.BOTH.,#133);
#133=SURFACE_SIDE_STYLE('',(#134));
#134=SURFACE_STYLE_RENDERING(.NORMAL_SHADING.,#135);
#135=COLOUR_RGB('',0.,0.,1.);
#136=MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',(#120,#130),#8);
ENDSEC;
END-ISO-10303-21;
"#;

    #[test]
    fn a_flat_faced_assembly_from_another_program_reads() {
        let r = read(FOREIGN.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        assert_eq!(r.notes, vec!["1 face whose loops ran against the plane (turned to match)".to_string()]);
        assert_eq!(r.units, Some(Units::Inches));
        let s = &r.scene;
        assert!(s.root.mesh.faces.is_empty());
        assert_eq!(s.defs.len(), 1);
        assert_eq!((s.defs[0].name.as_str(), s.defs[0].component), ("TRI-7", true), "a product with no name goes by its id");
        // placed as they were: where it was drawn, and turned a quarter about z and moved 10 inches along x
        assert_eq!(s.root.instances.len(), 2);
        assert_same_xf(&s.root.instances[0].xf, &Xform::IDENTITY);
        assert_same_xf(&s.root.instances[1].xf, &Xform([[0.0, -1.0, 0.0, 0.254], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]));
        let inch = 0.0254;
        let red = Some([255, 0, 0]);
        let mut tri = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [inch, 0.0, 0.0], [0.0, inch, 0.0], [0.0, 0.0, inch], [inch / 2.0, inch / 2.0, 0.0]] {
            tri.add_vertex(p);
        }
        // the polyline's middle corner is on the bottom and on the slanted face
        for (f, c) in [(vec![2, 4, 1, 0], red), (vec![0, 1, 3], red), (vec![3, 2, 0], red), (vec![1, 4, 2, 3], Some([0, 0, 255]))] {
            tri.add_face(f);
            let k = tri.faces.len() - 1;
            tri.set_color(k, c.map(Paint::from));
        }
        assert_same_faces(&tri, &s.defs[0].ctx.mesh);
        assert!((daedalus_core::inspect::signed_volume(&s.defs[0].ctx.mesh) - inch.powi(3) / 6.0).abs() < 1e-15, "facing out");
        assert_eq!(read_scene(FOREIGN.as_bytes()).unwrap().flatten().faces.len(), 8);
        // a corner too large for a number (it reads as infinity) and the file is refused, not opened with it
        let huge = FOREIGN.replace("#62=CARTESIAN_POINT('',(1.,0.,0.));", "#62=CARTESIAN_POINT('',(1E400,0.,0.));");
        assert_ne!(huge, FOREIGN);
        let e = read(huge.as_bytes()).expect_err("refused").to_string();
        assert!(e.contains("not a finite number"), "{e}");
    }

    /// DAE-91: another program's layers are layers of the model: a solid on one has its faces and edges on it, a copy whose
    /// placement is on one is on it, and one made invisible is off.
    #[test]
    fn layers_from_another_program_read() {
        let end = "ENDSEC;\nEND-ISO-10303-21;";
        let text = FOREIGN.replace(
            end,
            &format!(
                "#140=PRESENTATION_LAYER_ASSIGNMENT('Bodies','',(#40));
#141=PRESENTATION_LAYER_ASSIGNMENT('Parked','',(#21));
#142=INVISIBILITY((#141));
{end}"
            ),
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let s = &r.scene;
        assert_eq!(
            s.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect::<Vec<_>>(),
            [(LAYER0, true), ("Bodies", true), ("Parked", false)]
        );
        let tri = &s.defs[0].ctx.mesh;
        assert!((0..tri.faces.len()).all(|f| tri.layer_of(f) == 1), "the solid's faces");
        assert!(tri.edges().iter().all(|&(a, b)| tri.edge_layer(a, b) == 1), "and its edges");
        assert_eq!(s.root.instances.iter().map(|i| i.layer).collect::<Vec<_>>(), [0, 2], "the copy placed at #21");
        assert_eq!(s.flatten().faces.len(), 4, "the copy on the layer that is off is hidden");
    }

    #[test]
    fn curved_faces_are_named_not_dropped() {
        let text = format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#4),#2);
#4=SHELL_BASED_SURFACE_MODEL('',(#5));
#5=OPEN_SHELL('',(#10,#20,#30,#40,#42,#44));
#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=PLANE('',#14);
#13=POLY_LOOP('',(#50,#51,#52,#53));
#14=AXIS2_PLACEMENT_3D('',#50,$,$);
#20=ADVANCED_FACE('',(#21),#22,.T.);
#21=FACE_OUTER_BOUND('',#13,.T.);
#22=SURFACE_OF_REVOLUTION('',#13,#14);
#30=ADVANCED_FACE('',(#21),#31,.T.);
#31=(BOUNDED_SURFACE()B_SPLINE_SURFACE(1,1,((#50,#51),(#53,#52)),.UNSPECIFIED.,.F.,.F.,.F.)B_SPLINE_SURFACE_WITH_KNOTS((2,2),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.)GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_SURFACE(((1.,1.),(1.,1.)))REPRESENTATION_ITEM('')SURFACE());
#40=ADVANCED_FACE('',(#21),#41,.T.);
#41=SURFACE_OF_REVOLUTION('',#13,#14);
#42=ADVANCED_FACE('',(#21),#43,.T.);
#43=OFFSET_SURFACE('',#41,1.,.F.);
#44=ADVANCED_FACE('',(#21),#45,.T.);
#45=RECTANGULAR_TRIMMED_SURFACE('',#41,0.,1.,0.,1.,.T.,.T.);
#50=CARTESIAN_POINT('',(0.,0.,0.));
#51=CARTESIAN_POINT('',(10.,0.,0.));
#52=CARTESIAN_POINT('',(10.,10.,0.));
#53=CARTESIAN_POINT('',(0.,10.,0.));
{TAIL}"
        );
        let r = read(text.as_bytes()).unwrap();
        // the flat face is read, and the B-spline face as two triangles on it; a surface of revolution of a loop is no
        // surface, and named for what in it is not read, a surface offset from one as that one is, and one trimmed with
        // its trim
        assert_eq!(r.scene.root.mesh.faces.len(), 3);
        let unread = "3 faces on SURFACE_OF_REVOLUTION that could not be read (a swept curve of type POLY_LOOP)";
        let trimmed =
            "1 face on SURFACE_OF_REVOLUTION in a RECTANGULAR_TRIMMED_SURFACE that could not be read (a swept curve of type POLY_LOOP)";
        assert_eq!(r.skipped, vec![trimmed.to_string(), unread.to_string()]);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        let e = read_scene(text.as_bytes()).unwrap_err().to_string();
        assert!(e.contains(unread), "{e}");
    }

    #[test]
    fn a_b_spline_face_faces_the_way_its_sense_on_the_surface_says() {
        // the loop runs round +z; the surface's own normal is -z (S_u x S_v: +y x +x), so same_sense is .F.: the face faces +z
        let face = |same: &str, oriented: bool| {
            let shell = if oriented { "#5=OPEN_SHELL('',(#9));\n#9=ORIENTED_FACE('',*,#10,.F.);" } else { "#5=OPEN_SHELL('',(#10));" };
            let text = format!(
                "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#4),#2);
#4=SHELL_BASED_SURFACE_MODEL('',(#5));
{shell}
#10=ADVANCED_FACE('',(#11),#31,{same});
#11=FACE_OUTER_BOUND('',#13,.T.);
#13=POLY_LOOP('',(#50,#51,#52,#53));
#31=(BOUNDED_SURFACE()B_SPLINE_SURFACE(1,1,((#50,#51),(#53,#52)),.UNSPECIFIED.,.F.,.F.,.F.)B_SPLINE_SURFACE_WITH_KNOTS((2,2),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.)GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_SURFACE(((1.,1.),(1.,1.)))REPRESENTATION_ITEM('')SURFACE());
#50=CARTESIAN_POINT('',(0.,0.,0.));
#51=CARTESIAN_POINT('',(10.,0.,0.));
#52=CARTESIAN_POINT('',(10.,10.,0.));
#53=CARTESIAN_POINT('',(0.,10.,0.));
{TAIL}"
            );
            let m = read(text.as_bytes()).unwrap().scene.root.mesh;
            // a flat patch: two triangles on it
            assert_eq!(m.faces.len(), 2);
            m.faces.iter().map(|f| area_normal(&m.positions, f)[2]).sum::<f64>()
        };
        assert!(face(".F.", false) > 0.0, "against its surface, as its loop runs: facing +z");
        assert!(face(".F.", true) < 0.0, "used turned: turned");
        // a file whose loop and sense disagree: the sense wins, as on every curved surface
        assert!(face(".T.", false) < 0.0, "along its surface: facing -z");
    }

    #[test]
    fn circles_and_arcs_come_in_segments() {
        // a disc bounded by one whole circle, and a half disc whose arc is written twice: along the circle, and against it
        let text = format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#4),#2);
#4=SHELL_BASED_SURFACE_MODEL('',(#5,#6,#7));
#5=OPEN_SHELL('',(#10));
#6=OPEN_SHELL('',(#30));
#7=OPEN_SHELL('',(#40));
#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=PLANE('',#14);
#13=EDGE_LOOP('',(#15));
#14=AXIS2_PLACEMENT_3D('',#20,#21,#22);
#15=ORIENTED_EDGE('',*,*,#16,.T.);
#16=EDGE_CURVE('',#17,#17,#18,.T.);
#17=VERTEX_POINT('',#19);
#18=CIRCLE('',#14,5.);
#19=CARTESIAN_POINT('',(15.,10.,0.));
#20=CARTESIAN_POINT('',(10.,10.,0.));
#21=DIRECTION('',(0.,0.,1.));
#22=DIRECTION('',(1.,0.,0.));
#23=VERTEX_POINT('',#24);
#24=CARTESIAN_POINT('',(5.,10.,0.));
#25=EDGE_CURVE('',#23,#17,#26,.T.);
#26=LINE('',#24,#27);
#27=VECTOR('',#22,10.);
#30=ADVANCED_FACE('',(#31),#12,.T.);
#31=FACE_OUTER_BOUND('',#32,.T.);
#32=EDGE_LOOP('',(#33,#34));
#33=ORIENTED_EDGE('',*,*,#35,.T.);
#34=ORIENTED_EDGE('',*,*,#25,.T.);
#35=EDGE_CURVE('',#17,#23,#18,.T.);
#40=ADVANCED_FACE('',(#41),#12,.T.);
#41=FACE_OUTER_BOUND('',#42,.T.);
#42=EDGE_LOOP('',(#43,#44));
#43=ORIENTED_EDGE('',*,*,#45,.F.);
#44=ORIENTED_EDGE('',*,*,#25,.T.);
#45=EDGE_CURVE('',#23,#17,#18,.F.);
{TAIL}"
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(m.faces.len(), 3);
        let at = |v: u32| m.positions[v as usize];
        let centre = [0.01, 0.01, 0.0];
        assert_eq!(m.faces[0].len(), 24, "a whole circle in 24 segments");
        assert!(m.faces[0].iter().all(|&v| (length(sub(at(v), centre)) - 0.005).abs() < 1e-12));
        assert!(area_normal(&m.positions, &m.faces[0])[2] > 0.0, "counter-clockwise about its plane");
        // half a turn in 12 segments, over the top, the same both ways of writing it
        for f in [1, 2] {
            assert_eq!(m.faces[f].len(), 13);
            assert!(m.faces[f].iter().all(|&v| at(v)[1] >= 0.01 - 1e-12));
            assert!(area_normal(&m.positions, &m.faces[f])[2] > 0.0);
        }
        let (one, other) = (corners(m, &m.faces[1]), corners(m, &m.faces[2]));
        assert!(one.iter().zip(&other).all(|(p, q)| length(sub(*p, *q)) < 1e-15), "{one:?} {other:?}");
    }

    #[test]
    fn mapped_items_become_copies_of_a_component() {
        // a triangle's representation mapped twice into a product's shape: moved 10 mm along x, and doubled in size at y = 10 mm
        let text = format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=PRODUCT('P','Plate','',());
#4=PRODUCT_DEFINITION_FORMATION('','',#3);
#5=PRODUCT_DEFINITION('design','',#4,$);
#6=PRODUCT_DEFINITION_SHAPE('','',#5);
#7=SHAPE_DEFINITION_REPRESENTATION(#6,#8);
#8=SHAPE_REPRESENTATION('',(#9,#10),#2);
#9=MAPPED_ITEM('',#11,#13);
#10=MAPPED_ITEM('',#11,#20);
#11=REPRESENTATION_MAP(#12,#30);
#12=AXIS2_PLACEMENT_3D('',#40,$,$);
#13=AXIS2_PLACEMENT_3D('',#41,$,$);
#20=CARTESIAN_TRANSFORMATION_OPERATOR_3D('','','',$,$,#42,2.,$);
#30=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('Tile',(#31),#2);
#31=SHELL_BASED_SURFACE_MODEL('',(#32));
#32=OPEN_SHELL('',(#33));
#33=FACE_SURFACE('',(#34),#35,.T.);
#34=FACE_OUTER_BOUND('',#36,.T.);
#35=PLANE('',#12);
#36=POLY_LOOP('',(#40,#43,#44));
#40=CARTESIAN_POINT('',(0.,0.,0.));
#41=CARTESIAN_POINT('',(10.,0.,0.));
#42=CARTESIAN_POINT('',(0.,10.,0.));
#43=CARTESIAN_POINT('',(1.,0.,0.));
#44=CARTESIAN_POINT('',(0.,1.,0.));
#50=PRESENTATION_LAYER_ASSIGNMENT('Large','',(#10));
{TAIL}"
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let s = &r.scene;
        assert_eq!(s.defs.len(), 1, "the mapped representation, read once");
        assert_eq!((s.defs[0].name.as_str(), s.defs[0].component, s.defs[0].ctx.mesh.faces.len()), ("Tile", true, 1));
        assert_eq!(s.root.instances.len(), 2);
        assert_eq!(s.root.instances.iter().map(|i| i.layer).collect::<Vec<_>>(), [0, 1], "the second copy on its layer");
        assert_same_xf(&s.root.instances[0].xf, &Xform::translation([0.01, 0.0, 0.0]));
        assert_same_xf(&s.root.instances[1].xf, &Xform([[2.0, 0.0, 0.0, 0.0], [0.0, 2.0, 0.0, 0.01], [0.0, 0.0, 2.0, 0.0]]));
    }

    #[test]
    fn broken_files_are_refused_saying_where() {
        let e = |t: &str| read(t.as_bytes()).unwrap_err().to_string();
        assert!(e("solid x\n").contains("not a STEP file"));
        let point = "#1=CARTESIAN_POINT('',(0.,0.,0.));\n";
        assert!(e(&format!("{HEAD}{point}{point}{TAIL}")).contains("line 9: #1 is defined twice"));
        assert!(e(&format!("{HEAD}#1=CARTESIAN_POINT('',(0.,0.,0.);\n{TAIL}")).contains("line 8"));
        assert!(e(&format!("{HEAD}#1=PRODUCT('open);\n")).contains("not closed"));
        assert!(e(&format!("{HEAD}{point}")).contains("ENDSEC"));
        // two products each holding the other
        let products = "#1=PRODUCT('a','a','',());\n#2=PRODUCT_DEFINITION_FORMATION('','',#1);\n#3=PRODUCT_DEFINITION('','',#2,$);\n\
#4=PRODUCT('b','b','',());\n#5=PRODUCT_DEFINITION_FORMATION('','',#4);\n#6=PRODUCT_DEFINITION('','',#5,$);\n\
#7=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','','',#3,#6,$);\n#8=NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','','',#6,#3,$);\n";
        assert!(e(&format!("{HEAD}{products}{TAIL}")).contains("holds itself"));
    }

    // ---- faces on cylinders, cones, spheres and tori ----

    /// A STEP file of a surface model: the entities after the length unit (mm) and the shape, `faces` the ADVANCED_FACE ids.
    fn model(faces: &str, body: &str) -> String {
        format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#3=MANIFOLD_SURFACE_SHAPE_REPRESENTATION('',(#4),#2);
#4=SHELL_BASED_SURFACE_MODEL('',(#5));
#5=OPEN_SHELL('',({faces}));
{body}{TAIL}"
        )
    }

    /// The points, directions and axes the curved-face files share: the origin and the axes at z = 0, 10 and 0 facing down.
    const AXES: &str = "#100=CARTESIAN_POINT('',(0.,0.,0.));
#101=CARTESIAN_POINT('',(0.,0.,10.));
#102=DIRECTION('',(0.,0.,1.));
#103=DIRECTION('',(1.,0.,0.));
#104=DIRECTION('',(0.,0.,-1.));
#110=AXIS2_PLACEMENT_3D('',#100,#102,#103);
#111=AXIS2_PLACEMENT_3D('',#101,#102,#103);
#112=AXIS2_PLACEMENT_3D('',#100,#104,#103);
";

    fn volume(m: &Mesh) -> f64 {
        daedalus_core::inspect::signed_volume(m)
    }

    fn tri_area(m: &Mesh) -> f64 {
        m.triangles()
            .iter()
            .map(|t| {
                length(cross(
                    sub(m.positions[t[1] as usize], m.positions[t[0] as usize]),
                    sub(m.positions[t[2] as usize], m.positions[t[0] as usize]),
                )) / 2.0
            })
            .sum()
    }

    /// A cylinder of radius 5 mm and height 10 mm round the z axis: the wall (`wall` the surface and sense), a bottom and a top.
    fn cylinder(surface: &str, sense: &str) -> String {
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,{sense});
#11=FACE_OUTER_BOUND('',#13,.T.);
#12={surface};
#13=EDGE_LOOP('',(#14,#15,#16,#17));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#22,.F.);
#17=ORIENTED_EDGE('',*,*,#21,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#21=EDGE_CURVE('',#30,#31,#41,.T.);
#22=EDGE_CURVE('',#31,#31,#42,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#40=CIRCLE('',#110,5.);
#41=LINE('',#50,#52);
#42=CIRCLE('',#111,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#51=CARTESIAN_POINT('',(5.,0.,10.));
#52=VECTOR('',#102,10.);
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
#70=ADVANCED_FACE('',(#71),#72,.T.);
#71=FACE_OUTER_BOUND('',#73,.T.);
#72=PLANE('',#111);
#73=EDGE_LOOP('',(#74));
#74=ORIENTED_EDGE('',*,*,#22,.T.);
"
        );
        model("#10,#60,#70", &body)
    }

    /// The area of a regular 24-gon of radius `r`.
    fn gon(r: f64) -> f64 {
        12.0 * r * r * (std::f64::consts::TAU / 24.0).sin()
    }

    #[test]
    fn a_cylinder_opens_as_a_prism_of_circle_segments() {
        let r = read(cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".T.").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        // 48 triangles on the wall and the two 24-gon caps
        assert_eq!(m.faces.len(), 50);
        assert!(m.faces[..48].iter().all(|f| f.len() == 3));
        // the volume is the 24-gon prism's, facing out (a positive signed volume), the part's size in metres
        let want = gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.005, 0.005, 0.01])) < 1e-9 && lo[2].abs() < 1e-12 && (lo[0] + 0.005).abs() < 1e-9, "{lo:?} {hi:?}");
        // every wall corner is on the cylinder
        for f in &m.faces[..48] {
            for &v in f {
                let p = m.positions[v as usize];
                assert!((p[0].hypot(p[1]) - 0.005).abs() < 1e-12);
            }
        }
        // the edges between the wall's triangles (the seam among them) are soft: 24 columns, a diagonal in each, and the seam
        assert_eq!(m.seams.len(), 48);
        let seam = |a: V3, b: V3| {
            m.seams.iter().any(|s| {
                let (p, q) = (m.positions[s[0] as usize], m.positions[s[1] as usize]);
                (length(sub(p, a)) < 1e-12 && length(sub(q, b)) < 1e-12) || (length(sub(p, b)) < 1e-12 && length(sub(q, a)) < 1e-12)
            })
        };
        assert!(seam([0.005, 0.0, 0.0], [0.005, 0.0, 0.01]), "the seam is soft");
        // the circles stay edges, and are known as a circle of 24 segments
        let top = m.positions.iter().position(|p| (p[2] - 0.01).abs() < 1e-12).unwrap() as u32;
        let next = m
            .visible_edges()
            .into_iter()
            .find(|&(a, b)| (a == top || b == top) && m.positions[a as usize][2] == m.positions[b as usize][2])
            .unwrap();
        let c = daedalus_core::curve::curve_through(m, next.0, next.1).expect("the top edge is a circle");
        assert!(c.closed && c.segments() == 24 && (c.radius - 0.005).abs() < 1e-12, "{c:?}");
    }

    /// DAE-50 with DAE-24: identities are not saved, so a STEP file is read with none (a reader giving any could give one
    /// twice, or one the session gave already); the model made of it gives every face and every corner of each part one (the
    /// curved faces' triangles and their corners too), and every copy placed one, a component's two copies too. The model
    /// takes each from the session's counter, so none is given twice.
    #[test]
    fn a_step_file_read_into_a_model_gives_every_face_corner_and_copy_an_identity_of_its_own() {
        let curved = read(cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".T.").as_bytes()).unwrap().scene;
        let mut s = Scene::default();
        s.defs.push(def("Post", true, cube(0.1), Vec::new()));
        s.root.instances = [0.0, 1.0]
            .map(|x| Instance { def: 0, xf: Xform::translation([x, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 })
            .to_vec();
        let placed = read_back(&written(&s)).scene;
        for (scene, copies) in [(curved, 0), (placed, 2)] {
            let none = |c: &Context| {
                c.mesh.face_ids.iter().all(|&id| id == 0) && c.mesh.vertex_ids.is_empty() && c.instances.iter().all(|i| i.id == 0)
            };
            assert!(none(&scene.root) && scene.defs.iter().all(|d| none(&d.ctx)), "none as read");
            let model = daedalus_core::Model::from_scene(scene).unwrap();
            let doc = model.document();
            let mut placed = 0;
            for c in std::iter::once(&doc.root).chain(doc.defs.iter().map(|d| &d.ctx)) {
                let m = &c.mesh;
                assert!((0..m.faces.len()).all(|f| m.face_id(f) != 0), "each face has one");
                assert!((0..m.positions.len() as u32).all(|v| m.vertex_id(v) != 0), "each corner has one");
                assert!(c.instances.iter().all(|i| i.id != 0), "each copy has one");
                placed += c.instances.len();
            }
            assert_eq!(placed, copies);
        }
    }

    #[test]
    fn a_cylinder_face_turned_round_faces_in() {
        let r = read(cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".F.").as_bytes()).unwrap();
        let m = &r.scene.root.mesh;
        // the wall now faces in, the caps still out: the volume is what the wall's inward side and the caps leave
        let wall: f64 = m.faces[..48].iter().map(|f| area_normal(&m.positions, f)[2]).sum::<f64>();
        assert!(wall.abs() < 1e-12, "the wall has no net z");
        let outward = |f: &Vec<u32>| {
            let n = area_normal(&m.positions, f);
            let c = corners(m, f).iter().fold([0.0; 3], |a, p| plus(a, *p));
            dot(n, [c[0], c[1], 0.0]) > 0.0
        };
        assert!(m.faces[..48].iter().all(|f| !outward(f)));
    }

    #[test]
    fn a_cone_s_half_angle_is_read_in_the_angle_unit_the_file_names() {
        // the frustum of the test below, its half angle written in degrees, as files whose context names degrees do
        let half = 0.5f64.atan().to_degrees();
        let degrees = "#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#6=(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));
#7=PLANE_ANGLE_MEASURE_WITH_UNIT(PLANE_ANGLE_MEASURE(0.0174532925199433),#6);
#8=DIMENSIONAL_EXPONENTS(0.,0.,0.,0.,0.,0.,0.);
#9=(CONVERSION_BASED_UNIT('DEGREE',#7)NAMED_UNIT(#8)PLANE_ANGLE_UNIT());
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#9))REPRESENTATION_CONTEXT('',''));";
        let file = cylinder(&format!("CONICAL_SURFACE('',#110,5.,{half:?})"), ".T.")
            .replace("#42=CIRCLE('',#111,5.)", "#42=CIRCLE('',#111,10.)")
            .replace("#51=CARTESIAN_POINT('',(5.,0.,10.))", "#51=CARTESIAN_POINT('',(10.,0.,10.))")
            .replace(
                "#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));",
                degrees,
            );
        assert!(file.contains("'DEGREE'"));
        let r = read(file.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let (a1, a2) = (gon(5.0), gon(10.0));
        let want = 10.0 / 3.0 * (a1 + a2 + (a1 * a2).sqrt()) * 1e-9;
        let got = volume(&r.scene.root.mesh);
        assert!((got - want).abs() < want * 1e-9, "{got} {want}");
    }

    #[test]
    fn a_cone_frustum_and_a_cone_to_its_tip_open() {
        // a frustum: radius 5 at the base growing by 0.5 a unit (half angle tan = 0.5), up to z = 10 where it is 10
        let half = 0.5f64.atan();
        let frustum = cylinder(&format!("CONICAL_SURFACE('',#110,5.,{half:?})"), ".T.")
            .replace("#42=CIRCLE('',#111,5.)", "#42=CIRCLE('',#111,10.)")
            .replace("#51=CARTESIAN_POINT('',(5.,0.,10.))", "#51=CARTESIAN_POINT('',(10.,0.,10.))");
        let r = read(frustum.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        let (a1, a2) = (gon(5.0), gon(10.0));
        let want = 10.0 / 3.0 * (a1 + a2 + (a1 * a2).sqrt()) * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        assert_eq!(m.faces.len(), 50);
        // a cone to its tip: one circle at the base, the half angle turned the other way, and a base disc
        let tip = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=CONICAL_SURFACE('',#110,5.,{:?});
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#110,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
",
            -half
        );
        let r = read(model("#10,#60", &tip).as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        let want = gon(5.0) * 10.0 / 3.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        let (_, hi) = m.bounds().unwrap();
        assert!((hi[2] - 0.01).abs() < 1e-12, "the tip is at z = 10 mm: {hi:?}");
    }

    #[test]
    fn a_hemisphere_opens_with_its_pole_and_equator_in_place() {
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=SPHERICAL_SURFACE('',#110,5.);
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#110,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
"
        );
        let r = read(model("#10,#60", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        let (lo, hi) = m.bounds().unwrap();
        assert!((hi[2] - 0.005).abs() < 1e-12 && lo[2].abs() < 1e-12 && (hi[0] - 0.005).abs() < 1e-12, "{lo:?} {hi:?}");
        // every corner is on the sphere, and the dome (inscribed in it) holds most of the half sphere's 261.8 mm3
        assert!(m.positions.iter().all(|p| (length(*p) - 0.005).abs() < 1e-12));
        let half = 2.0 / 3.0 * std::f64::consts::PI * 125.0 * 1e-9;
        let v = volume(m);
        assert!(v > 0.92 * half && v < half, "{v} of {half}");
        // facing out, smooth
        assert!(!m.seams.is_empty());
        let dome = &m.faces[..m.faces.len() - 1];
        assert!(dome.iter().all(|f| {
            let c = corners(m, f).iter().fold([0.0; 3], |a, p| plus(a, *p));
            dot(area_normal(&m.positions, f), c) > 0.0
        }));
    }

    #[test]
    fn a_quarter_of_a_torus_opens_on_the_torus() {
        // major radius 10, minor 3: the part for u 0..90 degrees, v 0..90 degrees, bounded by four arcs
        let body = "#100=CARTESIAN_POINT('',(0.,0.,0.));
#101=CARTESIAN_POINT('',(0.,0.,3.));
#102=CARTESIAN_POINT('',(10.,0.,0.));
#103=CARTESIAN_POINT('',(0.,10.,0.));
#104=DIRECTION('',(0.,0.,1.));
#105=DIRECTION('',(1.,0.,0.));
#106=DIRECTION('',(0.,-1.,0.));
#107=DIRECTION('',(0.,1.,0.));
#110=AXIS2_PLACEMENT_3D('',#100,#104,#105);
#111=AXIS2_PLACEMENT_3D('',#101,#104,#105);
#112=AXIS2_PLACEMENT_3D('',#102,#106,#105);
#113=AXIS2_PLACEMENT_3D('',#103,#105,#107);
#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=TOROIDAL_SURFACE('',#110,10.,3.);
#13=EDGE_LOOP('',(#14,#15,#16,#17));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#22,.F.);
#17=ORIENTED_EDGE('',*,*,#23,.F.);
#20=EDGE_CURVE('',#30,#31,#40,.T.);
#21=EDGE_CURVE('',#31,#32,#41,.T.);
#22=EDGE_CURVE('',#33,#32,#42,.T.);
#23=EDGE_CURVE('',#30,#33,#43,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#32=VERTEX_POINT('',#52);
#33=VERTEX_POINT('',#53);
#40=CIRCLE('',#110,13.);
#41=CIRCLE('',#113,3.);
#42=CIRCLE('',#111,10.);
#43=CIRCLE('',#112,3.);
#50=CARTESIAN_POINT('',(13.,0.,0.));
#51=CARTESIAN_POINT('',(0.,13.,0.));
#52=CARTESIAN_POINT('',(0.,10.,3.));
#53=CARTESIAN_POINT('',(10.,0.,3.));
";
        let r = read(model("#10", body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.013, 0.013, 0.003])) < 1e-12 && length(lo) < 1e-12, "{lo:?} {hi:?}");
        // every corner is on the torus: (distance from the axis - 10)^2 + z^2 = 3^2
        for p in &m.positions {
            let d = (p[0].hypot(p[1]) - 0.01).powi(2) + p[2] * p[2];
            assert!((d - 9e-6).abs() < 1e-14, "{p:?} {d}");
        }
        // the patch's area is (pi/2) * 3 * (10 * pi/2 + 3) = 264.5 mm2; inscribed triangles hold nearly all of it
        let want = std::f64::consts::FRAC_PI_2 * 3.0 * (10.0 * std::f64::consts::FRAC_PI_2 + 3.0) * 1e-6;
        let got = tri_area(m);
        assert!(got < want && got > 0.97 * want, "{got} of {want}");
        // facing out: away from the tube's centre
        for f in &m.faces {
            let c = corners(m, f).iter().fold([0.0; 3], |a, p| plus(a, times(*p, 1.0 / 3.0)));
            let rho = c[0].hypot(c[1]);
            let tube = [c[0] / rho * 0.01, c[1] / rho * 0.01, 0.0];
            assert!(dot(area_normal(&m.positions, f), sub(c, tube)) > 0.0);
        }
        assert!(!m.seams.is_empty());
    }

    #[test]
    fn a_curved_face_that_cannot_be_made_is_named() {
        // a cylinder wall with only its bottom circle: nothing says where the wall ends
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=CYLINDRICAL_SURFACE('',#110,5.);
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#110,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
"
        );
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.scene.root.mesh.faces.is_empty());
        assert_eq!(
            r.skipped,
            vec!["1 face on cylinders that could not be made (a loop round the axis with no end to the surface)".to_string()]
        );
        assert!(r.scene.root.mesh.positions.iter().all(|p| p[2] == 0.0), "no stray corners from the failed face");
    }

    #[test]
    fn a_cylinder_wall_with_no_seam_is_two_circles_joined() {
        // the wall bounded by its two circles alone, as some programs write it: opens as the same prism
        let text = cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".T.")
            .replace("#10=ADVANCED_FACE('',(#11),#12,.T.);", "#10=ADVANCED_FACE('',(#11,#18),#12,.T.);")
            .replace(
                "#13=EDGE_LOOP('',(#14,#15,#16,#17));",
                "#13=EDGE_LOOP('',(#14));\n#18=FACE_BOUND('',#19,.T.);\n#19=EDGE_LOOP('',(#16));",
            )
            .replace("#16=ORIENTED_EDGE('',*,*,#22,.F.);\n#17=ORIENTED_EDGE('',*,*,#21,.F.);", "#16=ORIENTED_EDGE('',*,*,#22,.F.);");
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        let want = gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_shell_used_turned_round_is_read_turned_round_with_nothing_to_note() {
        // the cylinder's shell used turned: its faces' loops turn with it, so none runs against its plane
        let text = cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".T.").replace(
            "#4=SHELL_BASED_SURFACE_MODEL('',(#5));",
            "#4=SHELL_BASED_SURFACE_MODEL('',(#6));\n#6=ORIENTED_OPEN_SHELL('',*,#5,.F.);",
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let want = -gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < -want * 1e-9, "{} {want}", volume(m));
    }

    // ---- whole surfaces, holes across u = 0, and the surfaces of revolution, extrusion, B-splines and offsets ----

    /// Whether the mesh is closed, and its Euler characteristic (2 for a solid with no tunnel through it).
    fn shape(m: &Mesh) -> (bool, i64) {
        let h = daedalus_core::HalfEdgeMesh::from_mesh(m).expect("one surface, its faces turned alike");
        (h.is_closed(), h.euler_characteristic())
    }

    /// The volume in mm3 of the solid a profile (distance from the axis, height; in mm) makes turned round the axis in 24 flat
    /// steps, as curved faces are drawn: for each of the profile's segments a frustum of 24-gons, h/3 (A1 + A2 + sqrt(A1 A2)).
    fn turned(profile: &[(f64, f64)]) -> f64 {
        profile.windows(2).map(|w| (w[1].1 - w[0].1) / 3.0 * gon(1.0) * (w[0].0 * w[0].0 + w[0].0 * w[1].0 + w[1].0 * w[1].0)).sum()
    }

    /// The profile of a sphere of radius `r` as Daedalus draws one: corners every 15 degrees of latitude, `from` to `to`.
    fn meridian(r: f64, from: i32, to: i32) -> Vec<(f64, f64)> {
        (from..=to).map(|k| (k as f64 * 15.0).to_radians()).map(|a| (r * a.cos(), r * a.sin())).collect()
    }

    /// A whole sphere of radius 5 mm round the origin, the face `face` on `surface`, its two poles #50 and #51.
    fn sphere(face: &str, surface: &str, extra: &str) -> String {
        let body = format!(
            "{AXES}{face}
#13={surface};
#14=VERTEX_LOOP('',#30);
#15=VERTEX_LOOP('',#31);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#50=CARTESIAN_POINT('',(0.,0.,-5.));
#51=CARTESIAN_POINT('',(0.,0.,5.));
{extra}"
        );
        model("#10", &body)
    }

    /// A face bounded by a vertex at each pole, as some programs write a whole sphere.
    const POLES: &str = "#10=ADVANCED_FACE('',(#11,#12),#13,.T.);\n#11=FACE_BOUND('',#14,.T.);\n#12=FACE_BOUND('',#15,.T.);";

    fn assert_on_sphere(m: &Mesh, r: f64) {
        for p in &m.positions {
            assert!((length(*p) - r).abs() < 1e-12, "{p:?} is off the sphere");
        }
    }

    #[test]
    fn a_whole_sphere_bounded_by_its_poles_opens_closed() {
        let r = read(sphere(POLES, "SPHERICAL_SURFACE('',#110,5.)", "").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        assert_on_sphere(m, 0.005);
        // drawn as Daedalus draws a sphere, 15 degrees between corners each way: 508.819 of the true 523.599 mm3
        let want = turned(&meridian(5.0, -6, 6)) * 1e-9;
        assert!((want * 1e9 - 508.8190451025207).abs() < 1e-9);
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.005; 3])) < 1e-12 && length(sub(lo, [-0.005; 3])) < 1e-12, "{lo:?} {hi:?}");
    }

    #[test]
    fn a_whole_sphere_bounded_by_its_seam_opens_closed() {
        // the seam: a half circle from pole to pole in the plane y = 0 (on axes whose y is +z), used up and back down, alone
        // or, as some programs write it, with an edge of no length at each pole on a DEGENERATE_PCURVE or an
        // EVALUATED_DEGENERATE_PCURVE (which also names the pole's point)
        let seam = |pole: Option<&str>| {
            let edges = if pole.is_some() { "#17,#19,#18,#20" } else { "#17,#18" };
            let (north, south) = match pole {
                Some("EVALUATED_DEGENERATE_PCURVE") => {
                    ("EVALUATED_DEGENERATE_PCURVE('',#13,#47,#51)", "EVALUATED_DEGENERATE_PCURVE('',#13,#47,#50)")
                }
                _ => ("DEGENERATE_PCURVE('',#13,#47)", "DEGENERATE_PCURVE('',#13,#47)"),
            };
            let extra = format!(
                "#16=EDGE_LOOP('',({edges}));
#17=ORIENTED_EDGE('',*,*,#21,.T.);
#18=ORIENTED_EDGE('',*,*,#21,.F.);
#19=ORIENTED_EDGE('',*,*,#22,.T.);
#20=ORIENTED_EDGE('',*,*,#23,.T.);
#21=EDGE_CURVE('',#30,#31,#41,.T.);
#22=EDGE_CURVE('',#31,#31,#45,.T.);
#23=EDGE_CURVE('',#30,#30,#46,.T.);
#41=SEAM_CURVE('',#42,(),.CURVE_3D.);
#42=CIRCLE('',#120,5.);
#45={north};
#46={south};
#47=DEFINITIONAL_REPRESENTATION('',(#57),#58);
#57=LINE('',#59,#60);
#58=(GEOMETRIC_REPRESENTATION_CONTEXT(2)PARAMETRIC_REPRESENTATION_CONTEXT()REPRESENTATION_CONTEXT('',''));
#59=CARTESIAN_POINT('',(0.,1.5707963267948966));
#60=VECTOR('',#61,1.);
#61=DIRECTION('',(1.,0.));
#120=AXIS2_PLACEMENT_3D('',#100,#121,#103);
#121=DIRECTION('',(0.,-1.,0.));
"
            );
            let face = "#10=ADVANCED_FACE('',(#11),#13,.T.);\n#11=FACE_OUTER_BOUND('',#16,.T.);";
            read(sphere(face, "SPHERICAL_SURFACE('',#110,5.)", &extra).as_bytes()).unwrap()
        };
        for pole in [None, Some("DEGENERATE_PCURVE"), Some("EVALUATED_DEGENERATE_PCURVE")] {
            let r = seam(pole);
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{pole:?}: {:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "edges at the poles: {pole:?}");
            assert_on_sphere(m, 0.005);
            let want = turned(&meridian(5.0, -6, 6)) * 1e-9;
            assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        }
    }

    /// The cap of the sphere of radius 5 beyond x = 4 taken off: its circle of radius 3 round the x axis (a loop #17 for
    /// the bound #16, marked FACE_BOUND), and a flat disc #60 closing it.
    const LESS_CAP: &str = "#16=FACE_BOUND('',#17,.T.);
#17=EDGE_LOOP('',(#18));
#18=ORIENTED_EDGE('',*,*,#24,.T.);
#24=EDGE_CURVE('',#32,#32,#44,.T.);
#32=VERTEX_POINT('',#52);
#52=CARTESIAN_POINT('',(4.,0.,3.));
#44=CIRCLE('',#122,3.);
#122=AXIS2_PLACEMENT_3D('',#123,#124,#102);
#123=CARTESIAN_POINT('',(4.,0.,0.));
#124=DIRECTION('',(-1.,0.,0.));
#125=AXIS2_PLACEMENT_3D('',#123,#126,#102);
#126=DIRECTION('',(1.,0.,0.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#125);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#24,.F.);
";

    /// The sphere's 523.599 mm3 less the cap's pi h^2 (3r - h) / 3 = 14.661 mm3.
    const LESS_CAP_VOLUME: f64 = (4.0 / 3.0 * std::f64::consts::PI * 125.0 - std::f64::consts::PI * 14.0 / 3.0) * 1e-9;

    #[test]
    fn a_hole_across_a_sphere_s_u_0_stays_one_hole() {
        // a sphere bounded by its poles, less the cap beyond x = 4: a circle of radius 3 round the x axis, which crosses the
        // line where the sphere's angle starts again; a flat disc closes it
        let face = "#10=ADVANCED_FACE('',(#11,#12,#16),#13,.T.);\n#11=FACE_BOUND('',#14,.T.);\n#12=FACE_BOUND('',#15,.T.);";
        let text = sphere(face, "SPHERICAL_SURFACE('',#110,5.)", LESS_CAP).replace("OPEN_SHELL('',(#10))", "OPEN_SHELL('',(#10,#60))");
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        // every corner on the sphere, or on the disc at x = 4; the far side, the poles and the sides as a whole sphere's
        assert!(m.positions.iter().all(|p| (length(*p) - 0.005).abs() < 1e-12 || (p[0] - 0.004).abs() < 1e-12));
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.004, 0.005, 0.005])) < 1e-12 && length(sub(lo, [-0.005; 3])) < 1e-12, "{lo:?} {hi:?}");
        // inscribed in the true solid, holding nearly all of it
        assert!((LESS_CAP_VOLUME * 1e9 - 508.93800988154646).abs() < 1e-9);
        let v = volume(m);
        assert!(v < LESS_CAP_VOLUME && v > 0.97 * LESS_CAP_VOLUME, "{v} of {LESS_CAP_VOLUME}");
    }

    /// The note a face on `surface` whose outer bound ran against it leaves, if `against`.
    fn ran_against(surface: &str, against: bool) -> Vec<String> {
        let note = format!("1 face on {surface} whose outer bound ran against the face (the face kept inside it)");
        if against {
            vec![note]
        } else {
            Vec::new()
        }
    }

    /// The cap of the sphere of radius 5 mm beyond x = 4, its outer bound a circle of radius 3 that runs round -x, used the
    /// way `edge` says, the face's sense `sense`; and a disc closing it with the sense `disc`, along the circle that way.
    fn cap_and_disc(sense: &str, edge: &str, disc: &str) -> String {
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,{sense});
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=SPHERICAL_SURFACE('',#110,5.);
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,{edge});
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#120,3.);
#50=CARTESIAN_POINT('',(4.,0.,3.));
#120=AXIS2_PLACEMENT_3D('',#121,#122,#102);
#121=CARTESIAN_POINT('',(4.,0.,0.));
#122=DIRECTION('',(-1.,0.,0.));
#60=ADVANCED_FACE('',(#61),#62,{disc});
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#120);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,{disc});
"
        );
        model("#10,#60", &body)
    }

    #[test]
    fn a_face_lies_inside_the_loop_marked_as_its_outer_bound_whichever_way_the_loop_runs() {
        // A loop on a sphere parts it in two, and its way round with the face's sense says which piece is the face. A face
        // whose outer bound runs against its sense is still the piece inside that bound, as on a plane, and is noted.
        // First the cap beyond x = 4, used either way; a disc facing the cap's way closes it
        let cap = |sense: &str, edge: &str| read(cap_and_disc(sense, edge, sense).as_bytes()).unwrap();
        // inscribed in the true cap, pi h^2 (3r - h) / 3 = 14.661 mm3, holding most of it (12.779 mm3: the cap is 1 mm deep,
        // and its rim of triangles from the circle to the first points inside spans 15 to 20 degrees of the sphere); the
        // rest of the sphere would hold 509 mm3
        let out = volume(&cap(".T.", ".F.").scene.root.mesh);
        let truth = std::f64::consts::PI * 14.0 / 3.0 * 1e-9;
        assert!(out < truth && out > 0.85 * truth, "{out} of {truth}");
        // the circle run round +x agrees with the sense .T. (the face on its left seen from outside), round -x with .F.
        for (sense, edge) in [(".T.", ".F."), (".F.", ".T."), (".T.", ".T."), (".F.", ".F.")] {
            let r = cap(sense, edge);
            assert!(r.skipped.is_empty(), "{:?}", r.skipped);
            assert_eq!(r.notes, ran_against("spheres", sense == edge), "{sense} {edge}");
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "{sense} {edge}");
            let (lo, hi) = m.bounds().unwrap();
            assert!(length(sub(lo, [0.004, -0.003, -0.003])) < 1e-12 && length(sub(hi, [0.005, 0.003, 0.003])) < 1e-12, "{lo:?} {hi:?}");
            // facing out with the sense .T., in with .F.
            let want = if sense == ".T." { out } else { -out };
            assert!((volume(m) - want).abs() < out * 1e-9, "{sense} {edge}: {} {want}", volume(m));
        }
        // the eighth of the sphere between the axes, its loop along the equator, up to the pole and back down: through the
        // pole it goes round the eighth, or round the axis once and closes through the other pole
        let corner = |sense: &str, bound: &str| {
            let body = format!(
                "{AXES}#10=ADVANCED_FACE('',(#11),#12,{sense});
#11=FACE_OUTER_BOUND('',#13,{bound});
#12=SPHERICAL_SURFACE('',#110,5.);
#13=EDGE_LOOP('',(#14,#15,#16));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#22,.F.);
#20=EDGE_CURVE('',#30,#31,#40,.T.);
#21=EDGE_CURVE('',#31,#32,#41,.T.);
#22=EDGE_CURVE('',#30,#32,#42,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#32=VERTEX_POINT('',#52);
#40=CIRCLE('',#110,5.);
#41=CIRCLE('',#120,5.);
#42=CIRCLE('',#122,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#51=CARTESIAN_POINT('',(0.,5.,0.));
#52=CARTESIAN_POINT('',(0.,0.,5.));
#120=AXIS2_PLACEMENT_3D('',#100,#103,#121);
#121=DIRECTION('',(0.,1.,0.));
#122=AXIS2_PLACEMENT_3D('',#100,#123,#103);
#123=DIRECTION('',(0.,-1.,0.));
"
            );
            read(model("#10", &body).as_bytes()).unwrap()
        };
        // a sphere's area over 8, 39.270 mm2, nearly all held by the triangles inscribed in it
        let eighth = std::f64::consts::PI * 25.0 / 2.0 * 1e-6;
        for (sense, bound) in [(".T.", ".T."), (".F.", ".F."), (".T.", ".F."), (".F.", ".T.")] {
            let r = corner(sense, bound);
            assert!(r.skipped.is_empty(), "{:?}", r.skipped);
            assert_eq!(r.notes, ran_against("spheres", sense != bound), "{sense} {bound}");
            let m = &r.scene.root.mesh;
            assert_on_sphere(m, 0.005);
            let (lo, hi) = m.bounds().unwrap();
            assert!(length(lo) < 1e-12 && length(sub(hi, [0.005; 3])) < 1e-12, "{sense} {bound}: {lo:?} {hi:?}");
            let got = tri_area(m);
            assert!(got < eighth && got > 0.97 * eighth, "{sense} {bound}: {got} of {eighth}");
            let out = if sense == ".T." { 1.0 } else { -1.0 };
            assert!(m.faces.iter().all(|f| {
                let c = corners(m, f).iter().fold([0.0; 3], |a, p| plus(a, *p));
                dot(area_normal(&m.positions, f), c) * out > 0.0
            }));
        }
    }

    #[test]
    fn a_window_across_a_cylinder_s_u_0_stays_one_hole() {
        // the wall bounded by its two circles alone, with a window from -15 to 15 degrees and z = 3 to 7: arcs along the
        // circles at those heights, lines up the sides; the window a face of its own on the same cylinder
        let (c, s) = (5.0 * 15f64.to_radians().cos(), 5.0 * 15f64.to_radians().sin());
        let window = format!(
            "#80=FACE_BOUND('',#81,.T.);
#81=EDGE_LOOP('',(#82,#83,#84,#85));
#82=ORIENTED_EDGE('',*,*,#142,.T.);
#83=ORIENTED_EDGE('',*,*,#141,.F.);
#84=ORIENTED_EDGE('',*,*,#140,.F.);
#85=ORIENTED_EDGE('',*,*,#143,.T.);
#86=ADVANCED_FACE('',(#87),#12,.T.);
#87=FACE_OUTER_BOUND('',#88,.T.);
#88=EDGE_LOOP('',(#89,#130,#131,#132));
#89=ORIENTED_EDGE('',*,*,#140,.T.);
#130=ORIENTED_EDGE('',*,*,#141,.T.);
#131=ORIENTED_EDGE('',*,*,#142,.F.);
#132=ORIENTED_EDGE('',*,*,#143,.F.);
#140=EDGE_CURVE('',#150,#151,#160,.T.);
#141=EDGE_CURVE('',#151,#152,#161,.T.);
#142=EDGE_CURVE('',#153,#152,#162,.T.);
#143=EDGE_CURVE('',#150,#153,#163,.T.);
#150=VERTEX_POINT('',#170);
#151=VERTEX_POINT('',#171);
#152=VERTEX_POINT('',#172);
#153=VERTEX_POINT('',#173);
#160=CIRCLE('',#164,5.);
#161=LINE('',#171,#167);
#162=CIRCLE('',#166,5.);
#163=LINE('',#170,#167);
#164=AXIS2_PLACEMENT_3D('',#165,#102,#103);
#165=CARTESIAN_POINT('',(0.,0.,3.));
#166=AXIS2_PLACEMENT_3D('',#168,#102,#103);
#167=VECTOR('',#102,4.);
#168=CARTESIAN_POINT('',(0.,0.,7.));
#170=CARTESIAN_POINT('',({c:?},{:?},3.));
#171=CARTESIAN_POINT('',({c:?},{s:?},3.));
#172=CARTESIAN_POINT('',({c:?},{s:?},7.));
#173=CARTESIAN_POINT('',({c:?},{:?},7.));
",
            -s, -s
        );
        let text = cylinder("CYLINDRICAL_SURFACE('',#110,5.)", ".T.")
            .replace("#10=ADVANCED_FACE('',(#11),#12,.T.);", &format!("{window}#10=ADVANCED_FACE('',(#11,#18,#80),#12,.T.);"))
            .replace(
                "#13=EDGE_LOOP('',(#14,#15,#16,#17));",
                "#13=EDGE_LOOP('',(#14));\n#18=FACE_BOUND('',#19,.T.);\n#19=EDGE_LOOP('',(#16));",
            )
            .replace("#16=ORIENTED_EDGE('',*,*,#22,.F.);\n#17=ORIENTED_EDGE('',*,*,#21,.F.);", "#16=ORIENTED_EDGE('',*,*,#22,.F.);")
            .replace("OPEN_SHELL('',(#10,#60,#70))", "OPEN_SHELL('',(#10,#86,#60,#70))");
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        // the wall and the window together are the wall of the 24-gon prism
        let want = gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_band_round_a_sphere_opens_between_its_two_circles() {
        // the sphere of radius 5 between latitudes 15 and 45 degrees, closed by a disc in each circle
        let (lo, hi) = (15f64.to_radians(), 45f64.to_radians());
        let (r1, z1, r2, z2) = (5.0 * lo.cos(), 5.0 * lo.sin(), 5.0 * hi.cos(), 5.0 * hi.sin());
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11,#12),#13,.T.);
#11=FACE_BOUND('',#14,.T.);
#12=FACE_BOUND('',#15,.T.);
#13=SPHERICAL_SURFACE('',#110,5.);
#14=EDGE_LOOP('',(#16));
#15=EDGE_LOOP('',(#17));
#16=ORIENTED_EDGE('',*,*,#20,.T.);
#17=ORIENTED_EDGE('',*,*,#21,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#21=EDGE_CURVE('',#31,#31,#41,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#40=CIRCLE('',#130,{r1:?});
#41=CIRCLE('',#133,{r2:?});
#50=CARTESIAN_POINT('',({r1:?},0.,{z1:?}));
#51=CARTESIAN_POINT('',({r2:?},0.,{z2:?}));
#130=AXIS2_PLACEMENT_3D('',#131,#102,#103);
#131=CARTESIAN_POINT('',(0.,0.,{z1:?}));
#132=AXIS2_PLACEMENT_3D('',#131,#104,#103);
#133=AXIS2_PLACEMENT_3D('',#134,#102,#103);
#134=CARTESIAN_POINT('',(0.,0.,{z2:?}));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#132);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
#70=ADVANCED_FACE('',(#71),#72,.T.);
#71=FACE_OUTER_BOUND('',#73,.T.);
#72=PLANE('',#133);
#73=EDGE_LOOP('',(#74));
#74=ORIENTED_EDGE('',*,*,#21,.T.);
"
        );
        let r = read(model("#10,#60,#70", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        assert!(m.positions.iter().all(|p| (length(*p) - 0.005).abs() < 1e-12));
        // a row of points at 30 degrees between the circles, as a sphere is drawn
        assert!(m.positions.iter().any(|p| (p[2] - 0.0025).abs() < 1e-12));
        let want = turned(&meridian(5.0, 1, 3)) * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_line_turned_round_an_axis_is_a_cylinder_or_a_cone() {
        // the cylinder's seam line turned round the z axis: the same prism
        let axis = "#120=AXIS1_PLACEMENT('',#100,#102);\n#40=CIRCLE";
        let text = cylinder("SURFACE_OF_REVOLUTION('',#41,#120)", ".T.").replace("#40=CIRCLE", axis);
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let want = gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        // a line leaning out, from radius 5 at z = 0 to 10 at z = 10: the frustum of the cone test above
        let leaning = "#120=AXIS1_PLACEMENT('',#100,#102);
#121=LINE('',#50,#122);
#122=VECTOR('',#123,1.);
#123=DIRECTION('',(1.,0.,2.));
#40=CIRCLE";
        let text = cylinder("SURFACE_OF_REVOLUTION('',#121,#120)", ".T.")
            .replace("#40=CIRCLE", leaning)
            .replace("#42=CIRCLE('',#111,5.)", "#42=CIRCLE('',#111,10.)")
            .replace("#51=CARTESIAN_POINT('',(5.,0.,10.))", "#51=CARTESIAN_POINT('',(10.,0.,10.))");
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let (a1, a2) = (gon(5.0), gon(10.0));
        let want = 10.0 / 3.0 * (a1 + a2 + (a1 * a2).sqrt()) * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_half_circle_turned_round_its_diameter_is_a_whole_sphere() {
        // the half circle in the plane y = 0 on the side x > 0, trimmed at its ends' points or at the angles -90 and 90
        // degrees (in radians: the file names no angle unit)
        let trims =
            ["(#50),(#51),.T.,.CARTESIAN.", "(PARAMETER_VALUE(-1.5707963267948966)),(PARAMETER_VALUE(1.5707963267948966)),.T.,.PARAMETER."];
        for trim in trims {
            let extra = format!(
                "#16=TRIMMED_CURVE('',#18,{trim});
#17=AXIS1_PLACEMENT('',#100,#102);
#18=CIRCLE('',#120,5.);
#120=AXIS2_PLACEMENT_3D('',#100,#121,#103);
#121=DIRECTION('',(0.,-1.,0.));
"
            );
            let r = read(sphere(POLES, "SURFACE_OF_REVOLUTION('',#16,#17)", &extra).as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "{trim}");
            assert_on_sphere(m, 0.005);
            let want = turned(&meridian(5.0, -6, 6)) * 1e-9;
            assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        }
    }

    #[test]
    fn a_whole_torus_opens_closed_with_its_hole_through() {
        // a face with no bounds on a torus (major radius 10, minor 3), and on a circle of radius 3 at x = 10 turned round
        // the z axis
        let circle = "#16=AXIS1_PLACEMENT('',#100,#102);
#18=CIRCLE('',#120,3.);
#120=AXIS2_PLACEMENT_3D('',#122,#121,#103);
#121=DIRECTION('',(0.,-1.,0.));
#122=CARTESIAN_POINT('',(10.,0.,0.));
";
        for surface in ["TOROIDAL_SURFACE('',#110,10.,3.)", "SURFACE_OF_REVOLUTION('',#18,#16)"] {
            let body = format!("{AXES}#10=ADVANCED_FACE('',(),#13,.T.);\n#13={surface};\n{circle}");
            let r = read(model("#10", &body).as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 0), "{surface}: a closed surface with one hole through it");
            for p in &m.positions {
                let d = (p[0].hypot(p[1]) - 0.01).powi(2) + p[2] * p[2];
                assert!((d - 9e-6).abs() < 1e-14, "{p:?} is off the torus");
            }
            // the 24-gon of radius 3 turned in 24 steps: 2 R gon(1) gon(3) = 1736.311 mm3 (the true torus 1776.529 mm3)
            let profile: Vec<(f64, f64)> =
                (0..=24).map(|k| (k as f64 * 15.0).to_radians()).map(|a| (10.0 + 3.0 * a.cos(), 3.0 * a.sin())).collect();
            let want = turned(&profile) * 1e-9;
            assert!((want - 2.0 * 10.0 * gon(1.0) * gon(3.0) * 1e-9).abs() < want * 1e-12);
            assert!((volume(m) - want).abs() < want * 1e-9, "{surface}: {} {want}", volume(m));
        }
    }

    #[test]
    fn a_whole_torus_bounded_by_its_seams_is_whole_whichever_way_they_run() {
        // one loop (the torus of the test above): once round the axis on the outer equator, once round the tube at x > 0,
        // and back along both; run the way u then v grow it agrees with the sense .T., the other way with .F.
        let torus = |sense: &str, bound: &str| {
            let body = format!(
                "{AXES}#10=ADVANCED_FACE('',(#11),#12,{sense});
#11=FACE_OUTER_BOUND('',#13,{bound});
#12=TOROIDAL_SURFACE('',#110,10.,3.);
#13=EDGE_LOOP('',(#14,#15,#16,#17));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#20,.F.);
#17=ORIENTED_EDGE('',*,*,#21,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#21=EDGE_CURVE('',#30,#30,#41,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#110,13.);
#41=CIRCLE('',#120,3.);
#50=CARTESIAN_POINT('',(13.,0.,0.));
#120=AXIS2_PLACEMENT_3D('',#122,#121,#103);
#121=DIRECTION('',(0.,-1.,0.));
#122=CARTESIAN_POINT('',(10.,0.,0.));
"
            );
            read(model("#10", &body).as_bytes()).unwrap()
        };
        let whole = 2.0 * 10.0 * gon(1.0) * gon(3.0) * 1e-9;
        for (sense, bound) in [(".T.", ".T."), (".F.", ".F."), (".T.", ".F."), (".F.", ".T.")] {
            let r = torus(sense, bound);
            assert!(r.skipped.is_empty(), "{sense} {bound}: {:?}", r.skipped);
            assert_eq!(r.notes, ran_against("tori", sense != bound), "{sense} {bound}");
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 0), "{sense} {bound}");
            // facing out with the sense .T., in with .F.
            let want = if sense == ".T." { whole } else { -whole };
            assert!((volume(m) - want).abs() < whole * 1e-9, "{sense} {bound}: {} {want}", volume(m));
        }
    }

    #[test]
    fn a_circle_moved_along_a_vector_is_a_cylinder() {
        // the bottom circle moved 10 mm up: the cylinder's prism
        let r = read(cylinder("SURFACE_OF_LINEAR_EXTRUSION('',#40,#52)", ".T.").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let want = gon(5.0) * 10.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_surface_offset_from_a_sphere_is_the_bigger_sphere() {
        // the hemisphere of radius 5 on a sphere of radius 3 offset 2 out: drawn as a sphere is, 254.410 mm3
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=OFFSET_SURFACE('',#15,2.,.F.);
#15=SPHERICAL_SURFACE('',#110,3.);
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#110,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
"
        );
        let r = read(model("#10,#60", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        assert_on_sphere(m, 0.005);
        let want = turned(&meridian(5.0, 0, 6)) * 1e-9;
        assert!((want * 1e9 - 254.40952255126038).abs() < 1e-9);
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    /// A prism from z = `low` up to a face on `top` (the text after `#12=`) through its four top corners #54 to #57, given as
    /// (x, y, z); its bottom and sides flat FACEs.
    fn prism_under(corners: [(f64, f64, f64); 4], low: f64, top: &str) -> String {
        let mut body = String::new();
        for (k, (x, y, z)) in corners.into_iter().enumerate() {
            body += &format!("#{}=CARTESIAN_POINT('',({x:?},{y:?},{low:?}));\n", 50 + k);
            body += &format!("#{}=CARTESIAN_POINT('',({x:?},{y:?},{z:?}));\n", 54 + k);
        }
        body += &format!("#10=ADVANCED_FACE('',(#11),#12,.T.);\n#11=FACE_OUTER_BOUND('',#13,.T.);\n#12={top};\n");
        body += "#13=POLY_LOOP('',(#54,#55,#56,#57));\n#20=FACE('',(#21));\n#21=FACE_OUTER_BOUND('',#22,.T.);\n";
        body += "#22=POLY_LOOP('',(#50,#53,#52,#51));\n";
        for k in 0..4 {
            let (f, a, b) = (30 + 3 * k, 50 + k, 50 + (k + 1) % 4);
            body += &format!(
                "#{f}=FACE('',(#{}));\n#{}=FACE_OUTER_BOUND('',#{},.T.);\n#{}=POLY_LOOP('',(#{a},#{b},#{},#{}));\n",
                f + 1,
                f + 1,
                f + 2,
                f + 2,
                b + 4,
                a + 4
            );
        }
        model("#10,#20,#30,#33,#36,#39", &body)
    }

    /// A B-spline surface of degree 1 each way on a net of two rows (the text of its points' ids).
    fn bilinear(net: &str) -> String {
        format!("B_SPLINE_SURFACE_WITH_KNOTS('',1,1,({net}),.UNSPECIFIED.,.F.,.F.,.F.,(2,2),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.)")
    }

    /// A four-sided prism 5 mm high on the quadrilateral (0, 0), (10, 0), (8, 6), (2, 8): 56 mm2, 280 mm3.
    const QUAD: [(f64, f64, f64); 4] = [(0.0, 0.0, 5.0), (10.0, 0.0, 5.0), (8.0, 6.0, 5.0), (2.0, 8.0, 5.0)];

    #[test]
    fn a_flat_b_spline_face_opens_flat_and_so_does_one_offset() {
        // the top on a patch through its corners (with its knots, and as a Bezier patch, its knots implied), and on a patch
        // 1 mm below them offset 1 mm along its normal (+z)
        let below = format!(
            "OFFSET_SURFACE('',#14,1.,.F.);\n#14={};\n#60=CARTESIAN_POINT('',(0.,0.,4.));\n#61=CARTESIAN_POINT('',(10.,0.,4.));
#62=CARTESIAN_POINT('',(8.,6.,4.));\n#63=CARTESIAN_POINT('',(2.,8.,4.))",
            bilinear("(#60,#63),(#61,#62)")
        );
        let bezier = "BEZIER_SURFACE('',1,1,((#54,#57),(#55,#56)),.UNSPECIFIED.,.F.,.F.,.F.)".to_string();
        for top in [bilinear("(#54,#57),(#55,#56)"), bezier, below] {
            let r = read(prism_under(QUAD, 0.0, &top).as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2));
            assert_eq!(m.faces.iter().filter(|f| f.len() == 3).count(), 2, "a flat top: two triangles");
            assert!((volume(m) - 280e-9).abs() < 280e-9 * 1e-9, "{}", volume(m));
        }
    }

    #[test]
    fn a_saddle_opens_on_the_saddle_with_the_volume_its_triangles_hold() {
        // z = x y / 10 over the square 10 mm a side, on a block down to z = -10: under the true saddle 1000 + 250 mm3
        let corners = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 10.0), (0.0, 10.0, 0.0)];
        let r = read(prism_under(corners, -10.0, &bilinear("(#54,#57),(#55,#56)")).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let top: Vec<&Vec<u32>> = m.faces.iter().filter(|f| f.len() == 3).collect();
        assert!(top.len() > 8, "points inside, where the saddle bends: {} triangles", top.len());
        // in metres z = k x y with k = 100; a flat triangle T under it differs from it by the integral of the plane through
        // its corners less k x y: |T| / 12 * k * (the sum over its edges of dx dy), as for any quadratic
        let k = 100.0;
        let mut want = 1250e-9;
        for t in top {
            let p: Vec<V3> = t.iter().map(|&v| m.positions[v as usize]).collect();
            assert!(p.iter().all(|q| (q[2] - k * q[0] * q[1]).abs() < 1e-15), "{p:?} is off the saddle");
            let area = ((p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1])).abs() / 2.0;
            let edges: f64 = (0..3).map(|i| (p[(i + 1) % 3][0] - p[i][0]) * (p[(i + 1) % 3][1] - p[i][1])).sum();
            want += area / 12.0 * k * edges;
        }
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    /// A quarter of a cylinder of radius 5 mm and height 10 mm (x, y > 0): its wall on a rational B-spline (a quarter circle
    /// of degree 2, weights 1, 1/sqrt 2, 1, moved up), `bottom` and `top` its arcs' curves; its sides and ends flat FACEs.
    fn quarter_cylinder(bottom: &str, top: &str) -> String {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=(BOUNDED_SURFACE()B_SPLINE_SURFACE(2,1,((#60,#61),(#62,#63),(#64,#65)),.UNSPECIFIED.,.F.,.F.,.F.)B_SPLINE_SURFACE_WITH_KNOTS((3,3),(2,2),(0.,1.),(0.,1.),.UNSPECIFIED.)GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_SURFACE(((1.,1.),({w:?},{w:?}),(1.,1.)))REPRESENTATION_ITEM('')SURFACE());
#13=EDGE_LOOP('',(#14,#15,#16,#17));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#22,.F.);
#17=ORIENTED_EDGE('',*,*,#23,.F.);
#20=EDGE_CURVE('',#30,#31,#40,.T.);
#21=EDGE_CURVE('',#31,#33,#41,.T.);
#22=EDGE_CURVE('',#32,#33,#42,.T.);
#23=EDGE_CURVE('',#30,#32,#43,.T.);
#24=EDGE_CURVE('',#30,#34,#44,.T.);
#25=EDGE_CURVE('',#34,#31,#45,.T.);
#26=EDGE_CURVE('',#33,#35,#46,.T.);
#27=EDGE_CURVE('',#35,#32,#47,.T.);
#28=EDGE_CURVE('',#34,#35,#48,.T.);
#30=VERTEX_POINT('',#60);
#31=VERTEX_POINT('',#64);
#32=VERTEX_POINT('',#61);
#33=VERTEX_POINT('',#65);
#34=VERTEX_POINT('',#100);
#35=VERTEX_POINT('',#101);
#40={bottom};
#41=LINE('',#64,#52);
#42={top};
#43=LINE('',#60,#52);
#44=LINE('',#60,#53);
#45=LINE('',#100,#56);
#46=LINE('',#65,#57);
#47=LINE('',#101,#58);
#48=LINE('',#100,#52);
#52=VECTOR('',#102,10.);
#53=VECTOR('',#105,5.);
#56=VECTOR('',#106,5.);
#57=VECTOR('',#107,5.);
#58=VECTOR('',#103,5.);
#105=DIRECTION('',(-1.,0.,0.));
#106=DIRECTION('',(0.,1.,0.));
#107=DIRECTION('',(0.,-1.,0.));
#60=CARTESIAN_POINT('',(5.,0.,0.));
#61=CARTESIAN_POINT('',(5.,0.,10.));
#62=CARTESIAN_POINT('',(5.,5.,0.));
#63=CARTESIAN_POINT('',(5.,5.,10.));
#64=CARTESIAN_POINT('',(0.,5.,0.));
#65=CARTESIAN_POINT('',(0.,5.,10.));
#70=FACE('',(#71));
#71=FACE_OUTER_BOUND('',#72,.T.);
#72=EDGE_LOOP('',(#73,#74,#75,#76));
#73=ORIENTED_EDGE('',*,*,#28,.T.);
#74=ORIENTED_EDGE('',*,*,#26,.F.);
#75=ORIENTED_EDGE('',*,*,#21,.F.);
#76=ORIENTED_EDGE('',*,*,#25,.F.);
#80=FACE('',(#81));
#81=FACE_OUTER_BOUND('',#82,.T.);
#82=EDGE_LOOP('',(#83,#84,#85,#86));
#83=ORIENTED_EDGE('',*,*,#24,.F.);
#84=ORIENTED_EDGE('',*,*,#23,.T.);
#85=ORIENTED_EDGE('',*,*,#27,.F.);
#86=ORIENTED_EDGE('',*,*,#28,.F.);
#90=FACE('',(#91));
#91=FACE_OUTER_BOUND('',#92,.T.);
#92=EDGE_LOOP('',(#93,#94,#95));
#93=ORIENTED_EDGE('',*,*,#20,.F.);
#94=ORIENTED_EDGE('',*,*,#24,.T.);
#95=ORIENTED_EDGE('',*,*,#25,.T.);
#120=FACE('',(#121));
#121=FACE_OUTER_BOUND('',#122,.T.);
#122=EDGE_LOOP('',(#123,#124,#125));
#123=ORIENTED_EDGE('',*,*,#22,.T.);
#124=ORIENTED_EDGE('',*,*,#26,.T.);
#125=ORIENTED_EDGE('',*,*,#27,.T.);
"
        );
        model("#10,#70,#80,#90,#120", &body)
    }

    /// A rational B-spline of degree 2 through `points` (ids), with knots `mults` at `knots`, every second weight 1/sqrt 2.
    fn conic_spline(points: &str, mults: &str, knots: &str, n: usize) -> String {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let weights: Vec<String> = (0..n).map(|i| if i % 2 == 1 { format!("{w:?}") } else { "1.".into() }).collect();
        format!(
            "(BOUNDED_CURVE()B_SPLINE_CURVE(2,({points}),.CIRCULAR_ARC.,.F.,.F.)B_SPLINE_CURVE_WITH_KNOTS(({mults}),({knots}),.UNSPECIFIED.)CURVE()GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_CURVE(({}))REPRESENTATION_ITEM(''))",
            weights.join(",")
        )
    }

    #[test]
    fn a_rational_b_spline_wall_opens_as_the_prism_of_its_circle_segments() {
        // its arcs as circles, and as the same quarter circles written as rational B-splines: in segments of 15 degrees
        let arcs = [
            ("CIRCLE('',#110,5.)".to_string(), "CIRCLE('',#111,5.)".to_string()),
            (conic_spline("#60,#62,#64", "3,3", "0.,1.", 3), conic_spline("#61,#63,#65", "3,3", "0.,1.", 3)),
        ];
        for (bottom, top) in arcs {
            let r = read(quarter_cylinder(&bottom, &top).as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "{bottom}");
            // six segments to each arc, every corner of the wall on the cylinder
            assert_eq!(m.positions.len(), 2 * 7 + 2);
            assert!(m.positions.iter().all(|p| (p[0].hypot(p[1]) - 0.005).abs() < 1e-12 || p[0].hypot(p[1]) == 0.0));
            // a quarter of the 24-gon prism: 10 * 75 sin 15 degrees mm3
            let want = gon(5.0) / 4.0 * 10.0 * 1e-9;
            assert!((volume(m) - want).abs() < want * 1e-9, "{bottom}: {} {want}", volume(m));
        }
    }

    #[test]
    fn a_disc_bounded_by_a_rational_b_spline_circle_has_24_corners_on_it() {
        // the circle of radius 5 as nine control points round a square, knots every quarter
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#110,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#60);
#40={};
#60=CARTESIAN_POINT('',(5.,0.,0.));
#61=CARTESIAN_POINT('',(5.,5.,0.));
#62=CARTESIAN_POINT('',(0.,5.,0.));
#63=CARTESIAN_POINT('',(-5.,5.,0.));
#64=CARTESIAN_POINT('',(-5.,0.,0.));
#65=CARTESIAN_POINT('',(-5.,-5.,0.));
#66=CARTESIAN_POINT('',(0.,-5.,0.));
#67=CARTESIAN_POINT('',(5.,-5.,0.));
",
            conic_spline("#60,#61,#62,#63,#64,#65,#66,#67,#60", "3,2,2,2,3", "0.,0.25,0.5,0.75,1.", 9)
        )
        .replace("ADVANCED_FACE('',(#11),#110,.T.)", "ADVANCED_FACE('',(#11),#12,.T.)")
        .replace("#13=EDGE_LOOP", "#12=PLANE('',#110);\n#13=EDGE_LOOP");
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.faces[0].len(), 24);
        assert!(corners(m, &m.faces[0]).iter().all(|p| (length(*p) - 0.005).abs() < 1e-12));
        // the corners 15 degrees apart, as near as a regular 24-gon's area shows
        let area = area_normal(&m.positions, &m.faces[0])[2] / 2.0;
        assert!((area - gon(5.0) * 1e-6).abs() < gon(5.0) * 1e-6 * 1e-9, "{area}");
    }

    #[test]
    fn a_b_spline_face_that_cannot_be_made_on_its_surface_is_made_from_its_outline() {
        // the quad's top on a patch 1 mm below its corners, and on a net of three rows whose knots are for two
        let below = format!(
            "{};\n#60=CARTESIAN_POINT('',(0.,0.,4.));\n#61=CARTESIAN_POINT('',(10.,0.,4.));\n#62=CARTESIAN_POINT('',(8.,6.,4.));
#63=CARTESIAN_POINT('',(2.,8.,4.))",
            bilinear("(#60,#63),(#61,#62)")
        );
        let cases = [(below, "a corner off its surface"), (bilinear("(#54,#57),(#55,#56),(#55,#56)"), "a surface that could not be read")];
        for (top, why) in cases {
            let r = read(prism_under(QUAD, 0.0, &top).as_bytes()).unwrap();
            assert!(r.skipped.is_empty(), "{:?}", r.skipped);
            assert_eq!(r.notes, vec![format!("1 face on B-spline surfaces made from their outline only ({why})")]);
            let m = &r.scene.root.mesh;
            assert_eq!(m.faces.len(), 6, "the top one face through its corners");
            assert!((volume(m) - 280e-9).abs() < 280e-9 * 1e-9, "{}", volume(m));
        }
    }

    // ---- trimmed surfaces, loops round a torus's tube, loose B-splines, patches gathered to a point, outer bounds ----

    /// The ball of radius 5 mm less its eighth between the positive axes: the sphere's face bounded by the eighth's loop
    /// (along the equator from x to y, up to the north pole, back down to x) used turned round, marked `bound`, and a
    /// quarter disc on each plane between two of the axes; `shell` the faces read.
    fn less_eighth(bound: &str, shell: &str) -> String {
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11={bound}('',#13,.F.);
#12=SPHERICAL_SURFACE('',#110,5.);
#13=EDGE_LOOP('',(#14,#15,#16));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#16=ORIENTED_EDGE('',*,*,#22,.F.);
#20=EDGE_CURVE('',#30,#31,#40,.T.);
#21=EDGE_CURVE('',#31,#32,#41,.T.);
#22=EDGE_CURVE('',#30,#32,#42,.T.);
#23=EDGE_CURVE('',#33,#30,#43,.T.);
#24=EDGE_CURVE('',#33,#31,#44,.T.);
#25=EDGE_CURVE('',#33,#32,#45,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#32=VERTEX_POINT('',#52);
#33=VERTEX_POINT('',#100);
#40=CIRCLE('',#110,5.);
#41=CIRCLE('',#120,5.);
#42=CIRCLE('',#122,5.);
#43=LINE('',#100,#46);
#44=LINE('',#100,#47);
#45=LINE('',#100,#48);
#46=VECTOR('',#103,5.);
#47=VECTOR('',#121,5.);
#48=VECTOR('',#102,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#51=CARTESIAN_POINT('',(0.,5.,0.));
#52=CARTESIAN_POINT('',(0.,0.,5.));
#120=AXIS2_PLACEMENT_3D('',#100,#103,#121);
#121=DIRECTION('',(0.,1.,0.));
#122=AXIS2_PLACEMENT_3D('',#100,#123,#103);
#123=DIRECTION('',(0.,-1.,0.));
#124=AXIS2_PLACEMENT_3D('',#100,#121,#102);
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#110);
#63=EDGE_LOOP('',(#64,#65,#66));
#64=ORIENTED_EDGE('',*,*,#23,.T.);
#65=ORIENTED_EDGE('',*,*,#20,.T.);
#66=ORIENTED_EDGE('',*,*,#24,.F.);
#70=ADVANCED_FACE('',(#71),#72,.T.);
#71=FACE_OUTER_BOUND('',#73,.T.);
#72=PLANE('',#120);
#73=EDGE_LOOP('',(#74,#75,#76));
#74=ORIENTED_EDGE('',*,*,#24,.T.);
#75=ORIENTED_EDGE('',*,*,#21,.T.);
#76=ORIENTED_EDGE('',*,*,#25,.F.);
#80=ADVANCED_FACE('',(#81),#82,.T.);
#81=FACE_OUTER_BOUND('',#83,.T.);
#82=PLANE('',#124);
#83=EDGE_LOOP('',(#84,#85,#86));
#84=ORIENTED_EDGE('',*,*,#25,.T.);
#85=ORIENTED_EDGE('',*,*,#22,.F.);
#86=ORIENTED_EDGE('',*,*,#23,.F.);
"
        );
        model(shell, &body)
    }

    /// The ball less its eighth, as Daedalus draws a sphere (its grid lines on the three planes): seven eighths of the drawn
    /// sphere's 508.819 mm3.
    fn assert_less_eighth(r: &Read) {
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let want = 7.0 / 8.0 * turned(&meridian(5.0, -6, 6)) * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.005; 3])) < 1e-12 && length(sub(lo, [-0.005; 3])) < 1e-12, "{lo:?} {hi:?}");
    }

    #[test]
    fn a_sphere_less_its_corner_eighth_opens_closed() {
        let r = read(less_eighth("FACE_BOUND", "#10,#60,#70,#80").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        assert_less_eighth(&r);
    }

    #[test]
    fn an_outer_bound_round_the_larger_side_of_a_sphere_is_read_so_when_its_shell_closes_facing_out() {
        // the ball less its eighth with the sphere's one loop marked as its outer bound: the discs beside it run along the
        // loop's edges the other way, as faces of one closed surface do, and with the face the larger side its sense says
        // the shell closes facing out of what it holds, so the face is that, with nothing to note
        let r = read(less_eighth("FACE_OUTER_BOUND", "#10,#60,#70,#80").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        assert_less_eighth(&r);
        // alone, or with a disc missing so that the shell does not close, the face cannot tell that from a file whose sense
        // is wrong: it lies inside its outer bound (every corner between the positive axes), and is noted
        for shell in ["#10", "#10,#60,#70"] {
            let r = read(less_eighth("FACE_OUTER_BOUND", shell).as_bytes()).unwrap();
            assert!(r.skipped.is_empty(), "{shell}: {:?}", r.skipped);
            assert_eq!(r.notes, ran_against("spheres", true), "{shell}");
            let (lo, hi) = r.scene.root.mesh.bounds().unwrap();
            assert!(length(lo) < 1e-12 && length(sub(hi, [0.005; 3])) < 1e-12, "{shell}: {lo:?} {hi:?}");
        }
        let eighth = std::f64::consts::PI * 25.0 / 2.0 * 1e-6;
        let got = tri_area(&read(less_eighth("FACE_OUTER_BOUND", "#10").as_bytes()).unwrap().scene.root.mesh);
        assert!(got < eighth && got > 0.97 * eighth, "{got} of {eighth}");
        // a sphere with one hole: its circle the outer bound, the disc closing it beside it; and the same shell used turned
        // round, where it is to face into what it holds
        let face = "#10=ADVANCED_FACE('',(#16),#13,.T.);";
        let text = sphere(face, "SPHERICAL_SURFACE('',#110,5.)", &LESS_CAP.replace("#16=FACE_BOUND", "#16=FACE_OUTER_BOUND"))
            .replace("OPEN_SHELL('',(#10))", "OPEN_SHELL('',(#10,#60))");
        let used_turned = text.replace(
            "#4=SHELL_BASED_SURFACE_MODEL('',(#5));",
            "#4=SHELL_BASED_SURFACE_MODEL('',(#6));\n#6=ORIENTED_OPEN_SHELL('',*,#5,.F.);",
        );
        assert_ne!(text, used_turned);
        for (text, way) in [(text, 1.0), (used_turned, -1.0)] {
            let r = read(text.as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{way}: {:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2));
            let v = way * volume(m);
            assert!(v < LESS_CAP_VOLUME && v > 0.97 * LESS_CAP_VOLUME, "{v} of {LESS_CAP_VOLUME}");
        }
    }

    #[test]
    fn a_face_whose_sense_runs_against_its_closed_shell_is_turned_inside_its_outer_bound() {
        // the cap beyond x = 4 and the disc closing it, one shell facing out but for the sphere's sense, which says the face
        // is the larger side, facing in. The disc runs along the circle the other way, so the loop is right; with the face
        // the larger side the shell would close facing into what it holds, so the sense is wrong: the face is the cap,
        // turned to face out, and noted
        let good = read(cap_and_disc(".T.", ".F.", ".T.").as_bytes()).unwrap();
        assert!(good.skipped.is_empty() && good.notes.is_empty(), "{:?} {:?}", good.skipped, good.notes);
        let want = volume(&good.scene.root.mesh);
        let r = read(cap_and_disc(".F.", ".F.", ".T.").as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let note = "1 face on spheres whose sense ran against their shell (turned, the face kept inside its outer bound)";
        assert_eq!(r.notes, vec![note.to_string()]);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(lo, [0.004, -0.003, -0.003])) < 1e-12 && length(sub(hi, [0.005, 0.003, 0.003])) < 1e-12, "{lo:?} {hi:?}");
        assert!(want > 0.0 && (volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    /// Every corner of the mesh on the torus of major radius 10 mm and minor radius 3 round the z axis.
    fn assert_on_torus(m: &Mesh) {
        for p in &m.positions {
            let d = (p[0].hypot(p[1]) - 0.01).powi(2) + p[2] * p[2];
            assert!((d - 9e-6).abs() < 1e-14, "{p:?} is off the torus");
        }
    }

    #[test]
    fn an_elbow_of_a_torus_opens_between_the_circles_round_its_tube() {
        // a quarter of the torus (major radius 10, minor 3) between the circles round its tube at x = 0 and y = 0, as an
        // elbow of a pipe, closed by a disc in each circle
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11,#12),#13,.T.);
#11=FACE_BOUND('',#14,.T.);
#12=FACE_BOUND('',#15,.T.);
#13=TOROIDAL_SURFACE('',#110,10.,3.);
#14=EDGE_LOOP('',(#16));
#15=EDGE_LOOP('',(#17));
#16=ORIENTED_EDGE('',*,*,#20,.F.);
#17=ORIENTED_EDGE('',*,*,#21,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#21=EDGE_CURVE('',#31,#31,#41,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#40=CIRCLE('',#120,3.);
#41=CIRCLE('',#121,3.);
#50=CARTESIAN_POINT('',(13.,0.,0.));
#51=CARTESIAN_POINT('',(0.,13.,0.));
#52=CARTESIAN_POINT('',(10.,0.,0.));
#53=CARTESIAN_POINT('',(0.,10.,0.));
#54=DIRECTION('',(0.,-1.,0.));
#55=DIRECTION('',(0.,1.,0.));
#56=DIRECTION('',(-1.,0.,0.));
#120=AXIS2_PLACEMENT_3D('',#52,#54,#103);
#121=AXIS2_PLACEMENT_3D('',#53,#103,#55);
#122=AXIS2_PLACEMENT_3D('',#53,#56,#55);
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#120);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.T.);
#70=ADVANCED_FACE('',(#71),#72,.T.);
#71=FACE_OUTER_BOUND('',#73,.T.);
#72=PLANE('',#122);
#73=EDGE_LOOP('',(#74));
#74=ORIENTED_EDGE('',*,*,#21,.F.);
"
        );
        let r = read(model("#10,#60,#70", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        assert_on_torus(m);
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.013, 0.013, 0.003])) < 1e-12 && length(sub(lo, [0.0, 0.0, -0.003])) < 1e-12, "{lo:?} {hi:?}");
        // a quarter of the whole torus drawn as Daedalus draws one, 2 R gon(1) gon(3) / 4 = 434.078 mm3
        let want = 10.0 * gon(1.0) * gon(3.0) / 2.0 * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn the_inner_half_of_a_torus_opens_on_the_side_its_loops_say() {
        // the torus (major radius 10, minor 3) between its top and bottom circles, on the side towards the axis, the way
        // its two circles run says; a cylinder of radius 10 between the same circles closes it
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11,#12),#13,.T.);
#11=FACE_BOUND('',#14,.T.);
#12=FACE_BOUND('',#15,.T.);
#13=TOROIDAL_SURFACE('',#110,10.,3.);
#14=EDGE_LOOP('',(#16));
#15=EDGE_LOOP('',(#17));
#16=ORIENTED_EDGE('',*,*,#20,.T.);
#17=ORIENTED_EDGE('',*,*,#21,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#21=EDGE_CURVE('',#31,#31,#41,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#40=CIRCLE('',#120,10.);
#41=CIRCLE('',#121,10.);
#50=CARTESIAN_POINT('',(10.,0.,3.));
#51=CARTESIAN_POINT('',(10.,0.,-3.));
#52=CARTESIAN_POINT('',(0.,0.,3.));
#53=CARTESIAN_POINT('',(0.,0.,-3.));
#120=AXIS2_PLACEMENT_3D('',#52,#102,#103);
#121=AXIS2_PLACEMENT_3D('',#53,#102,#103);
#60=ADVANCED_FACE('',(#61,#62),#63,.T.);
#61=FACE_BOUND('',#64,.T.);
#62=FACE_BOUND('',#65,.T.);
#63=CYLINDRICAL_SURFACE('',#110,10.);
#64=EDGE_LOOP('',(#66));
#65=EDGE_LOOP('',(#67));
#66=ORIENTED_EDGE('',*,*,#21,.T.);
#67=ORIENTED_EDGE('',*,*,#20,.F.);
"
        );
        let r = read(model("#10,#60", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 0), "a ring");
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.01, 0.01, 0.003])) < 1e-12 && length(sub(lo, [-0.01, -0.01, -0.003])) < 1e-12, "{lo:?} {hi:?}");
        // up the cylinder, then down the inside of the tube from 90 to 270 degrees, turned in 24 steps: 279.230 mm3
        let profile: Vec<(f64, f64)> = std::iter::once((10.0, -3.0))
            .chain((6..=18).map(|k| (k as f64 * 15.0).to_radians()).map(|a| (10.0 + 3.0 * a.cos(), 3.0 * a.sin())))
            .collect();
        let want = turned(&profile) * 1e-9;
        assert!((volume(m) - want).abs() < want * 1e-9, "{} {want}", volume(m));
    }

    #[test]
    fn a_wall_between_two_circles_opens_on_a_surface_closed_round_its_v_too() {
        // the wall of the cylinder test bounded by its two circles alone, on the cylinder (round in u) and on a rational
        // B-spline closed in v instead (a line along z in u, the circle of nine points in v; its normal S_u x S_v points
        // in, so the face's sense is .F.), a disc in each circle: the 24-gon prism either way
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let round = [(5, 0), (5, 5), (0, 5), (-5, 5), (-5, 0), (-5, -5), (0, -5), (5, -5)];
        let mut points = String::new();
        for (row, z) in [(200, 0), (210, 10)] {
            for (k, (x, y)) in round.iter().enumerate() {
                points += &format!("#{}=CARTESIAN_POINT('',({x}.,{y}.,{z}.));\n", row + k);
            }
        }
        let row = |first: usize| (0..9).map(|k| format!("#{}", first + k % 8)).collect::<Vec<_>>().join(",");
        let weights = (0..9).map(|k| if k % 2 == 1 { format!("{w:?}") } else { "1.".into() }).collect::<Vec<_>>().join(",");
        let spline = format!(
            "(BOUNDED_SURFACE()B_SPLINE_SURFACE(1,2,(({}),({})),.UNSPECIFIED.,.F.,.T.,.F.)B_SPLINE_SURFACE_WITH_KNOTS((2,2),(3,2,2,2,3),(0.,1.),(0.,0.25,0.5,0.75,1.),.UNSPECIFIED.)GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_SURFACE((({weights}),({weights})))REPRESENTATION_ITEM('')SURFACE())",
            row(200),
            row(210)
        );
        for (surface, sense) in [("CYLINDRICAL_SURFACE('',#110,5.)".to_string(), ".T."), (spline, ".F.")] {
            let body = format!(
                "{AXES}#10=ADVANCED_FACE('',(#11,#12),#13,{sense});
#11=FACE_BOUND('',#14,.T.);
#12=FACE_BOUND('',#15,.T.);
#13={surface};
#14=EDGE_LOOP('',(#16));
#15=EDGE_LOOP('',(#17));
#16=ORIENTED_EDGE('',*,*,#20,.T.);
#17=ORIENTED_EDGE('',*,*,#22,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#22=EDGE_CURVE('',#31,#31,#42,.T.);
#30=VERTEX_POINT('',#50);
#31=VERTEX_POINT('',#51);
#40=CIRCLE('',#110,5.);
#42=CIRCLE('',#111,5.);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#51=CARTESIAN_POINT('',(5.,0.,10.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.F.);
#70=ADVANCED_FACE('',(#71),#72,.T.);
#71=FACE_OUTER_BOUND('',#73,.T.);
#72=PLANE('',#111);
#73=EDGE_LOOP('',(#74));
#74=ORIENTED_EDGE('',*,*,#22,.T.);
{points}"
            );
            let r = read(model("#10,#60,#70", &body).as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{sense}: {:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "{sense}");
            assert!(m.positions.iter().all(|p| (p[0].hypot(p[1]) - 0.005).abs() < 1e-12), "{sense}: on the cylinder");
            let want = gon(5.0) * 10.0 * 1e-9;
            assert!((volume(m) - want).abs() < want * 1e-9, "{sense}: {} {want}", volume(m));
        }
    }

    #[test]
    fn a_loop_round_a_torus_s_tube_with_nothing_across_from_it_is_refused() {
        // one circle round the tube parts nothing from the rest of the torus: no face is guessed
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#13,.T.);
#11=FACE_BOUND('',#14,.T.);
#13=TOROIDAL_SURFACE('',#110,10.,3.);
#14=EDGE_LOOP('',(#16));
#16=ORIENTED_EDGE('',*,*,#20,.T.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#50);
#40=CIRCLE('',#120,3.);
#50=CARTESIAN_POINT('',(13.,0.,0.));
#52=CARTESIAN_POINT('',(10.,0.,0.));
#54=DIRECTION('',(0.,-1.,0.));
#120=AXIS2_PLACEMENT_3D('',#52,#54,#103);
"
        );
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.scene.root.mesh.faces.is_empty());
        assert_eq!(
            r.skipped,
            vec!["1 face on tori that could not be made (a loop round the tube with no loop across from it)".to_string()]
        );
    }

    #[test]
    fn loose_b_spline_curves_of_any_degree_come_in_segments() {
        // a parabola as a B-spline of degree 2, and a quarter circle of radius 5 as a rational one, as loose lines: in
        // segments that turn at most 15 degrees each, every corner on its curve
        let text = wireframe(
            "#82,#83",
            &format!(
                "#82=B_SPLINE_CURVE_WITH_KNOTS('',2,(#40,#41,#42),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);
#83={};
#40=CARTESIAN_POINT('',(0.,0.,0.));
#41=CARTESIAN_POINT('',(5.,10.,0.));
#42=CARTESIAN_POINT('',(10.,0.,0.));
#50=CARTESIAN_POINT('',(5.,0.,1.));
#51=CARTESIAN_POINT('',(5.,5.,1.));
#52=CARTESIAN_POINT('',(0.,5.,1.));
",
                conic_spline("#50,#51,#52", "3,3", "0.,1.", 3)
            ),
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        // the parabola y = 2 x - x^2 / 5 (mm) turns from a slope of 2 to -2, 126.9 degrees: 9 segments; the quarter circle 6
        assert_eq!(m.lines.len(), 9 + 6);
        let mm = |v: u32| m.positions[v as usize].map(|c| c * 1e3);
        let (parabola, arc): (Vec<[u32; 2]>, Vec<[u32; 2]>) = m.lines.iter().partition(|l| mm(l[0])[2] == 0.0);
        assert_eq!((parabola.len(), arc.len()), (9, 6));
        for p in parabola.iter().flatten().map(|&v| mm(v)) {
            assert!((p[1] - (2.0 * p[0] - p[0] * p[0] / 5.0)).abs() < 1e-9 && (0.0..=10.0).contains(&p[0]), "{p:?}");
        }
        for p in arc.iter().flatten().map(|&v| mm(v)) {
            assert!((p[0].hypot(p[1]) - 5.0).abs() < 1e-9 && (p[2] - 1.0).abs() < 1e-12, "{p:?}");
        }
        // they run end to end, from each curve's start to its end
        let ends = |run: &[[u32; 2]]| [mm(run[0][0]), mm(run[run.len() - 1][1])];
        assert!(run_chained(&parabola) && run_chained(&arc));
        let [a, b] = ends(&parabola);
        assert!(length(a) < 1e-9 && length(sub(b, [10.0, 0.0, 0.0])) < 1e-9, "{a:?} {b:?}");
        let [a, b] = ends(&arc);
        assert!(length(sub(a, [5.0, 0.0, 1.0])) < 1e-9 && length(sub(b, [0.0, 5.0, 1.0])) < 1e-9, "{a:?} {b:?}");
    }

    /// Whether each line starts where the one before it ended.
    fn run_chained(run: &[[u32; 2]]) -> bool {
        run.windows(2).all(|w| w[0][1] == w[1][0])
    }

    /// A wireframe of `curves` (ids in a GEOMETRIC_CURVE_SET) among `body`, in millimetres.
    fn wireframe(curves: &str, body: &str) -> String {
        format!(
            "{HEAD}#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));
#80=GEOMETRICALLY_BOUNDED_WIREFRAME_SHAPE_REPRESENTATION('',(#81),#2);
#81=GEOMETRIC_CURVE_SET('',({curves}));
{body}{TAIL}"
        )
    }

    #[test]
    fn loose_curves_that_meet_at_a_point_join_there() {
        // two B-splines of degree 2 that share the point (10, 0, 0), the second ending where a polyline starts: one chain
        // of lines from the first curve's start to the polyline's end, one vertex at each point they share
        let text = wireframe(
            "#82,#83,#84",
            "#82=B_SPLINE_CURVE_WITH_KNOTS('',2,(#40,#41,#42),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);
#83=B_SPLINE_CURVE_WITH_KNOTS('',2,(#42,#43,#44),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);
#84=POLYLINE('',(#44,#45));
#40=CARTESIAN_POINT('',(0.,0.,0.));
#41=CARTESIAN_POINT('',(5.,10.,0.));
#42=CARTESIAN_POINT('',(10.,0.,0.));
#43=CARTESIAN_POINT('',(15.,-10.,0.));
#44=CARTESIAN_POINT('',(20.,0.,0.));
#45=CARTESIAN_POINT('',(20.,10.,0.));
",
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        for p in [[0.01, 0.0, 0.0], [0.02, 0.0, 0.0]] {
            assert_eq!(m.positions.iter().filter(|q| length(sub(**q, p)) < 1e-12).count(), 1, "{p:?}");
        }
        // every vertex on two lines but the chain's two ends
        let mut ends: HashMap<u32, usize> = HashMap::new();
        for v in m.lines.iter().flatten() {
            *ends.entry(*v).or_default() += 1;
        }
        let mut loose: Vec<V3> = ends.iter().filter(|(_, n)| **n == 1).map(|(v, _)| m.positions[*v as usize]).collect();
        loose.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert!(ends.values().all(|&n| n <= 2), "{ends:?}");
        assert_eq!(loose, vec![[0.0; 3], [0.02, 0.01, 0.0]]);
    }

    #[test]
    fn a_b_spline_s_corners_are_corners_of_its_segments() {
        // loose: an L of degree 1 written as a quasi-uniform curve, and the same L of degree 2 in two straight pieces that
        // meet at a knot written twice: each two lines, turning at the corner itself
        let text = wireframe(
            "#82,#83",
            "#82=QUASI_UNIFORM_CURVE('',1,(#40,#41,#42),.UNSPECIFIED.,.F.,.F.);
#83=B_SPLINE_CURVE_WITH_KNOTS('',2,(#50,#51,#52,#53,#54),.UNSPECIFIED.,.F.,.F.,(3,2,3),(0.,1.,2.),.UNSPECIFIED.);
#40=CARTESIAN_POINT('',(0.,0.,8.));
#41=CARTESIAN_POINT('',(10.,0.,8.));
#42=CARTESIAN_POINT('',(10.,10.,8.));
#50=CARTESIAN_POINT('',(0.,0.,5.));
#51=CARTESIAN_POINT('',(5.,0.,5.));
#52=CARTESIAN_POINT('',(10.,0.,5.));
#53=CARTESIAN_POINT('',(10.,5.,5.));
#54=CARTESIAN_POINT('',(10.,10.,5.));
",
        );
        let r = read(text.as_bytes()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let m = &r.scene.root.mesh;
        assert_eq!(m.lines.len(), 4);
        for z in [0.008, 0.005] {
            let mut corners: Vec<V3> = m.positions.iter().copied().filter(|p| (p[2] - z).abs() < 1e-12).collect();
            corners.sort_by(|a, b| (a[0] + a[1]).total_cmp(&(b[0] + b[1])));
            let want = [[0.0, 0.0, z], [0.01, 0.0, z], [0.01, 0.01, z]];
            assert!(corners.len() == 3 && corners.iter().zip(want).all(|(p, q)| length(sub(*p, q)) < 1e-12), "{corners:?}");
        }
        // an edge: a flat face bounded by that L of degree 2 and a line back from its end, the right triangle of 50 mm2
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12=PLANE('',#110);
#13=EDGE_LOOP('',(#14,#15));
#14=ORIENTED_EDGE('',*,*,#20,.T.);
#15=ORIENTED_EDGE('',*,*,#21,.T.);
#20=EDGE_CURVE('',#30,#31,#40,.T.);
#21=EDGE_CURVE('',#31,#30,#41,.T.);
#30=VERTEX_POINT('',#100);
#31=VERTEX_POINT('',#54);
#40=B_SPLINE_CURVE_WITH_KNOTS('',2,(#100,#51,#52,#53,#54),.UNSPECIFIED.,.F.,.F.,(3,2,3),(0.,1.,2.),.UNSPECIFIED.);
#41=LINE('',#54,#55);
#51=CARTESIAN_POINT('',(5.,0.,0.));
#52=CARTESIAN_POINT('',(10.,0.,0.));
#53=CARTESIAN_POINT('',(10.,5.,0.));
#54=CARTESIAN_POINT('',(10.,10.,0.));
#55=VECTOR('',#56,1.);
#56=DIRECTION('',(-1.,-1.,0.));
"
        );
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!((m.faces.len(), m.faces[0].len()), (1, 3));
        let area = area_normal(&m.positions, &m.faces[0])[2] / 2.0;
        assert!((area - 50e-6).abs() < 50e-6 * 1e-9, "{area}");
    }

    #[test]
    fn a_face_on_a_trimmed_or_curve_bounded_cylinder_opens_on_the_cylinder() {
        // the wall of the cylinder test on the cylinder trimmed to a whole turn and its height, the trim's u run along the
        // cylinder's or against it (which turns its normal, so the face's sense is turned too); and on the cylinder bounded
        // by the wall's own edges
        let boundary = "#47=OUTER_BOUNDARY_CURVE('',(#48,#49,#56,#57),.F.);
#48=COMPOSITE_CURVE_SEGMENT(.CONTINUOUS.,.T.,#58);
#49=COMPOSITE_CURVE_SEGMENT(.CONTINUOUS.,.T.,#59);
#56=COMPOSITE_CURVE_SEGMENT(.CONTINUOUS.,.F.,#65);
#57=COMPOSITE_CURVE_SEGMENT(.CONTINUOUS.,.F.,#59);
#58=SURFACE_CURVE('',#40,(),.CURVE_3D.);
#59=SURFACE_CURVE('',#41,(),.CURVE_3D.);
#65=SURFACE_CURVE('',#42,(),.CURVE_3D.)";
        let cases = [
            ("RECTANGULAR_TRIMMED_SURFACE('',#46,0.,6.283185307179586,0.,10.,.T.,.T.)".to_string(), ".T."),
            ("RECTANGULAR_TRIMMED_SURFACE('',#46,6.283185307179586,0.,0.,10.,.F.,.T.)".to_string(), ".F."),
            (format!("CURVE_BOUNDED_SURFACE('',#46,(#47),.F.);\n{boundary}"), ".T."),
        ];
        for (surface, sense) in cases {
            let text = cylinder(&format!("{surface};\n#46=CYLINDRICAL_SURFACE('',#110,5.)"), sense);
            let r = read(text.as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{surface}: {:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert_eq!(shape(m), (true, 2), "{surface}");
            let want = gon(5.0) * 10.0 * 1e-9;
            assert!((volume(m) - want).abs() < want * 1e-9, "{surface}: {} {want}", volume(m));
        }
    }

    #[test]
    fn a_face_with_no_loops_on_a_trimmed_cylinder_is_the_trim() {
        // a quarter of the cylinder's wall, u from 0 to 90 degrees (in radians, and in degrees in a file whose angle unit
        // is the degree) and v from 0 to 10 mm, written as a face with no loops of its own
        let degrees = "#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#6=(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));
#7=PLANE_ANGLE_MEASURE_WITH_UNIT(PLANE_ANGLE_MEASURE(0.0174532925199433),#6);
#8=DIMENSIONAL_EXPONENTS(0.,0.,0.,0.,0.,0.,0.);
#9=(CONVERSION_BASED_UNIT('DEGREE',#7)NAMED_UNIT(#8)PLANE_ANGLE_UNIT());
#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#9))REPRESENTATION_CONTEXT('',''));";
        let quarter = |u2: &str| {
            let body = format!(
                "{AXES}#10=FACE_SURFACE('',(),#12,.T.);
#12=RECTANGULAR_TRIMMED_SURFACE('',#13,0.,{u2},0.,10.,.T.,.T.);
#13=CYLINDRICAL_SURFACE('',#110,5.);
"
            );
            model("#10", &body)
        };
        let files = [
            quarter("1.5707963267948966"),
            quarter("90.").replace(
                "#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n#2=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#1))REPRESENTATION_CONTEXT('',''));",
                degrees,
            ),
        ];
        for text in files {
            let r = read(text.as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
            let m = &r.scene.root.mesh;
            assert!(m.positions.iter().all(|p| (p[0].hypot(p[1]) - 0.005).abs() < 1e-12), "on the cylinder");
            let (lo, hi) = m.bounds().unwrap();
            assert!(length(lo) < 1e-12 && length(sub(hi, [0.005, 0.005, 0.01])) < 1e-12, "{lo:?} {hi:?}");
            // six columns of the 24-gon prism's wall, each 10 mm by a chord of 15 degrees: 600 sin 7.5 degrees mm2
            let want = 600.0 * 7.5f64.to_radians().sin() * 1e-6;
            assert!((tri_area(m) - want).abs() < want * 1e-9, "{} {want}", tri_area(m));
            // facing out
            assert!(m.faces.iter().all(|f| {
                let c = corners(m, f).iter().fold([0.0; 3], |a, p| plus(a, *p));
                dot(area_normal(&m.positions, f), [c[0], c[1], 0.0]) > 0.0
            }));
        }
        // a whole turn: a tube joined along its seam, the 24-gon prism's wall
        let r = read(quarter("6.283185307179586").as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (false, 0), "one tube");
        let want = 2400.0 * 7.5f64.to_radians().sin() * 1e-6;
        assert!((tri_area(m) - want).abs() < want * 1e-9, "{} {want}", tri_area(m));
        // a sphere's trimmed to the half above its equator: one piece, its pole one corner, its seam joined
        let body = format!(
            "{AXES}#10=FACE_SURFACE('',(),#12,.T.);
#12=RECTANGULAR_TRIMMED_SURFACE('',#13,0.,6.283185307179586,0.,1.5707963267948966,.T.,.T.);
#13=SPHERICAL_SURFACE('',#110,5.);
"
        );
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (false, 1), "one piece with one rim");
        assert_on_sphere(m, 0.005);
        let (lo, hi) = m.bounds().unwrap();
        assert!(length(sub(hi, [0.005; 3])) < 1e-12 && length(sub(lo, [-0.005, -0.005, 0.0])) < 1e-12, "{lo:?} {hi:?}");
    }

    #[test]
    fn a_face_with_no_loops_on_a_trim_not_read_is_refused() {
        // the part of the surface such a face is cannot be told, so it is named, not read as the whole surface: a curve-
        // bounded sphere (its boundaries are not read), a trim of a trimmed cylinder, and a trimmed surface of revolution of
        // a line trimmed against its own way (a parameter of which is not one of the surface's)
        let cases = [
            (
                "#12=CURVE_BOUNDED_SURFACE('',#13,(#14),.F.);
#13=SPHERICAL_SURFACE('',#110,5.);
#14=OUTER_BOUNDARY_CURVE('',(#15),.F.);
#15=COMPOSITE_CURVE_SEGMENT(.CONTINUOUS.,.T.,#16);
#16=SURFACE_CURVE('',#17,(),.CURVE_3D.);
#17=CIRCLE('',#110,5.);",
                "spheres",
                "the boundaries of a CURVE_BOUNDED_SURFACE are not read",
            ),
            (
                "#12=RECTANGULAR_TRIMMED_SURFACE('',#13,0.,1.,0.,5.,.T.,.T.);
#13=RECTANGULAR_TRIMMED_SURFACE('',#14,0.,3.,0.,10.,.T.,.T.);
#14=CYLINDRICAL_SURFACE('',#110,5.);",
                "cylinders",
                "a trim of a trim",
            ),
            (
                "#12=RECTANGULAR_TRIMMED_SURFACE('',#13,0.,1.,0.,5.,.T.,.T.);
#13=SURFACE_OF_REVOLUTION('',#14,#15);
#14=TRIMMED_CURVE('',#16,(PARAMETER_VALUE(0.)),(PARAMETER_VALUE(1.)),.F.,.PARAMETER.);
#15=AXIS1_PLACEMENT('',#100,#102);
#16=LINE('',#50,#51);
#50=CARTESIAN_POINT('',(5.,0.,0.));
#51=VECTOR('',#102,10.);",
                "surfaces of revolution",
                "a trim in parameters not read",
            ),
        ];
        for (surface, name, why) in cases {
            let body = format!("{AXES}#10=FACE_SURFACE('',(),#12,.T.);\n{surface}\n");
            let r = read(model("#10", &body).as_bytes()).unwrap();
            assert!(r.scene.root.mesh.faces.is_empty(), "{why}");
            assert_eq!(r.skipped, vec![format!("1 face on {name} that could not be made (no loops of its own, and {why})")]);
        }
    }

    /// A cubic-by-`dv` B-spline patch (one Bezier piece each way) on `rows` (the ids of its points, row by row along u),
    /// knots implied.
    fn patch(dv: usize, rows: &str) -> String {
        format!("BEZIER_SURFACE('',3,{dv},({rows}),.UNSPECIFIED.,.F.,.F.,.F.)")
    }

    #[test]
    fn a_patch_gathered_to_a_point_on_three_sides_opens_as_the_dome_it_is() {
        // a dome on the origin: its sides u = 0, u = 1 and v = 0 all at the origin, its fourth side (v = 1) a teardrop in
        // the plane z = 0 from the origin round and back, closed by a flat face. Its rows are (O, P1, Q1), (O, P2, Q2) between
        // two of O: S(u, v) = n(v) R(u) + 4 H g(u) v (1 - v) z, with g = 3 u (1 - u), n = v (2 - v) and the teardrop
        // R(u) = (b g (2u - 1), c g) (b = c = H = 10 mm), so the dome stands over the teardrop, the teardrop scaled by n(v)
        // under each height. Its volume, the integral over u of |R x R'| = 2 b c g^2 times 4 H g times the integral over
        // s = n(v) of s v (1 - v) (1/10): 0.8 b c H times the integral of g^3 (27/140), 27 b c H / 175 = 154.286 mm3
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_OUTER_BOUND('',#13,.T.);
#12={};
#13=EDGE_LOOP('',(#14));
#14=ORIENTED_EDGE('',*,*,#20,.F.);
#20=EDGE_CURVE('',#30,#30,#40,.T.);
#30=VERTEX_POINT('',#100);
#40=BEZIER_CURVE('',3,(#100,#52,#54,#100),.UNSPECIFIED.,.T.,.F.);
#51=CARTESIAN_POINT('',(-10.,10.,20.));
#52=CARTESIAN_POINT('',(-10.,10.,0.));
#53=CARTESIAN_POINT('',(10.,10.,20.));
#54=CARTESIAN_POINT('',(10.,10.,0.));
#60=ADVANCED_FACE('',(#61),#62,.T.);
#61=FACE_OUTER_BOUND('',#63,.T.);
#62=PLANE('',#112);
#63=EDGE_LOOP('',(#64));
#64=ORIENTED_EDGE('',*,*,#20,.T.);
",
            patch(2, "(#100,#100,#100),(#100,#51,#52),(#100,#53,#54),(#100,#100,#100)")
        );
        let r = read(model("#10,#60", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        // the triangles inscribed in the dome hold nearly all of it
        let truth = 27.0 * 1000.0 / 175.0 * 1e-9;
        let v = volume(m);
        assert!(v < truth && v > 0.98 * truth, "{v} of {truth}");
        // within the teardrop, widest where 3 u (1 - u) (2u - 1) is, at u = 1/2 + sqrt 3 / 6: b sqrt 3 / 6 = 2.887 mm either
        // side, and c g = 7.5 mm across at u = 1/2; the dome 4 H g v (1 - v) = 7.5 mm high at u = v = 1/2: corners on the
        // dome come near each
        let (lo, hi) = m.bounds().unwrap();
        let reach = [10.0 * 3f64.sqrt() / 6.0 * 1e-3, 0.0075, 0.0075];
        assert!(lo[0] > -reach[0] - 1e-12 && lo[0] < -0.98 * reach[0] && lo[1].abs() < 1e-12 && lo[2].abs() < 1e-12, "{lo:?}");
        assert!((0..3).all(|k| hi[k] < reach[k] + 1e-12 && hi[k] > 0.98 * reach[k]), "{hi:?}");
        // alone, its loop run either way round: on a patch that does not close a face lies inside its loops whichever way
        // they run, so both are the dome (passing the origin along the sides gathered there), facing up as its sense says
        let alone = |edge: &str| {
            let text = model("#10", &body.replace("#14=ORIENTED_EDGE('',*,*,#20,.F.)", &format!("#14=ORIENTED_EDGE('',*,*,#20,{edge})")));
            let r = read(text.as_bytes()).unwrap();
            assert!(r.skipped.is_empty() && r.notes.is_empty(), "{edge}: {:?} {:?}", r.skipped, r.notes);
            let m = r.scene.root.mesh;
            (tri_area(&m), m.faces.iter().map(|f| area_normal(&m.positions, f)[2]).sum::<f64>() / 2.0)
        };
        let (along, against) = (alone(".F."), alone(".T."));
        assert!(along.1 > 0.0 && along.0 > along.1, "{along:?}");
        assert!((along.0 - against.0).abs() < along.0 * 1e-9 && (along.1 - against.1).abs() < along.0 * 1e-9, "{along:?} {against:?}");
    }

    #[test]
    fn a_patch_gathered_to_a_point_on_all_four_sides_opens_closed() {
        // a bag: every side of a bicubic patch at the origin, its four inner points at (+-a, +-a, h) (a = h = 10 mm), so
        // S(u, v) = (a g(u) (2u - 1) g(v), a g(u) g(v) (2v - 1), h g(u) g(v)) with g = 3 t (1 - t). Seen from the origin it is
        // a graph over the square of slopes x / z, y / z within a / h: its volume the integral of z^3 / 3 over them,
        // 4 a^2 h / 3 times the square of the integral of g^3 (27/140), 49.592 mm3. Bounded by a VERTEX_LOOP at the origin.
        let body = format!(
            "{AXES}#10=ADVANCED_FACE('',(#11),#12,.T.);
#11=FACE_BOUND('',#13,.T.);
#12={};
#13=VERTEX_LOOP('',#30);
#30=VERTEX_POINT('',#100);
#51=CARTESIAN_POINT('',(-10.,-10.,10.));
#52=CARTESIAN_POINT('',(-10.,10.,10.));
#53=CARTESIAN_POINT('',(10.,-10.,10.));
#54=CARTESIAN_POINT('',(10.,10.,10.));
",
            patch(3, "(#100,#100,#100,#100),(#100,#51,#52,#100),(#100,#53,#54,#100),(#100,#100,#100,#100)")
        );
        let r = read(model("#10", &body).as_bytes()).unwrap();
        assert!(r.skipped.is_empty() && r.notes.is_empty(), "{:?} {:?}", r.skipped, r.notes);
        let m = &r.scene.root.mesh;
        assert_eq!(shape(m), (true, 2));
        let truth = 4.0 / 3.0 * 1000.0 * (27.0f64 / 140.0).powi(2) * 1e-9;
        let v = volume(m);
        assert!(v < truth && v > 0.98 * truth, "{v} of {truth}");
        // at most a sqrt 3 / 8 = 2.165 mm out each way and 9 h / 16 = 5.625 mm up (at u = v = 1/2): corners on the bag
        // come near each
        let (lo, hi) = m.bounds().unwrap();
        let reach = [10.0 * 3f64.sqrt() / 8.0 * 1e-3, 10.0 * 3f64.sqrt() / 8.0 * 1e-3, 0.005625];
        assert!((0..2).all(|k| lo[k] > -reach[k] - 1e-12 && lo[k] < -0.98 * reach[k]) && lo[2].abs() < 1e-12, "{lo:?}");
        assert!((0..3).all(|k| hi[k] < reach[k] + 1e-12 && hi[k] > 0.98 * reach[k]), "{hi:?}");
    }
}
