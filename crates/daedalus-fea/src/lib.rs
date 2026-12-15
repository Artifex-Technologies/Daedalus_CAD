//! Stress testing (linear static finite elements) for Daedalus.
//!
//! A solid part (a closed triangle mesh, faces numbered) is filled with cubes (`voxel`), each cube an 8-node brick with
//! incompatible modes (`hex8`), and K u = f is solved on the grid without storing K (`solve`). Faces of the part are held
//! (supports: held in place, or sliding, held only across a face square to an axis) or pushed (loads: a total force spread
//! evenly over the faces); the part's own weight can be added, and a temperature (one for the whole part, or a heat study's
//! result, `thermal`) makes it expand against its supports. A study holds one or more load cases (each its own loads, weight
//! and temperature over the same supports and cubes), and a run gives a result for each: the displacement of every grid node,
//! the stress of every cube, the highest von Mises stress and the safety factor against the material's yield strength.
//!
//! What it is: linear (small deflections, the material stays elastic), one material, static loads. What it is not: buckling,
//! fatigue, contact, plasticity, bolts or welds. A voxel model has stair-stepped surfaces, so stresses at sharp inside corners
//! and at the edges of supports read high; finer cubes bring them closer (until the corner's true peak, which a perfectly
//! sharp corner does not have).
//!
//! Checked against textbook answers in the tests: a bar in tension (stress F/A, stretch FL/AE), a cantilever (tip
//! deflection PL³/3EI plus shear, stress Mc/I), and a bar heated evenly, held at both ends (stress -E α ΔT) and free (no
//! stress, growing α ΔT L).
//!
//! `calculix` writes the same cubes, supports, loads and temperatures as a CalculiX input deck, and runs CalculiX on it when it
//! is installed: a second solver for the same cubes (direct by default, where this one may stop before it settles), within the
//! same limits.

pub mod calculix;
pub mod hex8;
pub mod material;
pub mod shell;
pub mod solve;
pub mod thermal;
pub mod voxel;

pub use material::Material;
use std::borrow::Cow;
use thermal::TemperatureField;
use voxel::{Grid, Tri};

/// A part: its surface as triangles (m, outward), each with the number of the model face it belongs to.
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub triangles: Vec<Tri>,
    pub face_of: Vec<usize>,
}

/// A force on faces of the part: `force` (N, in model axes) is the total, spread evenly over the faces' area.
#[derive(Clone, Debug, PartialEq)]
pub struct Load {
    pub faces: Vec<usize>,
    pub force: [f64; 3],
}

/// The part's temperature in a load case, °C. It expands by α (T - T_ref) from the study's reference temperature where its
/// supports let it, and is stressed where they do not.
#[derive(Clone, Debug, PartialEq)]
pub enum Temperature {
    /// The whole part at one temperature.
    Uniform(f64),
    /// Temperatures over the part: a heat study's result (`thermal::Report::field`).
    Field(TemperatureField),
}

/// One way the part is loaded: its own forces, perhaps its own weight and a temperature. The supports are the study's.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadCase {
    pub name: String,
    pub loads: Vec<Load>,
    /// Gravity (m/s², e.g. [0, 0, -9.81]) for the part's own weight, or none.
    pub gravity: Option<[f64; 3]>,
    /// The part's temperature, or none (at the reference temperature, no thermal strain).
    pub temperature: Option<Temperature>,
}

impl LoadCase {
    pub fn new(name: &str) -> LoadCase {
        LoadCase { name: name.to_string(), loads: vec![], gravity: None, temperature: None }
    }
}

#[derive(Clone, Debug)]
pub struct Study {
    pub material: Material,
    /// Faces held in place (all three directions).
    pub fixed: Vec<usize>,
    /// Faces held only across themselves, free to slide in their own plane (a support without friction, or a plane the part
    /// is symmetric about). Each must be flat and square to the x, y or z axis.
    pub sliding: Vec<usize>,
    /// The temperature at which the part is free of stress, °C (for the load cases' temperatures).
    pub reference_temperature: f64,
    /// The load cases, each solved on the same cubes and supports; a run gives one report for each, in this order.
    pub cases: Vec<LoadCase>,
    /// Cubes along the part's longest side (the cube size follows); 0: chosen here (`AUTO`). For a plate made of shell
    /// elements: the elements along its longest side.
    pub divisions: usize,
    /// A flat sheet or thin plate is made of shell elements (`shell`) rather than cubes.
    pub shells: bool,
}

impl Study {
    /// A study with one empty load case, "Case 1".
    pub fn new(material: Material) -> Study {
        Study {
            material,
            fixed: vec![],
            sliding: vec![],
            reference_temperature: 20.0,
            cases: vec![LoadCase::new("Case 1")],
            divisions: 60,
            shells: true,
        }
    }
}

/// One square of the cubes' outer surface (for drawing the result): its corners, their displacements and stresses.
#[derive(Clone, Debug)]
pub struct SurfaceQuad {
    pub corners: [[f64; 3]; 4],
    pub displacement: [[f64; 3]; 4],
    /// Von Mises stress at each corner, Pa (averaged over the cubes that share the corner).
    pub stress: [f64; 4],
    /// The model face it was matched to (supports and loads are given by these).
    pub face: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Report {
    /// The load case this is the result of.
    pub case: String,
    /// The part's number of cubes, or of shell elements when it was worked out as a plate (`shells`).
    pub cubes: usize,
    /// Cubes along the longest side (as given, or as chosen).
    pub divisions: usize,
    /// Cube side, m.
    pub cube_size: f64,
    /// Worked out as a plate of shell elements, not cubes.
    pub shells: bool,
    /// Highest von Mises stress, Pa, and the grid point where it is.
    pub max_stress: f64,
    pub max_stress_at: [f64; 3],
    /// Largest displacement, m, and where.
    pub max_displacement: f64,
    pub max_displacement_at: [f64; 3],
    /// Yield strength / highest stress.
    pub safety_factor: f64,
    /// Mass of the cubes, kg.
    pub mass: f64,
    /// (cubes' volume - part's volume) / part's volume.
    pub volume_error: f64,
    pub iterations: usize,
    pub converged: bool,
    /// Sum of all forces on the part at the supports (should balance the loads): N. A temperature adds nothing to it (it
    /// pushes the part no way as a whole), however hard the supports hold the part against it.
    pub reaction: [f64; 3],
    pub surface: Vec<SurfaceQuad>,
    /// Things to know about this result (thin walls, a mesh not closed, ...).
    pub notes: Vec<String>,
}

/// The cube counts along the longest side tried when the study leaves it to `run` (divisions 0), coarsest first, and the most
/// cubes a chosen grid may have (a finer one would take minutes).
pub const AUTO: [usize; 11] = [40, 60, 80, 100, 120, 150, 180, 220, 260, 320, 400];
pub const AUTO_MAX_CUBES: usize = 300_000;

/// Outward normals and the cube corners (hex8 order) on each side: -x, +x, -y, +y, -z, +z.
const SIDES: [([i8; 3], [usize; 4]); 6] = [
    ([-1, 0, 0], [0, 4, 7, 3]),
    ([1, 0, 0], [1, 2, 6, 5]),
    ([0, -1, 0], [0, 1, 5, 4]),
    ([0, 1, 0], [3, 7, 6, 2]),
    ([0, 0, -1], [0, 3, 2, 1]),
    ([0, 0, 1], [4, 5, 6, 7]),
];

struct Quad {
    /// Which side of its cube it is (`SIDES`).
    side: usize,
    nodes: [usize; 4],
    face: Option<usize>,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

/// Distance from p to the triangle (closest point by regions, as in Ericson's Real-Time Collision Detection 5.1.5).
fn distance_to_triangle(p: [f64; 3], t: &Tri) -> f64 {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot3(ab, ap), dot3(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return len(ap);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot3(ab, bp), dot3(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return len(bp);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return len(sub(p, [a[0] + v * ab[0], a[1] + v * ab[1], a[2] + v * ab[2]]));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot3(ab, cp), dot3(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return len(cp);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return len(sub(p, [a[0] + w * ac[0], a[1] + w * ac[1], a[2] + w * ac[2]]));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        let bc = sub(c, b);
        return len(sub(p, [b[0] + w * bc[0], b[1] + w * bc[1], b[2] + w * bc[2]]));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    let q = [a[0] + ab[0] * v + ac[0] * w, a[1] + ab[1] * v + ac[1] * w, a[2] + ab[2] * v + ac[2] * w];
    len(sub(p, q))
}

/// The cubes' outer squares, each matched to the model face nearest to it that faces the same way.
fn surface(grid: &Grid, part: &Part) -> Vec<Quad> {
    let mut quads = Vec::new();
    for c in 0..grid.solid.len() {
        if !grid.solid[c] {
            continue;
        }
        let [i, j, k] = grid.cube_ijk(c);
        let nodes = grid.cube_nodes(c);
        for (side, (n, corners)) in SIDES.iter().enumerate() {
            if !grid.solid_at(i as isize + n[0] as isize, j as isize + n[1] as isize, k as isize + n[2] as isize) {
                quads.push(Quad { side, nodes: corners.map(|l| nodes[l]), face: None });
            }
        }
    }
    // triangle normals and bounds, once
    let info: Vec<([f64; 3], [f64; 3], [f64; 3])> = part
        .triangles
        .iter()
        .map(|t| {
            let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
            let l = len(n).max(1e-300);
            let (lo, hi) = voxel::bounds(std::slice::from_ref(t));
            ([n[0] / l, n[1] / l, n[2] / l], lo, hi)
        })
        .collect();
    let reach = grid.h;
    let per = quads.len().div_ceil(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)).max(64);
    std::thread::scope(|s| {
        for chunk in quads.chunks_mut(per) {
            let info = &info;
            s.spawn(move || {
                for q in chunk {
                    let side = SIDES[q.side].0;
                    let normal = [side[0] as f64, side[1] as f64, side[2] as f64];
                    let ps: Vec<[f64; 3]> = q.nodes.iter().map(|n| grid.node_position(*n)).collect();
                    let centre = [0, 1, 2].map(|a| ps.iter().map(|p| p[a]).sum::<f64>() / 4.0);
                    let mut best: Option<(f64, usize)> = None;
                    for (t, (tn, lo, hi)) in info.iter().enumerate() {
                        if (0..3).any(|a| centre[a] < lo[a] - reach || centre[a] > hi[a] + reach) || dot3(*tn, normal) < 0.1 {
                            continue;
                        }
                        let d = distance_to_triangle(centre, &part.triangles[t]);
                        if d <= reach && best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, t));
                        }
                    }
                    q.face = best.map(|(_, t)| part.face_of[t]);
                }
            });
        }
    });
    quads
}

/// The face of the part nearest to a point (a click on it), if the part has any.
pub fn nearest_face(part: &Part, p: [f64; 3]) -> Option<usize> {
    part.triangles
        .iter()
        .zip(&part.face_of)
        .map(|(t, f)| (distance_to_triangle(p, t), *f))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, f)| f)
}

/// The part with its triangles facing outward (supports and loads are matched by which way faces look): a part wound inward
/// is turned round.
fn outward(part: &Part) -> Cow<'_, Part> {
    if voxel::mesh_volume(&part.triangles) < 0.0 {
        Cow::Owned(Part { triangles: part.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect(), face_of: part.face_of.clone() })
    } else {
        Cow::Borrowed(part)
    }
}

/// The area of each model face, m² (indexed by face number).
fn face_areas(part: &Part) -> Vec<f64> {
    let mut area = vec![0.0; part.face_of.iter().max().map_or(0, |f| f + 1)];
    for (t, f) in part.triangles.iter().zip(&part.face_of) {
        area[*f] += len(cross(sub(t[1], t[0]), sub(t[2], t[0]))) / 2.0;
    }
    area
}

/// The axis a model face is square to, if it is flat and square to one.
fn face_axis(part: &Part, face: usize) -> Option<usize> {
    let mut axis = None;
    for (t, _) in part.triangles.iter().zip(&part.face_of).filter(|(_, f)| **f == face) {
        let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
        let l = len(n);
        if l == 0.0 {
            continue;
        }
        let a = (0..3).find(|&a| n[a].abs() > l * (1.0 - 1e-9))?;
        if axis.is_some_and(|b| b != a) {
            return None;
        }
        axis = Some(a);
    }
    axis
}

/// The checks every run makes before any work, our own and CalculiX's: the study's numbers, the part's surface and that
/// something holds it. Returns the part wound outward (`outward`).
fn checked<'a>(part: &'a Part, study: &Study) -> Result<Cow<'a, Part>, String> {
    study.material.check()?;
    if study.cases.is_empty() {
        return Err("the study has no load case".into());
    }
    for case in &study.cases {
        if case.loads.is_empty() && case.gravity.is_none() && case.temperature.is_none() {
            return Err(format!("{}: nothing pushes the part: add a load, the part's own weight or a temperature", case.name));
        }
        if case.loads.iter().flat_map(|l| l.force).chain(case.gravity.into_iter().flatten()).any(|v| !v.is_finite()) {
            return Err(format!("{}: every force and the gravity must be numbers", case.name));
        }
        match &case.temperature {
            Some(Temperature::Uniform(v)) if !v.is_finite() => {
                return Err(format!("{}: the temperature must be a number", case.name));
            }
            Some(Temperature::Field(field)) => field.check().map_err(|e| format!("{}: {e}", case.name))?,
            _ => {}
        }
    }
    if study.cases.iter().any(|c| c.temperature.is_some()) {
        let m = &study.material;
        if !(m.expansion > 0.0 && m.expansion.is_finite()) {
            return Err("a temperature needs the material's thermal expansion above zero".into());
        }
        if !study.reference_temperature.is_finite() {
            return Err("the reference temperature must be a number".into());
        }
    }
    if part.triangles.is_empty() || part.triangles.len() != part.face_of.len() {
        return Err("the part has no surface".into());
    }
    let part = outward(part);
    if study.fixed.is_empty() && study.sliding.is_empty() {
        return Err("nothing holds the part: choose at least one face as a support".into());
    }
    Ok(part)
}

/// A part filled with cubes, their outer squares matched to its faces: what our own stress and heat runs solve and a CalculiX
/// deck holds.
struct Filled {
    grid: Grid,
    /// Cubes along the longest side (as given, or as chosen).
    divisions: usize,
    quads: Vec<Quad>,
    /// (cubes' volume - part's volume) / part's volume.
    volume_error: f64,
    /// Notes on the cubes, for every case's report.
    notes: Vec<String>,
}

/// What a solver found at the nodes for one load case.
struct Solution {
    /// Per node of the grid's `System::nodes`: its displacement, m, and its von Mises stress, Pa.
    displacement: Vec<[f64; 3]>,
    stress: Vec<f64>,
    iterations: usize,
    converged: bool,
    reaction: [f64; 3],
    /// Notes on this result, after the cubes' own.
    notes: Vec<String>,
}

/// What a stress run, our own or CalculiX's, says it is doing while its cubes' outer squares are matched to the faces.
const FINDING_SUPPORTS: &str = "finding the supports and loads";

/// Fills the part (facing outward) with cubes, `divisions` along its longest side or for 0 the coarsest of `AUTO` that keeps
/// its volume, and matches their outer squares to its faces. `progress` gets a fraction (0..1) and what is being done, the
/// matching said as `finding`.
fn fill(part: &Part, divisions: usize, finding: &str, progress: &mut dyn FnMut(f32, &str)) -> Result<Filled, String> {
    let (lo, hi) = voxel::bounds(&part.triangles);
    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
    if longest.is_nan() || longest <= 0.0 {
        return Err("the part has no size".into());
    }
    let true_volume = voxel::mesh_volume(&part.triangles).abs();
    let error_of = |g: &Grid| if true_volume > 0.0 { (g.volume() - true_volume) / true_volume } else { 0.0 };
    progress(0.02, "filling the part with cubes");
    let (grid, divisions) = if divisions == 0 {
        // the coarsest grid that fills the part to within 3% of its volume (so thin walls get their thickness), as long as it
        // stays under the cube limit
        let mut chosen = None;
        for div in AUTO {
            let g = voxel::voxelize(&part.triangles, longest / div as f64);
            if chosen.is_some() && g.solid_count() > AUTO_MAX_CUBES {
                break;
            }
            let good = error_of(&g).abs() < 0.03;
            chosen = Some((g, div));
            if good {
                break;
            }
        }
        chosen.expect("AUTO is not empty")
    } else {
        let d = divisions.clamp(4, 400);
        (voxel::voxelize(&part.triangles, longest / d as f64), d)
    };
    let cubes = grid.solid_count();
    if cubes == 0 {
        return Err("the part is too thin for this many cubes: raise the number of cubes".into());
    }
    if cubes > 3_000_000 {
        return Err(format!("{cubes} cubes is too many: lower the number of cubes"));
    }
    let mut notes = Vec::new();
    if grid.odd_rows > 0 {
        notes.push(format!(
            "the part's surface is not closed everywhere ({} rows of cubes crossed it an odd number of times)",
            grid.odd_rows
        ));
    }
    let volume_error = error_of(&grid);
    if volume_error.abs() > 0.05 {
        notes.push(format!(
            "the cubes' volume differs from the part's by {:.0}%: walls are thin for this cube size; more cubes give a truer result",
            volume_error * 100.0
        ));
    }
    progress(0.05, finding);
    let quads = surface(&grid, part);
    Ok(Filled { grid, divisions, quads, volume_error, notes })
}

impl Filled {
    /// The grid's equations with the nodes of the support faces held: all three directions on a held face, only the one across
    /// it on a sliding face. Every piece of the part must be held in all three directions.
    fn system(&self, part: &Part, study: &Study) -> Result<solve::System<'_>, String> {
        let mut sys = solve::System::new(&self.grid, study.material.youngs_modulus, study.material.poissons_ratio);
        let mut held = 0;
        for q in self.quads.iter().filter(|q| q.face.is_some_and(|f| study.fixed.contains(&f))) {
            held += 1;
            for n in q.nodes {
                let at = sys.index[n] as usize * 3;
                for d in 0..3 {
                    sys.fixed[at + d] = true;
                }
            }
        }
        for &f in &study.sliding {
            if !part.face_of.contains(&f) {
                return Err(format!("a sliding support is on face {f}, which the part does not have"));
            }
            let Some(axis) = face_axis(part, f) else {
                return Err("a sliding support must be on a flat face square to the x, y or z axis".into());
            };
            for q in self.quads.iter().filter(|q| q.face == Some(f)) {
                held += 1;
                for n in q.nodes {
                    sys.fixed[sys.index[n] as usize * 3 + axis] = true;
                }
            }
        }
        if held == 0 {
            return Err("the faces chosen as supports are too small for this cube size: raise the number of cubes".into());
        }
        held_everywhere(&self.grid, &sys)?;
        Ok(sys)
    }

    /// The mass of one cube, kg.
    fn cube_mass(&self, study: &Study) -> f64 {
        study.material.density * self.grid.h.powi(3)
    }

    /// A case's loads as forces at the nodes (three numbers per node of `sys`): each load's total shared evenly by the corners
    /// of the squares on its faces. The part's own weight is not in them.
    fn load_forces(&self, sys: &solve::System, case: &LoadCase) -> Result<Vec<f64>, String> {
        let mut f = vec![0.0; sys.unknowns()];
        for (li, load) in case.loads.iter().enumerate() {
            let on: Vec<&Quad> = self.quads.iter().filter(|q| q.face.is_some_and(|fc| load.faces.contains(&fc))).collect();
            if on.is_empty() {
                return Err(format!(
                    "the faces of load {} of {} are too small for this cube size: raise the number of cubes",
                    li + 1,
                    case.name
                ));
            }
            let each = 1.0 / (on.len() as f64 * 4.0);
            for q in on {
                for n in q.nodes {
                    let at = sys.index[n] as usize * 3;
                    for d in 0..3 {
                        f[at + d] += load.force[d] * each;
                    }
                }
            }
        }
        Ok(f)
    }

    /// A case's temperature at each node of `sys`, °C, or none when it has none.
    fn temperatures(&self, sys: &solve::System, case: &LoadCase) -> Result<Option<Vec<f64>>, String> {
        let grid = &self.grid;
        match &case.temperature {
            None => Ok(None),
            Some(Temperature::Uniform(v)) => Ok(Some(vec![*v; sys.nodes.len()])),
            // a node of these cubes stands up to most of a cube out of the part, and a heat study's outer points up to most of
            // one of its cubes inside it: a field further off belongs to another shape
            Some(Temperature::Field(field)) => sys
                .nodes
                .iter()
                .map(|&n| {
                    field.at(grid.node_position(n), 2.0 * (grid.h + field.h)).ok_or_else(|| {
                        format!("{}: the temperatures do not cover the part (they were worked out for another shape)", case.name)
                    })
                })
                .collect::<Result<Vec<f64>, String>>()
                .map(Some),
        }
    }

    /// A case's report from what a solver found at the nodes: the highest stress and displacement, and the coloured surface.
    fn report(&self, sys: &solve::System, study: &Study, case: &str, s: Solution) -> Report {
        let grid = &self.grid;
        let (mut max_stress, mut max_stress_at) = (0.0f64, [0.0; 3]);
        for (i, vm) in s.stress.iter().enumerate() {
            if *vm > max_stress {
                max_stress = *vm;
                max_stress_at = grid.node_position(sys.nodes[i]);
            }
        }
        let (mut max_displacement, mut max_displacement_at) = (0.0f64, [0.0; 3]);
        for (i, v) in s.displacement.iter().enumerate() {
            let l = len(*v);
            if l > max_displacement {
                max_displacement = l;
                max_displacement_at = grid.node_position(sys.nodes[i]);
            }
        }
        let surface = self
            .quads
            .iter()
            .map(|q| SurfaceQuad {
                corners: q.nodes.map(|n| grid.node_position(n)),
                displacement: q.nodes.map(|n| s.displacement[sys.index[n] as usize]),
                stress: q.nodes.map(|n| s.stress[sys.index[n] as usize]),
                face: q.face,
            })
            .collect();
        let cubes = grid.solid_count();
        Report {
            case: case.to_string(),
            cubes,
            divisions: self.divisions,
            cube_size: grid.h,
            shells: false,
            max_stress,
            max_stress_at,
            max_displacement,
            max_displacement_at,
            safety_factor: if max_stress > 0.0 { study.material.yield_strength / max_stress } else { f64::INFINITY },
            mass: self.cube_mass(study) * cubes as f64,
            volume_error: self.volume_error,
            iterations: s.iterations,
            converged: s.converged,
            reaction: s.reaction,
            surface,
            notes: self.notes.iter().cloned().chain(s.notes).collect(),
        }
    }
}

/// Runs the study: the part is filled with cubes once, and each load case is solved on them. A report for each case, in the
/// study's order. `progress` gets a fraction (0..1) and what is being done.
pub fn run(part: &Part, study: &Study, progress: &mut dyn FnMut(f32, &str)) -> Result<Vec<Report>, String> {
    let part = checked(part, study)?;
    let mut plate_notes = Vec::new();
    if study.shells {
        if let Some(plate) = shell::plate(&part) {
            if study.sliding.is_empty() && study.cases.iter().all(|c| c.temperature.is_none()) {
                return shell::run(&plate, &part, study, progress);
            }
            plate_notes.push("shell elements take neither sliding supports nor temperatures, so this plate is made of cubes".to_string());
        }
    }
    let mut filled = fill(&part, study.divisions, FINDING_SUPPORTS, progress)?;
    filled.notes.extend(plate_notes);
    let sys = filled.system(&part, study)?;
    let grid = &filled.grid;
    let h = grid.h;
    let cube_mass = filled.cube_mass(study);
    let unknowns = sys.unknowns();
    let d = study.material.elasticity();
    let element = hex8::Element::new(study.material.poissons_ratio);
    let many = study.cases.len();
    let mut reports = Vec::with_capacity(many);
    for (ci, case) in study.cases.iter().enumerate() {
        // this case's share of the progress bar: the setup took the first 8%
        let share = 0.92 / many as f32;
        let start = 0.08 + share * ci as f32;
        let label = |what: &str| if many > 1 { format!("{}: {what}", case.name) } else { what.to_string() };
        let mut f = filled.load_forces(&sys, case)?;
        if let Some(g) = case.gravity {
            for c in 0..grid.solid.len() {
                if grid.solid[c] {
                    for n in grid.cube_nodes(c) {
                        let at = sys.index[n] as usize * 3;
                        for d in 0..3 {
                            f[at + d] += cube_mass * g[d] / 8.0;
                        }
                    }
                }
            }
        }
        // each node's thermal strain α (T - T_ref), and the forces of the cubes' expanding
        let thermal = match filled.temperatures(&sys, case)? {
            None => vec![0.0; sys.nodes.len()],
            Some(temperatures) => {
                let (alpha, reference) = (study.material.expansion, study.reference_temperature);
                let strain: Vec<f64> = temperatures.iter().map(|v| alpha * (v - reference)).collect();
                let s = study.material.youngs_modulus * h * h;
                for c in 0..grid.solid.len() {
                    if !grid.solid[c] {
                        continue;
                    }
                    let corners = grid.cube_nodes(c);
                    let e = corners.map(|n| strain[sys.index[n] as usize]);
                    for (i, row) in element.thermal_forces.iter().enumerate() {
                        let at = sys.index[corners[i / 3]] as usize * 3 + i % 3;
                        f[at] += s * row.iter().zip(&e).map(|(g, e)| g * e).sum::<f64>();
                    }
                }
                strain
            }
        };
        progress(start, &label(&format!("solving {unknowns} unknowns")));
        let max_iter = (unknowns / 2).clamp(2000, 40_000);
        let solved = sys.solve(&f, 1e-8, max_iter, &mut |it, r| {
            // the residual falls roughly evenly on a log scale: from 1 to 1e-8
            let done = (-r.max(1e-12).log10() / 8.0).clamp(0.0, 1.0) as f32;
            progress(start + share * 0.95 * done, &label(&format!("solving: step {it}")));
        });
        let u = &solved.displacement;
        // stresses: each cube's at its corners (bubbles included, so a bent cube shows its outer-fibre stress; its thermal
        // strain taken off), averaged at each node over the cubes that share it
        let mut sum = vec![[0.0f64; 6]; sys.nodes.len()];
        let mut count = vec![0u8; sys.nodes.len()];
        for c in 0..grid.solid.len() {
            if !grid.solid[c] {
                continue;
            }
            let corners = grid.cube_nodes(c);
            let strains = element.corner_strains(&sys.cube_displacements(c, u), &corners.map(|n| thermal[sys.index[n] as usize]), h);
            for (corner, n) in corners.iter().enumerate() {
                let at = sys.index[*n] as usize;
                for r in 0..6 {
                    for k in 0..6 {
                        sum[at][r] += d[r][k] * strains[corner][k];
                    }
                }
                count[at] += 1;
            }
        }
        let node_stress: Vec<f64> = sum.iter().zip(&count).map(|(s, c)| hex8::von_mises(&s.map(|v| v / (*c).max(1) as f64))).collect();
        // reactions: K u at the supports
        let mut ku = vec![0.0; unknowns];
        let flat: Vec<f64> = u.iter().flatten().copied().collect();
        sys.apply(&flat, &mut ku);
        let mut reaction = [0.0; 3];
        for i in 0..unknowns {
            if sys.fixed[i] {
                reaction[i % 3] += ku[i] - f[i];
            }
        }
        let notes = if solved.converged {
            vec![]
        } else {
            vec![format!("the solver stopped before it settled (after {} steps); the numbers are rough", solved.iterations)]
        };
        reports.push(filled.report(
            &sys,
            study,
            &case.name,
            Solution {
                displacement: solved.displacement,
                stress: node_stress,
                iterations: solved.iterations,
                converged: solved.converged,
                reaction,
                notes,
            },
        ));
    }
    progress(1.0, "done");
    Ok(reports)
}

/// Every piece of the part (cubes joined face to face) must be held in all three directions by its supports, or it could
/// move freely.
fn held_everywhere(grid: &Grid, sys: &solve::System) -> Result<(), String> {
    let (piece, count) = grid.pieces();
    // per piece: the directions some node of it is held in
    let mut held = vec![[false; 3]; count];
    for c in 0..grid.solid.len() {
        if grid.solid[c] {
            let p = &mut held[piece[c] as usize];
            for n in grid.cube_nodes(c) {
                for (d, h) in p.iter_mut().enumerate() {
                    *h |= sys.fixed[sys.index[n] as usize * 3 + d];
                }
            }
        }
    }
    if held.iter().any(|p| !p.iter().any(|h| *h)) {
        return Err("a piece of the part is not held by any support (it would move freely): add a support on it".into());
    }
    if held.iter().any(|p| !p.iter().all(|h| *h)) {
        return Err("a piece of the part is held in only some directions (it would slide freely): add a support across them".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use voxel::tests::boxed;

    fn steel() -> Material {
        Material::new("steel", 200.0, 0.3, 250.0, 7850.0)
    }

    /// The one report of a study with one load case.
    fn one(part: &Part, study: &Study) -> Report {
        let mut r = run(part, study, &mut |_, _| {}).unwrap();
        assert_eq!(r.len(), study.cases.len());
        r.remove(0)
    }

    fn bar(divisions: usize, load: [f64; 3]) -> (Part, Study) {
        // 100 mm long along x, 10 x 10 mm; held at x = 0 (face 0), pushed at x = 100 mm (face 1)
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.01, 0.01]);
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![Load { faces: vec![1], force: load }];
        s.divisions = divisions;
        (Part { triangles, face_of }, s)
    }

    #[test]
    fn a_bar_in_tension_has_stress_f_over_a_and_stretches_fl_over_ae() {
        let (part, study) = bar(40, [1000.0, 0.0, 0.0]);
        let r = one(&part, &study);
        assert_eq!(r.cubes, 40 * 4 * 4);
        assert!(r.converged);
        // F/A = 1000 / 1e-4 = 10 MPa away from the ends; the held end adds a little (Poisson's contraction is stopped there)
        let sigma = 1000.0 / 1e-4;
        let mid: Vec<f64> = r
            .surface
            .iter()
            .flat_map(|q| q.corners.iter().zip(q.stress).filter(|(p, _)| (p[0] - 0.05).abs() < 1e-9).map(|(_, s)| s).collect::<Vec<_>>())
            .collect();
        assert!(!mid.is_empty());
        for s in mid {
            assert!((s - sigma).abs() / sigma < 0.01, "stress in the middle {s}");
        }
        // stretch FL/AE = 1000 * 0.1 / (1e-4 * 200e9) = 5 µm
        let stretch = 1000.0 * 0.1 / (1e-4 * 200e9);
        assert!((r.max_displacement - stretch).abs() / stretch < 0.03, "stretch {} vs {}", r.max_displacement, stretch);
        // the support takes the load
        assert!((r.reaction[0] + 1000.0).abs() < 1.0 && r.reaction[1].abs() < 1.0, "reaction {:?}", r.reaction);
        assert!(r.volume_error.abs() < 1e-9);
        assert!((r.safety_factor - 250e6 / r.max_stress).abs() < 1e-9);
    }

    #[test]
    fn a_cantilever_bends_as_the_beam_formula_says() {
        // P = 100 N down at the free end: δ = PL³/3EI (+ shear PL/kGA), σ = M c / I at the held end
        let (part, study) = bar(40, [0.0, 0.0, -100.0]);
        let r = one(&part, &study);
        let (p, l, e, b) = (100.0, 0.1, 200e9, 0.01);
        let i = b * b * b * b / 12.0;
        let g = e / (2.0 * 1.3);
        let bending = p * l * l * l / (3.0 * e * i);
        let shear = p * l / (5.0 / 6.0 * g * b * b);
        let expected = bending + shear;
        assert!(r.converged, "{} steps", r.iterations);
        assert!((r.max_displacement - expected).abs() / expected < 0.05, "tip {} mm vs {} mm", r.max_displacement * 1e3, expected * 1e3);
        // the bending stress halfway along, on the top surface: M c / I with M = P L/2, c = 5 mm
        let at_mid = p * l / 2.0 * 0.005 / i;
        let top: Vec<f64> = r
            .surface
            .iter()
            .filter(|q| q.face == Some(5))
            .flat_map(|q| q.corners.iter().zip(q.stress).filter(|(c, _)| (c[0] - 0.05).abs() < 1e-9).map(|(_, s)| s).collect::<Vec<_>>())
            .collect();
        assert!(!top.is_empty());
        for s in top {
            assert!((s - at_mid).abs() / at_mid < 0.05, "stress halfway {} MPa vs {} MPa", s / 1e6, at_mid / 1e6);
        }
        // the highest stress is at the held end's top and bottom edge: M c / I = 60 MPa, a little more where the support also
        // stops the sideways (Poisson) shrinking
        let root = p * l * 0.005 / i;
        assert!(r.max_stress > 0.95 * root && r.max_stress < 1.4 * root, "peak {} MPa vs {} MPa", r.max_stress / 1e6, root / 1e6);
        assert!(r.max_stress_at[0] < 2.0 * r.cube_size, "at the held end: {:?}", r.max_stress_at);
        assert!((r.reaction[2] - 100.0).abs() < 0.5, "the support holds it up: {:?}", r.reaction);
    }

    #[test]
    fn a_part_wound_inward_and_a_click_on_a_face() {
        let (part, study) = bar(20, [1000.0, 0.0, 0.0]);
        assert_eq!(nearest_face(&part, [0.1, 0.005, 0.004]), Some(1), "a point on the end at x = 100 mm");
        assert_eq!(nearest_face(&part, [0.05, 0.005, 0.0101]), Some(5), "just above the top");
        let inward = Part { triangles: part.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect(), face_of: part.face_of.clone() };
        let (a, b) = (one(&part, &study), one(&inward, &study));
        assert!((a.max_displacement - b.max_displacement).abs() < 1e-15);
    }

    #[test]
    fn the_cube_size_chosen_fills_a_thin_wall() {
        // a 100 x 60 mm plate, 2 mm thick, held at one end
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.06, 0.002]);
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![Load { faces: vec![5], force: [0.0, 0.0, -10.0] }];
        s.divisions = 0;
        s.shells = false;
        let r = one(&Part { triangles, face_of }, &s);
        assert!(r.volume_error.abs() < 0.03, "{}", r.volume_error);
        assert!(r.divisions >= 100, "at least two cubes across 2 mm: {} along 100 mm", r.divisions);
    }

    #[test]
    fn finer_cubes_agree() {
        let coarse = one(&bar(20, [0.0, 0.0, -100.0]).0, &bar(20, [0.0, 0.0, -100.0]).1);
        let fine = one(&bar(40, [0.0, 0.0, -100.0]).0, &bar(40, [0.0, 0.0, -100.0]).1);
        assert!((coarse.max_displacement - fine.max_displacement).abs() / fine.max_displacement < 0.05);
    }

    #[test]
    fn own_weight_and_what_cannot_be_solved() {
        let (part, mut study) = bar(20, [0.0, 0.0, 0.0]);
        study.cases[0].loads.clear();
        study.cases[0].gravity = Some([0.0, 0.0, -9.81]);
        let r = one(&part, &study);
        let weight = 7850.0 * 1e-5 * 9.81;
        assert!((r.mass - 7850.0 * 1e-5).abs() < 1e-9);
        assert!((r.reaction[2] - weight).abs() / weight < 0.01, "{:?} vs {weight}", r.reaction);
        study.fixed.clear();
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("nothing holds"));
        // a second box, apart from the first: not held
        let (mut tris, mut faces) = boxed([0.0, 0.0, 0.0], [0.1, 0.01, 0.01]);
        let (t2, f2) = boxed([0.0, 0.03, 0.0], [0.1, 0.04, 0.01]);
        tris.extend(t2);
        faces.extend(f2.iter().map(|f| f + 6));
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].gravity = Some([0.0, 0.0, -9.81]);
        assert!(run(&Part { triangles: tris, face_of: faces }, &s, &mut |_, _| {}).unwrap_err().contains("not held"));
    }

    #[test]
    fn each_load_case_has_its_own_result_on_the_same_cubes() {
        // three cases over one bar held at x = 0: 100 N down, 200 N down, 1000 N pulling along it, and its own weight
        let (part, mut study) = bar(40, [0.0, 0.0, -100.0]);
        study.cases[0].name = "light".into();
        study.cases.push(LoadCase {
            name: "heavy".into(),
            loads: vec![Load { faces: vec![1], force: [0.0, 0.0, -200.0] }],
            gravity: None,
            temperature: None,
        });
        study.cases.push(LoadCase {
            name: "pull".into(),
            loads: vec![Load { faces: vec![1], force: [1000.0, 0.0, 0.0] }],
            gravity: None,
            temperature: None,
        });
        study.cases.push(LoadCase { name: "weight".into(), loads: vec![], gravity: Some([0.0, 0.0, -9.81]), temperature: None });
        let mut seen = Vec::new();
        let reports = run(&part, &study, &mut |f, what| seen.push((f, what.to_string()))).unwrap();
        assert_eq!(reports.iter().map(|r| r.case.as_str()).collect::<Vec<_>>(), ["light", "heavy", "pull", "weight"]);
        // the same cubes for all
        assert!(reports.iter().all(|r| r.cubes == reports[0].cubes && r.cube_size == reports[0].cube_size));
        // linear: twice the force, twice the deflection and stress; reactions balance each case's own loads
        let (a, b) = (&reports[0], &reports[1]);
        assert!((b.max_displacement / a.max_displacement - 2.0).abs() < 1e-6, "{} {}", a.max_displacement, b.max_displacement);
        assert!((b.max_stress / a.max_stress - 2.0).abs() < 1e-6);
        assert!((a.reaction[2] - 100.0).abs() < 0.5 && (b.reaction[2] - 200.0).abs() < 1.0, "{:?} {:?}", a.reaction, b.reaction);
        // the pull stretches it FL/AE = 5 um and holds the support's x reaction, nothing bends it
        let pull = &reports[2];
        assert!((pull.max_displacement - 5e-6).abs() / 5e-6 < 0.03, "{}", pull.max_displacement);
        assert!((pull.reaction[0] + 1000.0).abs() < 1.0 && pull.reaction[2].abs() < 0.5, "{:?}", pull.reaction);
        // its own weight: the support holds it up, nothing else in the case
        let weight = 7850.0 * 1e-5 * 9.81;
        assert!((reports[3].reaction[2] - weight).abs() / weight < 0.01, "{:?}", reports[3].reaction);
        // the progress runs from 0 to 1 over all the cases and names the case being solved
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0 + 1e-6), "progress never goes back");
        assert!(seen.iter().any(|(_, w)| w.starts_with("heavy: solving")) && seen.last().unwrap().0 == 1.0);
    }

    #[test]
    fn a_case_with_nothing_pushing_is_named() {
        let (part, mut study) = bar(20, [0.0, 0.0, -100.0]);
        study.cases.push(LoadCase::new("empty"));
        let e = run(&part, &study, &mut |_, _| {}).unwrap_err();
        assert!(e.starts_with("empty:") && e.contains("nothing pushes"), "{e}");
        study.cases.clear();
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("no load case"));
    }

    #[test]
    fn a_sheet_two_cubes_across_still_bends_right_without_shells() {
        // the cantilever sheet of the shell tests (100 x 20 x 2 mm, 1 N down on the free end) made of 1 mm cubes, two across
        // its thickness: the cubes' own incompatible modes carry the bending
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.002]);
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![Load { faces: vec![1], force: [0.0, 0.0, -1.0] }];
        s.divisions = 100;
        s.shells = false;
        let r = one(&Part { triangles, face_of }, &s);
        assert!(!r.shells && r.cubes == 100 * 20 * 2, "{} cubes", r.cubes);
        let (p, l, e, b, t) = (1.0, 0.1, 200e9, 0.02, 0.002);
        let i = b * t * t * t / 12.0;
        let g = e / (2.0 * 1.3);
        let beam = p * l * l * l / (3.0 * e * i) + p * l / (5.0 / 6.0 * g * b * t);
        assert!((r.max_displacement - beam).abs() / beam < 0.07, "tip {} mm vs {} mm", r.max_displacement * 1e3, beam * 1e3);
    }

    #[test]
    fn a_thin_part_is_made_of_shell_elements_and_a_block_of_cubes() {
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.002]);
        let part = Part { triangles, face_of };
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![Load { faces: vec![1], force: [0.0, 0.0, -1.0] }];
        let plate = one(&part, &s);
        assert!(plate.shells && plate.notes[0].contains("thin plate"), "{:?}", plate.notes);
        let (bar_part, study) = bar(20, [0.0, 0.0, -100.0]);
        assert!(!one(&bar_part, &study).shells, "a square bar is a solid");
        // shell elements take no temperature: the plate is made of cubes then
        s.material = steel().with_heat(50.0, 486.0, 12.0);
        s.cases[0].temperature = Some(Temperature::Uniform(30.0));
        let hot = one(&part, &s);
        assert!(!hot.shells && hot.notes.iter().any(|n| n.contains("shell elements take neither")), "{:?}", hot.notes);
    }

    /// The part turned 30° about z.
    fn turned(part: &Part) -> Part {
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        Part {
            triangles: part.triangles.iter().map(|t| t.map(|p| [p[0] * c - p[1] * s, p[0] * s + p[1] * c, p[2]])).collect(),
            face_of: part.face_of.clone(),
        }
    }

    /// E α ΔT for the hot bar: 200 GPa * 12 µm/(m K) * 50 K = 120 MPa.
    const SQUEEZE: f64 = 200e9 * 12e-6 * 50.0;

    /// The 100 x 10 x 10 mm steel bar (α = 12 µm/(m K)) at `temperature`, free of stress at 20 °C, on the given supports;
    /// 2.5 mm cubes.
    fn hot_bar(fixed: &[usize], sliding: &[usize], temperature: Temperature) -> Report {
        let (part, mut study) = bar(40, [0.0; 3]);
        study.material = steel().with_heat(50.0, 486.0, 12.0);
        study.fixed = fixed.to_vec();
        study.sliding = sliding.to_vec();
        study.cases[0].loads.clear();
        study.cases[0].temperature = Some(temperature);
        one(&part, &study)
    }

    /// Stress and displacement at every surface corner halfway along the bar, on the given face.
    fn halfway(r: &Report, face: usize) -> Vec<(f64, [f64; 3])> {
        r.surface
            .iter()
            .filter(|q| q.face == Some(face))
            .flat_map(|q| {
                (0..4).filter(|&c| (q.corners[c][0] - 0.05).abs() < 1e-9).map(|c| (q.stress[c], q.displacement[c])).collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn a_bar_heated_and_held_at_both_ends_is_squeezed_by_e_alpha_dt() {
        // 50 K hotter and not let grow: σ = -E α ΔT = -120 MPa along it, nothing across it, so von Mises 120 MPa. Squeezed,
        // its sides bulge by (1 + ν) α ΔT across it (a bar pulled to the same stress would show 1 - ν)
        let bulge = 1.3 * 12e-6 * 50.0;
        // held by sliding supports at both ends (and on one side and the bottom, which only stop it sliding off): the
        // textbook bar exactly, the same stress everywhere and the side at y = 10 mm out by 1.3 * 600e-6 * 10 mm = 7.8 µm
        let r = hot_bar(&[], &[0, 1, 2, 4], Temperature::Uniform(70.0));
        assert!(r.converged);
        for q in &r.surface {
            for s in q.stress {
                assert!((s - SQUEEZE).abs() < 1e-6 * SQUEEZE, "{} MPa", s / 1e6);
            }
        }
        for q in r.surface.iter().filter(|q| q.face == Some(3)) {
            for d in q.displacement {
                assert!((d[1] - bulge * 0.01).abs() < 1e-6 * bulge * 0.01 && d[0].abs() < 1e-12, "{d:?}");
            }
        }
        // the force the ends hold it with is E α ΔT A = 120 MPa * 100 mm² = 12 kN: pushing the heated bar's far end back with
        // it (sliding on the near end only) keeps the bar at its length, squeezed the same everywhere, and the near end takes it
        let force = SQUEEZE * 1e-4;
        let (part, mut study) = bar(40, [-force, 0.0, 0.0]);
        study.material = steel().with_heat(50.0, 486.0, 12.0);
        study.fixed.clear();
        study.sliding = vec![0, 2, 4];
        study.cases[0].temperature = Some(Temperature::Uniform(70.0));
        let pushed = one(&part, &study);
        for q in &pushed.surface {
            for (s, d) in q.stress.iter().zip(q.displacement) {
                assert!((s - SQUEEZE).abs() < 1e-6 * SQUEEZE, "{} MPa", s / 1e6);
                assert!(d[0].abs() < 1e-6 * 12e-6 * 50.0 * 0.1, "{d:?}");
            }
        }
        assert!((pushed.reaction[0] - force).abs() < 1e-6 * force, "{:?}", pushed.reaction);
        // held in place at both ends: the ends cannot bulge either. Held across, a piece pushes out along the bar instead,
        // by 2ν(1 + ν)/(1 - ν) α ΔT = 1.11 α ΔT, so the rest of the bar is squeezed a little harder than the textbook bar: by
        // a few percent for a bar ten times as long as it is wide (3% with these cubes, falling slowly with finer ones, as
        // the clamped edges' peaks sharpen). Halfway along, the side bulges out from the middle (1 + ν) α ΔT * 5 mm = 3.9 µm
        // (0.7% more, from the harder squeeze)
        let r = hot_bar(&[0, 1], &[], Temperature::Uniform(70.0));
        let mid = halfway(&r, 3);
        assert!(!mid.is_empty());
        for (s, d) in mid {
            assert!(s > SQUEEZE && s < 1.04 * SQUEEZE, "{} MPa", s / 1e6);
            assert!((d[1] - bulge * 0.005).abs() < 0.01 * bulge * 0.005 && d[0].abs() < 1e-9, "{d:?}");
        }
    }

    #[test]
    fn a_free_bar_heated_evenly_grows_alpha_dt_l_without_stress() {
        // sliding supports on three faces square to each other only stop it moving away: it grows α ΔT = 600 µm/m every
        // way, its far end by 600e-6 * 100 mm = 60 µm, and nothing is stressed
        let grow = 12e-6 * 50.0;
        let r = hot_bar(&[], &[0, 2, 4], Temperature::Uniform(70.0));
        assert!(r.max_stress < 1e-6 * SQUEEZE, "{} Pa", r.max_stress);
        for q in r.surface.iter().filter(|q| q.face == Some(1)) {
            for d in q.displacement {
                assert!((d[0] - grow * 0.1).abs() < 1e-6 * grow * 0.1, "{d:?}");
            }
        }
        // the far corner moves α ΔT times its distance from the held corner
        let corner = grow * (0.1f64 * 0.1 + 2.0 * 0.01 * 0.01).sqrt();
        assert!((r.max_displacement - corner).abs() < 1e-6 * corner, "{} vs {corner}", r.max_displacement);
    }

    #[test]
    fn a_heat_study_s_temperatures_load_the_stress_study() {
        // the heat study's rod (the same bar, the same cubes): held at 70 °C at both ends it is 70 °C all through, and as a
        // load the even heating above
        let (part, _) = bar(40, [0.0; 3]);
        let mut heat = thermal::Study::new(steel().with_heat(50.0, 486.0, 12.0));
        heat.divisions = 40;
        let held = |t0: f64, t1: f64| {
            vec![
                thermal::FixedTemperature { faces: vec![0], temperature: t0 },
                thermal::FixedTemperature { faces: vec![1], temperature: t1 },
            ]
        };
        heat.cases[0].temperatures = held(70.0, 70.0);
        heat.cases.push(thermal::Case { temperatures: held(100.0, 20.0), ..thermal::Case::new("100 to 20") });
        let temps = thermal::run(&part, &heat, &mut |_, _| {}).unwrap();
        let even = hot_bar(&[], &[0, 2, 4], Temperature::Field(temps[0].field.clone()));
        let grow = 12e-6 * 50.0;
        assert!(even.max_stress < 1e-6 * SQUEEZE, "{} Pa", even.max_stress);
        let corner = grow * (0.1f64 * 0.1 + 2.0 * 0.01 * 0.01).sqrt();
        assert!((even.max_displacement - corner).abs() < 1e-6 * corner);
        // 100 °C at one end, 20 °C at the other: free, it grows α ∫ (T - 20) dx = 12e-6 * 40 * 0.1 = 48 µm, unstressed. Its
        // sides spread more at the hot end, so its ends bow (the free shape has u_x = α ((T₀ - 20) x + (dT/dx)(x² - y² - z²)/2)): the
        // far end by α |dT/dx| (y² + z²) / 2, 12e-6 * 800 * 2e-4 / 2 = 0.96 µm from its centre to the corner. The sliding
        // support keeps the held end flat, which stresses that end only: halfway along there is none
        let sloped = hot_bar(&[], &[0, 2, 4], Temperature::Field(temps[1].field.clone()));
        let far: Vec<f64> = sloped.surface.iter().filter(|q| q.face == Some(1)).flat_map(|q| q.displacement.map(|d| d[0])).collect();
        let mean = far.iter().sum::<f64>() / far.len() as f64;
        assert!((mean - 48e-6).abs() < 1e-6 * 48e-6, "{} µm", mean * 1e6);
        let bow = far.iter().fold(f64::MIN, |a, b| a.max(*b)) - far.iter().fold(f64::MAX, |a, b| a.min(*b));
        assert!((bow - 0.96e-6).abs() < 0.01 * 0.96e-6, "{} µm", bow * 1e6);
        for (s, _) in halfway(&sloped, 3) {
            assert!(s < 1e-4 * 200e9 * 12e-6 * 80.0, "{} MPa halfway", s / 1e6);
        }
        assert!(sloped.max_stress_at[0] < 1e-9, "at the held end: {:?}", sloped.max_stress_at);
    }

    #[test]
    fn a_heat_study_on_finer_cubes_loads_a_turned_part() {
        // the bar 100 °C at one end and 20 °C at the other, held in place at the hot end: it grows α ∫ (T - 20) dx = 48 µm
        // along itself, and about 2.4% more from the held end, which (kept from spreading across) pushes out along the bar
        let growth = |part: &Part, along: [f64; 3], heat_divisions: usize| {
            let mut heat = thermal::Study::new(steel().with_heat(50.0, 486.0, 12.0));
            heat.divisions = heat_divisions;
            heat.cases[0].temperatures = vec![
                thermal::FixedTemperature { faces: vec![0], temperature: 100.0 },
                thermal::FixedTemperature { faces: vec![1], temperature: 20.0 },
            ];
            let field = thermal::run(part, &heat, &mut |_, _| {}).unwrap().remove(0).field;
            let mut study = Study::new(steel().with_heat(50.0, 486.0, 12.0));
            study.fixed = vec![0];
            study.divisions = 40;
            study.cases[0].temperature = Some(Temperature::Field(field));
            let r = one(part, &study);
            let far: Vec<f64> =
                r.surface.iter().filter(|q| q.face == Some(1)).flat_map(|q| q.displacement.map(|d| dot3(d, along))).collect();
            far.iter().sum::<f64>() / far.len() as f64
        };
        let (straight, _) = bar(40, [0.0; 3]);
        let lined_up = growth(&straight, [1.0, 0.0, 0.0], 40);
        assert!(lined_up > 48e-6 && lined_up < 1.04 * 48e-6, "{} µm", lined_up * 1e6);
        // turned 30° about z, on 2.3 mm cubes: their stair steps stand out of the part well past the outer points of a heat
        // study on cubes a quarter their size, and take the nearest point's temperature there. It grows as with the heat study
        // on its own cubes, and as the bar lined up with the axes
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let part = turned(&straight);
        let (same, finer) = (growth(&part, [c, s, 0.0], 40), growth(&part, [c, s, 0.0], 160));
        assert!((finer - same).abs() < 0.002 * same, "{} µm vs {} µm", finer * 1e6, same * 1e6);
        assert!((finer - lined_up).abs() < 0.01 * lined_up, "{} µm vs {} µm lined up", finer * 1e6, lined_up * 1e6);
    }

    #[test]
    fn a_force_or_temperature_that_is_not_a_number_is_refused() {
        let (part, mut study) = bar(20, [0.0, 0.0, f64::NAN]);
        let refused = |study: &Study| run(&part, study, &mut |_, _| {}).unwrap_err();
        assert!(refused(&study).contains("Case 1: every force and the gravity must be numbers"));
        study.cases[0].loads.clear();
        study.cases[0].gravity = Some([0.0, 0.0, f64::INFINITY]);
        assert!(refused(&study).contains("every force and the gravity must be numbers"));
        study.cases[0].gravity = None;
        study.material = steel().with_heat(50.0, 486.0, 12.0);
        for v in [f64::NAN, f64::INFINITY] {
            study.cases[0].temperature = Some(Temperature::Uniform(v));
            assert!(refused(&study).contains("Case 1: the temperature must be a number"));
        }
        // a heat study's temperatures with one that is not a number, and with no spacing
        let mut field = thermal::TemperatureField { origin: [-0.01; 3], h: 0.05, n: [4, 2, 2], values: vec![Some(70.0); 16] };
        field.values[3] = Some(f64::NAN);
        study.cases[0].temperature = Some(Temperature::Field(field.clone()));
        assert!(refused(&study).contains("Case 1: every temperature must be a number"));
        study.cases[0].temperature = Some(Temperature::Field(thermal::TemperatureField { h: 0.0, ..field }));
        assert!(refused(&study).contains("Case 1: the temperatures are not laid out on a grid"));
    }

    #[test]
    fn what_holds_a_heated_part_and_what_cannot() {
        let (part, mut study) = bar(20, [0.0; 3]);
        study.cases[0].loads.clear();
        study.cases[0].temperature = Some(Temperature::Uniform(70.0));
        // the material has no expansion
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("thermal expansion"));
        study.material = steel().with_heat(50.0, 486.0, 12.0);
        // sliding on its ends only: free to slide sideways
        study.fixed.clear();
        study.sliding = vec![0, 1];
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("slide freely"));
        // a sliding support on a slanted face, and on a face the part does not have
        study.sliding = vec![0, 4];
        assert!(run(&turned(&part), &study, &mut |_, _| {}).unwrap_err().contains("square to the x, y or z axis"));
        study.sliding = vec![0, 2, 4, 42];
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("face 42, which the part does not have"));
        // a heat study's temperatures for another shape
        let field = thermal::TemperatureField { origin: [1.0; 3], h: 0.01, n: [2, 2, 2], values: vec![Some(70.0); 8] };
        study.sliding = vec![0, 2, 4];
        study.cases[0].temperature = Some(Temperature::Field(field));
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("do not cover the part"));
    }

    #[test]
    fn a_stress_run_says_it_finds_the_supports_and_loads_where_a_heat_run_finds_its_faces() {
        // both match the cubes' outer squares to the faces: our own run and the CalculiX deck say it as the Stress Test always
        // has, a heat study as its own
        let (part, study) = bar(20, [0.0, 0.0, -100.0]);
        let mut ours = Vec::new();
        run(&part, &study, &mut |_, what| ours.push(what.to_string())).unwrap();
        let mut deck = Vec::new();
        calculix::deck(&part, &study, &mut |_, what| deck.push(what.to_string())).unwrap();
        let mut heat = thermal::Study::new(steel().with_heat(50.0, 486.0, 12.0));
        heat.divisions = 20;
        heat.cases[0].temperatures = vec![thermal::FixedTemperature { faces: vec![0], temperature: 20.0 }];
        let mut warmed = Vec::new();
        thermal::run(&part, &heat, &mut |_, what| warmed.push(what.to_string())).unwrap();
        for said in [&ours, &deck] {
            assert!(said.iter().any(|w| w == "finding the supports and loads"), "{said:?}");
        }
        assert!(warmed.iter().any(|w| w == "finding the faces"), "{warmed:?}");
    }
}
