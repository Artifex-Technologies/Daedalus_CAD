//! Heat in a part: steady conduction, heat over time, and the temperatures as a load for the stress study.
//!
//! The part is filled with the stress study's cubes (`voxel`, the same cube size for the same divisions), each cube the same
//! 8-node brick with one unknown, the temperature, at each corner; its conductance comes from the trilinear shapes at 2x2x2
//! Gauss points (`hex8::unit_conductance`). Faces of the part can be held at a temperature, lose heat to the air (convection,
//! h (T - T_air) on the cubes' outer squares, worked out with their bilinear shapes), or take in heat (a power spread over the
//! faces); the squares of a face are scaled to its true area, so a slanted face's stair steps add no surface. Heat can be made
//! in the whole part (W/m³). The steady state solves K T = f by the stress study's conjugate gradients (the matrix is
//! symmetric and positive). Heat over time takes implicit Euler steps with the heat capacity lumped at the corners,
//! (C/Δt + K) T' = C/Δt T + f: stable at any step, each step's error growing with its length.
//!
//! What it is not: radiation, contact between parts, properties that change with temperature, melting.
//!
//! Checked against textbook answers in the tests: a rod between two temperatures (a straight profile), a rod making heat (a
//! parabola), a fin in air (Incropera's fin equations), a small block cooling as one lump (an exponential) and a slab cooling
//! at a Biot number of 1 (the first term of the series); the stress tests load a bar with these temperatures.

use crate::solve::{self, NONE};
use crate::voxel::Grid;
use crate::{face_areas, fill, hex8, outward, surface, Filled, Material, Part, Quad};

/// Faces held at one temperature, °C.
#[derive(Clone, Debug, PartialEq)]
pub struct FixedTemperature {
    pub faces: Vec<usize>,
    pub temperature: f64,
}

/// Faces losing heat to the air (or taking it from warmer air): h (T - T_air) per square metre.
#[derive(Clone, Debug, PartialEq)]
pub struct Convection {
    pub faces: Vec<usize>,
    /// The film coefficient h, W/(m²·K): about 5 to 25 in still air, 25 to 250 with a fan, hundreds and more in water.
    pub coefficient: f64,
    /// The air's temperature, °C.
    pub air: f64,
}

/// Heat put in through faces: `power` (W) is the total, spread evenly over the faces' area.
#[derive(Clone, Debug, PartialEq)]
pub struct HeatInput {
    pub faces: Vec<usize>,
    pub power: f64,
}

/// One set of thermal conditions on the part, solved on the study's cubes.
#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub name: String,
    /// Faces held at a temperature; where two meet, the later one's.
    pub temperatures: Vec<FixedTemperature>,
    pub convection: Vec<Convection>,
    pub heat: Vec<HeatInput>,
    /// Heat made in the whole part, W/m³ (a coil, a resistor); 0 for none.
    pub generation: f64,
}

impl Case {
    pub fn new(name: &str) -> Case {
        Case { name: name.to_string(), temperatures: vec![], convection: vec![], heat: vec![], generation: 0.0 }
    }
}

/// Heat over time: the whole part starts at one temperature, and the cases' conditions start at time 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Transient {
    /// The part's temperature at the start, °C.
    pub start: f64,
    /// How long, s.
    pub duration: f64,
    /// Time steps over the duration.
    pub steps: usize,
}

#[derive(Clone, Debug)]
pub struct Study {
    pub material: Material,
    /// The cases, each solved on the same cubes; a run gives one report for each, in this order.
    pub cases: Vec<Case>,
    /// Cubes along the part's longest side (the cube size follows); 0: chosen as for the stress study (`crate::AUTO`).
    pub divisions: usize,
    /// None: the steady state (as the part settles after a long time). Some: heat over time.
    pub transient: Option<Transient>,
}

impl Study {
    /// A steady study with one empty case, "Case 1".
    pub fn new(material: Material) -> Study {
        Study { material, cases: vec![Case::new("Case 1")], divisions: 60, transient: None }
    }
}

/// The most time steps a study may take.
pub const MAX_STEPS: usize = 10_000;

/// Temperatures at the corners of a grid of cubes (a heat study's result), to load a stress study with
/// (`crate::Temperature::Field`): the stress study's own cubes read them by trilinear interpolation.
#[derive(Clone, Debug, PartialEq)]
pub struct TemperatureField {
    /// Point (0, 0, 0), the grid's lowest corner.
    pub origin: [f64; 3],
    /// The spacing of the points, m.
    pub h: f64,
    /// Points along x, y, z (x fastest).
    pub n: [usize; 3],
    /// °C at each point; none where no cube of the part touches it.
    pub values: Vec<Option<f64>>,
}

impl TemperatureField {
    fn value(&self, i: [isize; 3]) -> Option<f64> {
        if (0..3).any(|a| i[a] < 0 || i[a] as usize >= self.n[a]) {
            return None;
        }
        self.values[i[0] as usize + self.n[0] * (i[1] as usize + self.n[1] * i[2] as usize)]
    }

    /// Whether the field can be read: a spacing above zero, a point for every place on the grid, and every temperature a
    /// number.
    pub fn check(&self) -> Result<(), String> {
        if !(self.h > 0.0 && self.h.is_finite()) || self.origin.iter().any(|v| !v.is_finite()) {
            return Err("the temperatures are not laid out on a grid".into());
        }
        if self.values.len() != self.n.iter().product::<usize>() {
            return Err("the temperatures do not fill their grid".into());
        }
        if self.values.iter().flatten().any(|v| !v.is_finite()) {
            return Err("every temperature must be a number".into());
        }
        Ok(())
    }

    /// The temperature at a point of the part: trilinear between the grid points around it that have one. For a point outside
    /// them (another cube size's stair steps stand further out of the part than these points), the nearest point's within
    /// `reach` (m); none further out.
    pub fn at(&self, p: [f64; 3], reach: f64) -> Option<f64> {
        let g: [f64; 3] = std::array::from_fn(|a| (p[a] - self.origin[a]) / self.h);
        let base = g.map(|v| v.floor() as isize);
        let (mut sum, mut weight) = (0.0, 0.0);
        for c in hex8::CORNERS {
            let i: [isize; 3] = std::array::from_fn(|a| base[a] + c[a] as isize);
            if let Some(v) = self.value(i) {
                let w: f64 = (0..3).map(|a| 1.0 - (g[a] - i[a] as f64).abs()).product();
                sum += w * v;
                weight += w;
            }
        }
        if weight > 1e-6 {
            return Some(sum / weight);
        }
        // the points in shells around the point's own cell, k cells out, from the first shell that reaches the grid: none in
        // shell k is nearer than k - 1 spacings
        let r = reach / self.h;
        let first = (0..3).map(|a| (-base[a]).max(base[a] + 1 - self.n[a] as isize).max(0)).max().unwrap_or(0);
        let mut nearest: Option<(f64, f64)> = None;
        for k in first..=r.ceil() as isize {
            if nearest.is_some_and(|(d2, _)| d2 <= ((k - 1) as f64).powi(2)) {
                break;
            }
            for dz in -k..=k {
                for dy in -k..=k {
                    // inside the shell's faces, only its two ends along x
                    let step = if k == 0 || dz.abs() == k || dy.abs() == k { 1 } else { 2 * k as usize };
                    for dx in (-k..=k).step_by(step) {
                        let i = [base[0] + dx, base[1] + dy, base[2] + dz];
                        if let Some(v) = self.value(i) {
                            let d2: f64 = (0..3).map(|a| (g[a] - i[a] as f64).powi(2)).sum();
                            if d2 <= r * r && nearest.is_none_or(|(best, _)| d2 < best) {
                                nearest = Some((d2, v));
                            }
                        }
                    }
                }
            }
        }
        nearest.map(|(_, v)| v)
    }
}

/// One square of the cubes' outer surface (for drawing the result): its corners and their temperatures.
#[derive(Clone, Debug)]
pub struct SurfaceQuad {
    pub corners: [[f64; 3]; 4],
    /// °C at each corner.
    pub temperature: [f64; 4],
    /// The model face it was matched to.
    pub face: Option<usize>,
}

/// The part's temperatures after a time step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// s from the start.
    pub time: f64,
    pub coldest: f64,
    pub hottest: f64,
    /// The mean over the part's volume.
    pub mean: f64,
}

#[derive(Clone, Debug)]
pub struct Report {
    /// The case this is the result of.
    pub case: String,
    pub cubes: usize,
    /// Cubes along the longest side (as given, or as chosen).
    pub divisions: usize,
    /// Cube side, m.
    pub cube_size: f64,
    /// The lowest and highest temperature, °C, and the grid points where they are (at the end of a study over time).
    pub coldest: f64,
    pub coldest_at: [f64; 3],
    pub hottest: f64,
    pub hottest_at: [f64; 3],
    /// The mean temperature over the part's volume, °C.
    pub mean: f64,
    /// Heat flowing into the part through each of the case's held temperatures (in its order), W; negative: out of the part.
    pub heat_fixed: Vec<f64>,
    /// Heat flowing into the part from the air through each of the case's convections (in its order), W; negative: the part
    /// warms the air.
    pub heat_air: Vec<f64>,
    /// Heat put in by the case's heat inputs and the heat made in the part, W.
    pub heat_made: f64,
    /// How fast the heat the part holds grows at the end, W (0 in the steady state): the sum of the heat flows above.
    pub heat_stored: f64,
    /// Over time: the part after each step. Empty for the steady state.
    pub history: Vec<Moment>,
    /// Conjugate-gradient steps, over all the time steps.
    pub iterations: usize,
    pub converged: bool,
    /// (cubes' volume - part's volume) / part's volume.
    pub volume_error: f64,
    /// The temperature at every corner of the cubes (at the end), to load a stress study with.
    pub field: TemperatureField,
    pub surface: Vec<SurfaceQuad>,
    /// Things to know about this result.
    pub notes: Vec<String>,
}

/// ∫ Nᵢ Nⱼ over a square of area 1, its corners in order round it (bilinear shapes): 4/36 on the diagonal, 2/36 to a corner
/// beside it, 1/36 across.
const FACE: [[f64; 4]; 4] = [
    [4.0 / 36.0, 2.0 / 36.0, 1.0 / 36.0, 2.0 / 36.0],
    [2.0 / 36.0, 4.0 / 36.0, 2.0 / 36.0, 1.0 / 36.0],
    [1.0 / 36.0, 2.0 / 36.0, 4.0 / 36.0, 2.0 / 36.0],
    [2.0 / 36.0, 1.0 / 36.0, 2.0 / 36.0, 4.0 / 36.0],
];

/// The residual the solver works down to, against the size of the system's numbers.
const TOLERANCE: f64 = 1e-12;

/// One of the cubes' outer squares in a convection: its corners (numbers among the part's nodes), h times its share of its
/// face's true area (W/K), the air's temperature and which of the case's convections it belongs to.
struct Film {
    nodes: [u32; 4],
    ha: f64,
    air: f64,
    entry: usize,
}

/// The heat equations on the cubes, C/Δt + K: the cubes' conductance, the films' and the heat capacity over the time step.
struct Heat<'a> {
    grid: &'a Grid,
    index: &'a [u32],
    nodes: &'a [usize],
    /// k h times the unit cube's conductance.
    ke: [[f64; 8]; 8],
    films: Vec<Film>,
    /// The films at each node: `film_list[film_start[n]..film_start[n + 1]]`, each (film, the node's corner in it).
    film_start: Vec<usize>,
    film_list: Vec<(u32, u8)>,
    /// Per node: its heat capacity over the time step, W/K (0 for the steady state).
    capacity: &'a [f64],
}

impl<'a> Heat<'a> {
    fn new(grid: &'a Grid, index: &'a [u32], nodes: &'a [usize], ke: [[f64; 8]; 8], films: Vec<Film>, capacity: &'a [f64]) -> Heat<'a> {
        let mut film_start = vec![0; nodes.len() + 1];
        for film in &films {
            for n in film.nodes {
                film_start[n as usize + 1] += 1;
            }
        }
        for i in 0..nodes.len() {
            film_start[i + 1] += film_start[i];
        }
        let mut next = film_start.clone();
        let mut film_list = vec![(0, 0); film_start[nodes.len()]];
        for (f, film) in films.iter().enumerate() {
            for (corner, n) in film.nodes.iter().enumerate() {
                film_list[next[*n as usize]] = (f as u32, corner as u8);
                next[*n as usize] += 1;
            }
        }
        Heat { grid, index, nodes, ke, films, film_start, film_list, capacity }
    }

    /// y = (C/Δt + K) x, one number per node.
    fn apply(&self, x: &[f64], y: &mut [f64]) {
        solve::per_node(y, 1, |me, slot| {
            let mut s = self.capacity[me] * x[me];
            for (c, l) in self.grid.cubes_around(self.nodes[me]) {
                for (q, m) in self.grid.cube_nodes(c).iter().enumerate() {
                    s += self.ke[l][q] * x[self.index[*m] as usize];
                }
            }
            for &(f, corner) in &self.film_list[self.film_start[me]..self.film_start[me + 1]] {
                let film = &self.films[f as usize];
                for (q, n) in film.nodes.iter().enumerate() {
                    s += film.ha * FACE[corner as usize][q] * x[*n as usize];
                }
            }
            slot[0] = s;
        });
    }

    fn diagonal(&self) -> Vec<f64> {
        let mut d = self.capacity.to_vec();
        for (me, v) in d.iter_mut().enumerate() {
            for (_, l) in self.grid.cubes_around(self.nodes[me]) {
                *v += self.ke[l][l];
            }
            for &(f, corner) in &self.film_list[self.film_start[me]..self.film_start[me + 1]] {
                *v += self.films[f as usize].ha * FACE[corner as usize][corner as usize];
            }
        }
        d
    }
}

/// |v| over the unknowns that are not held.
fn free_norm(v: &[f64], inverse_diagonal: &[f64]) -> f64 {
    v.iter().zip(inverse_diagonal).filter(|(_, d)| **d != 0.0).map(|(x, _)| x * x).sum::<f64>().sqrt()
}

/// Runs the study: the part is filled with cubes once, and each case is solved on them. A report for each case, in the
/// study's order. `progress` gets a fraction (0..1) and what is being done.
pub fn run(part: &Part, study: &Study, progress: &mut dyn FnMut(f32, &str)) -> Result<Vec<Report>, String> {
    let m = &study.material;
    m.check_heat(study.transient.is_some())?;
    if let Some(t) = &study.transient {
        if !(t.duration > 0.0 && t.duration.is_finite()) || t.steps == 0 || !t.start.is_finite() {
            return Err("heat over time needs a duration above zero, at least one step and a starting temperature".into());
        }
        if t.steps > MAX_STEPS {
            return Err(format!("heat over time takes at most {MAX_STEPS} steps"));
        }
    }
    if study.cases.is_empty() {
        return Err("the study has no case".into());
    }
    for case in &study.cases {
        let mut numbers = case
            .temperatures
            .iter()
            .map(|t| t.temperature)
            .chain(case.convection.iter().flat_map(|c| [c.coefficient, c.air]))
            .chain(case.heat.iter().map(|h| h.power))
            .chain([case.generation]);
        if numbers.any(|v| !v.is_finite()) {
            return Err(format!("{}: every temperature, film coefficient and heat must be a number", case.name));
        }
        if case.convection.iter().any(|c| c.coefficient < 0.0) {
            return Err(format!("{}: a film coefficient cannot be below zero", case.name));
        }
        if study.transient.is_none() && case.temperatures.is_empty() && !case.convection.iter().any(|c| c.coefficient > 0.0) {
            return Err(format!(
                "{}: nothing sets the part's temperature: hold a face at a temperature or let the part lose heat to the air",
                case.name
            ));
        }
    }
    if part.triangles.is_empty() || part.triangles.len() != part.face_of.len() {
        return Err("the part has no surface".into());
    }
    let part = &*outward(part);
    progress(0.02, "filling the part with cubes");
    let Filled { grid, divisions, volume_error, notes } = fill(part, study.divisions)?;
    let h = grid.h;
    let cubes = grid.solid_count();
    progress(0.05, "finding the faces");
    let quads = surface(&grid, part);
    let areas = face_areas(part);
    let (index, nodes) = solve::number_nodes(&grid);
    let count = nodes.len();
    // each node's share of the cubes' volume
    let mut volume = vec![0.0; count];
    for c in (0..grid.solid.len()).filter(|c| grid.solid[*c]) {
        for n in grid.cube_nodes(c) {
            volume[index[n] as usize] += h.powi(3) / 8.0;
        }
    }
    let total_volume = cubes as f64 * h.powi(3);
    let ke = hex8::unit_conductance().map(|row| row.map(|v| v * m.conductivity * h));
    let (piece, pieces) = grid.pieces();
    let steady = study.transient.is_none();
    let steps = study.transient.as_ref().map_or(1, |t| t.steps);
    let step = study.transient.as_ref().map_or(0.0, |t| t.duration / t.steps as f64);
    let capacity: Vec<f64> = match study.transient {
        Some(_) => volume.iter().map(|v| v * m.density * m.specific_heat / step).collect(),
        None => vec![0.0; count],
    };
    let max_iterations = (count / 2).clamp(2000, 40_000);
    let many = study.cases.len();
    let mut reports = Vec::with_capacity(many);
    for (ci, case) in study.cases.iter().enumerate() {
        // this case's share of the progress bar: the setup took the first 8%
        let share = 0.92 / many as f32;
        let begin = 0.08 + share * ci as f32;
        let label = |what: &str| if many > 1 { format!("{}: {what}", case.name) } else { what.to_string() };
        let on = |faces: &[usize]| -> Vec<&Quad> { quads.iter().filter(|q| q.face.is_some_and(|f| faces.contains(&f))).collect() };
        let too_small = |what: &str| format!("{}: the faces {what} are too small for this cube size: raise the number of cubes", case.name);
        // held temperatures, and which of the case's they are
        let mut held: Vec<Option<(f64, usize)>> = vec![None; count];
        for (e, fixed) in case.temperatures.iter().enumerate() {
            let squares = on(&fixed.faces);
            if squares.is_empty() {
                return Err(too_small(&format!("held at {} °C", fixed.temperature)));
            }
            for q in squares {
                for n in q.nodes {
                    held[index[n] as usize] = Some((fixed.temperature, e));
                }
            }
        }
        // films: the squares of each face share its true area
        let mut films = Vec::new();
        for (e, convection) in case.convection.iter().enumerate() {
            let before = films.len();
            for &f in &convection.faces {
                let squares = on(&[f]);
                for q in &squares {
                    let ha = convection.coefficient * areas[f] / squares.len() as f64;
                    films.push(Film { nodes: q.nodes.map(|n| index[n]), ha, air: convection.air, entry: e });
                }
            }
            if films.len() == before {
                return Err(too_small(&format!("in air at {} °C", convection.air)));
            }
        }
        // the heat put in at each node: through faces, made inside, and from the air at its temperature
        let mut source = vec![0.0; count];
        let mut made = 0.0;
        for input in &case.heat {
            // each face takes its share by its true area, spread over its squares
            let mut faces = input.faces.clone();
            faces.sort_unstable();
            faces.dedup();
            let faces: Vec<(usize, Vec<&Quad>)> = faces.into_iter().map(|f| (f, on(&[f]))).filter(|(_, s)| !s.is_empty()).collect();
            if faces.is_empty() {
                return Err(too_small(&format!("taking in {} W", input.power)));
            }
            let area: f64 = faces.iter().map(|(f, _)| areas[*f]).sum();
            for (f, squares) in faces {
                let each = input.power * areas[f] / area / (squares.len() as f64 * 4.0);
                for q in squares {
                    for n in q.nodes {
                        source[index[n] as usize] += each;
                    }
                }
            }
            made += input.power;
        }
        for (s, v) in source.iter_mut().zip(&volume) {
            *s += case.generation * v;
        }
        made += case.generation * total_volume;
        for film in &films {
            for n in film.nodes {
                source[n as usize] += film.ha * film.air / 4.0;
            }
        }
        if steady {
            // in the steady state every piece needs a held temperature or air to settle against
            let mut anchored: Vec<bool> = held.iter().map(Option::is_some).collect();
            for film in films.iter().filter(|f| f.ha > 0.0) {
                for n in film.nodes {
                    anchored[n as usize] = true;
                }
            }
            let mut set = vec![false; pieces];
            for c in (0..grid.solid.len()).filter(|c| grid.solid[*c]) {
                if grid.cube_nodes(c).iter().any(|n| anchored[index[*n] as usize]) {
                    set[piece[c] as usize] = true;
                }
            }
            if set.contains(&false) {
                return Err(format!(
                    "{}: a piece of the part has nothing setting its temperature: hold a face of it at a temperature or let it lose heat to the air",
                    case.name
                ));
            }
        }
        let heat = Heat::new(&grid, &index, &nodes, ke, films, &capacity);
        let inverse: Vec<f64> =
            heat.diagonal().iter().zip(&held).map(|(d, hd)| if hd.is_some() || *d == 0.0 { 0.0 } else { 1.0 / d }).collect();
        let mut t = vec![study.transient.as_ref().map_or(0.0, |tr| tr.start); count];
        let mut previous = t.clone();
        let (mut b, mut at) = (vec![0.0; count], vec![0.0; count]);
        let (mut iterations, mut converged) = (0, true);
        let mut history = Vec::new();
        if steady {
            progress(begin, &label(&format!("solving {count} temperatures")));
        }
        for s in 1..=steps {
            previous.copy_from_slice(&t);
            for (v, hd) in t.iter_mut().zip(&held) {
                if let Some((tv, _)) = hd {
                    *v = *tv;
                }
            }
            // C/Δt T' + K T' = C/Δt T + f: solved for the change from T (none where held)
            for i in 0..count {
                b[i] = source[i] + capacity[i] * previous[i];
            }
            heat.apply(&t, &mut at);
            let rhs: Vec<f64> = b.iter().zip(&at).map(|(b, a)| b - a).collect();
            let scale = free_norm(&b, &inverse) + free_norm(&at, &inverse);
            let cg =
                solve::conjugate_gradients(&|x, y| heat.apply(x, y), &inverse, &rhs, scale, TOLERANCE, max_iterations, &mut |it, r| {
                    if steady {
                        // the residual falls roughly evenly on a log scale: from 1 to the tolerance
                        let done = (r.max(1e-16).log10() / TOLERANCE.log10()).clamp(0.0, 1.0) as f32;
                        progress(begin + share * 0.95 * done, &label(&format!("solving: step {it}")));
                    }
                });
            for (v, d) in t.iter_mut().zip(&cg.x) {
                *v += d;
            }
            iterations += cg.iterations;
            converged &= cg.converged;
            if !steady {
                let (coldest, hottest) = t.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
                let mean = t.iter().zip(&volume).map(|(t, v)| t * v).sum::<f64>() / total_volume;
                history.push(Moment { time: s as f64 * step, coldest, hottest, mean });
                progress(begin + share * s as f32 / steps as f32, &label(&format!("time step {s} of {steps}")));
            }
        }
        // the heat flows at the end: what the held nodes take in beyond their equations' sources is the heat through them
        heat.apply(&t, &mut at);
        let mut heat_fixed = vec![0.0; case.temperatures.len()];
        for i in 0..count {
            if let Some((_, e)) = held[i] {
                heat_fixed[e] += at[i] - b[i];
            }
        }
        let mut heat_air = vec![0.0; case.convection.len()];
        for film in &heat.films {
            let mean = film.nodes.iter().map(|n| t[*n as usize]).sum::<f64>() / 4.0;
            heat_air[film.entry] += film.ha * (film.air - mean);
        }
        let heat_stored = (0..count).map(|i| capacity[i] * (t[i] - previous[i])).sum();
        let (mut coldest, mut coldest_at, mut hottest, mut hottest_at) = (f64::INFINITY, [0.0; 3], f64::NEG_INFINITY, [0.0; 3]);
        for (i, v) in t.iter().enumerate() {
            if *v < coldest {
                coldest = *v;
                coldest_at = grid.node_position(nodes[i]);
            }
            if *v > hottest {
                hottest = *v;
                hottest_at = grid.node_position(nodes[i]);
            }
        }
        let mut case_notes = notes.clone();
        if !converged {
            case_notes.push(format!("the solver stopped before it settled (after {iterations} steps); the numbers are rough"));
        }
        let field = TemperatureField {
            origin: grid.origin,
            h,
            n: grid.nodes(),
            values: index.iter().map(|ix| (*ix != NONE).then(|| t[*ix as usize])).collect(),
        };
        let surface = quads
            .iter()
            .map(|q| SurfaceQuad {
                corners: q.nodes.map(|n| grid.node_position(n)),
                temperature: q.nodes.map(|n| t[index[n] as usize]),
                face: q.face,
            })
            .collect();
        reports.push(Report {
            case: case.name.clone(),
            cubes,
            divisions,
            cube_size: h,
            coldest,
            coldest_at,
            hottest,
            hottest_at,
            mean: t.iter().zip(&volume).map(|(t, v)| t * v).sum::<f64>() / total_volume,
            heat_fixed,
            heat_air,
            heat_made: made,
            heat_stored,
            history,
            iterations,
            converged,
            volume_error,
            field,
            surface,
            notes: case_notes,
        });
    }
    progress(1.0, "done");
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel::tests::boxed;

    /// k = 50 W/(m K), ρ = 7850 kg/m³, c = 486 J/(kg K), α = 12 µm/(m K).
    fn steel() -> Material {
        Material::new("steel", 200.0, 0.3, 250.0, 7850.0).with_heat(50.0, 486.0, 12.0)
    }

    /// k = 200 W/(m K), ρ = 2700 kg/m³, c = 900 J/(kg K).
    fn aluminium() -> Material {
        Material::new("aluminium", 70.0, 0.33, 276.0, 2700.0).with_heat(200.0, 900.0, 23.0)
    }

    /// A box from the origin to `size` (faces 0..6 = -x, +x, -y, +y, -z, +z), `divisions` cubes along its longest side.
    fn block(size: [f64; 3], material: Material, divisions: usize) -> (Part, Study) {
        let (triangles, face_of) = boxed([0.0; 3], size);
        let mut s = Study::new(material);
        s.divisions = divisions;
        (Part { triangles, face_of }, s)
    }

    fn held(faces: &[usize], temperature: f64) -> FixedTemperature {
        FixedTemperature { faces: faces.to_vec(), temperature }
    }

    fn air(faces: &[usize], coefficient: f64, air: f64) -> Convection {
        Convection { faces: faces.to_vec(), coefficient, air }
    }

    /// The one report of a study with one case.
    fn one(part: &Part, study: &Study) -> Report {
        let mut r = run(part, study, &mut |_, _| {}).unwrap();
        assert_eq!(r.len(), 1);
        r.remove(0)
    }

    /// Every corner of the surface: where it is and its temperature.
    fn corners(r: &Report) -> impl Iterator<Item = ([f64; 3], f64)> + '_ {
        r.surface.iter().flat_map(|q| q.corners.into_iter().zip(q.temperature))
    }

    #[test]
    fn a_rod_between_two_temperatures_has_a_straight_profile() {
        // 100 mm long, 10 x 10 mm, k = 50 W/(m K): 100 °C at x = 0, 20 °C at x = 100 mm, the sides insulated; and the other
        // way round as a second case on the same cubes
        let (part, mut study) = block([0.1, 0.01, 0.01], steel(), 40);
        study.cases[0].temperatures = vec![held(&[0], 100.0), held(&[1], 20.0)];
        study.cases.push(Case { temperatures: vec![held(&[0], 20.0), held(&[1], 100.0)], ..Case::new("reversed") });
        let rs = run(&part, &study, &mut |_, _| {}).unwrap();
        assert_eq!(rs.iter().map(|r| r.case.as_str()).collect::<Vec<_>>(), ["Case 1", "reversed"]);
        // T = 100 - 800 x: a straight profile is exact for these elements, so only the solver's rounding is left
        for (p, t) in corners(&rs[0]) {
            assert!((t - (100.0 - 800.0 * p[0])).abs() < 1e-6, "{t} at {p:?}");
        }
        for (p, t) in corners(&rs[1]) {
            assert!((t - (20.0 + 800.0 * p[0])).abs() < 1e-6, "{t} at {p:?}");
        }
        // Fourier's law: q = k A ΔT / L = 50 * 1e-4 * 80 / 0.1 = 4 W, in at the hot end, out at the cold one
        let r = &rs[0];
        assert!((r.heat_fixed[0] - 4.0).abs() < 1e-6 && (r.heat_fixed[1] + 4.0).abs() < 1e-6, "{:?}", r.heat_fixed);
        assert!((r.hottest - 100.0).abs() < 1e-9 && r.hottest_at[0].abs() < 1e-9 && (r.coldest - 20.0).abs() < 1e-9);
        assert!((r.mean - 60.0).abs() < 1e-6, "{}", r.mean);
        assert!(r.converged && r.cubes == 40 * 4 * 4 && r.history.is_empty() && r.heat_stored == 0.0);
    }

    #[test]
    fn a_rod_making_heat_has_a_parabolic_profile() {
        // q = 1e6 W/m³ made in the rod, both ends held at 20 °C: T = 20 + q x (L - x) / 2k, the middle q L² / 8k
        // = 1e6 * 0.01 / 400 = 25 K above the ends. These elements give the exact temperature at their corners (as linear
        // elements on a line do for a constant source)
        let (part, mut study) = block([0.1, 0.01, 0.01], steel(), 40);
        study.cases[0].temperatures = vec![held(&[0], 20.0), held(&[1], 20.0)];
        study.cases[0].generation = 1e6;
        let r = one(&part, &study);
        for (p, t) in corners(&r) {
            let want = 20.0 + 1e6 * p[0] * (0.1 - p[0]) / (2.0 * 50.0);
            assert!((t - want).abs() < 1e-6, "{t} vs {want} at {p:?}");
        }
        assert!((r.hottest - 45.0).abs() < 1e-6 && (r.hottest_at[0] - 0.05).abs() < 1e-9, "{} at {:?}", r.hottest, r.hottest_at);
        // q V = 1e6 * 1e-5 = 10 W made, half out at each end
        assert!((r.heat_made - 10.0).abs() < 1e-9);
        assert!((r.heat_fixed[0] + 5.0).abs() < 1e-6 && (r.heat_fixed[1] + 5.0).abs() < 1e-6, "{:?}", r.heat_fixed);
    }

    #[test]
    fn heat_put_in_through_a_face_flows_by_fourier_s_law() {
        // 4 W into the end at x = 0 of the rod held at 20 °C at x = 100 mm: the hot end settles at 20 + q L / k A
        // = 20 + 4 * 0.1 / (50 * 1e-4) = 100 °C, the same straight profile as between 100 and 20 °C
        let (part, mut study) = block([0.1, 0.01, 0.01], steel(), 40);
        study.cases[0].temperatures = vec![held(&[1], 20.0)];
        study.cases[0].heat = vec![HeatInput { faces: vec![0], power: 4.0 }];
        let r = one(&part, &study);
        for (p, t) in corners(&r) {
            assert!((t - (100.0 - 800.0 * p[0])).abs() < 1e-6, "{t} at {p:?}");
        }
        assert!((r.heat_made - 4.0).abs() < 1e-12 && (r.heat_fixed[0] + 4.0).abs() < 1e-6, "{:?}", r.heat_fixed);
    }

    #[test]
    fn a_fin_loses_heat_to_the_air_as_incropera_s_fin_equations_say() {
        // an aluminium pin fin 100 mm long, 10 x 10 mm (k = 200 W/(m K)), its base held at 100 °C, its sides and tip in air
        // at 20 °C with h = 100 W/(m² K). Bi = h (w/2) / k = 0.0025: one temperature across it, the fin equation with
        // convection from the tip (Incropera, Table 3.4, case A):
        //   m² = h P / k A = 100 * 0.04 / (200 * 1e-4) = 200, m L = 1.414, h / m k = 0.0354
        //   θ / θb = (cosh m(L - x) + (h/mk) sinh m(L - x)) / (cosh mL + (h/mk) sinh mL): the tip at 1 / 2.247, 55.6 °C
        //   q = M (sinh mL + (h/mk) cosh mL) / (cosh mL + (h/mk) sinh mL), M = sqrt(h P k A) θb = 22.63 W: q = 20.27 W
        let (part, mut study) = block([0.1, 0.01, 0.01], aluminium(), 40);
        study.cases[0].temperatures = vec![held(&[0], 100.0)];
        study.cases[0].convection = vec![air(&[1, 2, 3, 4, 5], 100.0, 20.0)];
        let r = one(&part, &study);
        let (h, k, w, l) = (100.0f64, 200.0, 0.01, 0.1);
        let (p, a) = (4.0 * w, w * w);
        let m = (h * p / (k * a)).sqrt();
        let hmk = h / (m * k);
        let shape = |x: f64| ((m * (l - x)).cosh() + hmk * (m * (l - x)).sinh()) / ((m * l).cosh() + hmk * (m * l).sinh());
        // 2.5 mm cubes: (m h)² / 12 = 1e-4 from the elements, about Bi / 2 across the fin: within 0.2% of θb
        for (pt, t) in corners(&r) {
            let want = 20.0 + 80.0 * shape(pt[0]);
            assert!((t - want).abs() < 0.002 * 80.0, "{t} vs {want} at {pt:?}");
        }
        let q = (h * p * k * a).sqrt() * 80.0 * ((m * l).sinh() + hmk * (m * l).cosh()) / ((m * l).cosh() + hmk * (m * l).sinh());
        assert!((q - 20.27).abs() < 0.01, "{q}");
        assert!((r.heat_fixed[0] - q).abs() < 0.002 * q, "{} W vs {q} W", r.heat_fixed[0]);
        // all of it leaves to the air
        assert!((r.heat_air[0] + r.heat_fixed[0]).abs() < 1e-9 * q, "{:?} {:?}", r.heat_air, r.heat_fixed);
    }

    #[test]
    fn a_small_block_cools_as_one_lump() {
        // a 20 mm aluminium cube from 100 °C in air at 20 °C, h = 50 W/(m² K) on every face: Bi = h (V/A) / k
        // = 50 * 0.00333 / 200 = 0.0008, so it cools as one lump, θ = θi exp(-t/τ), τ = ρ c V / (h A)
        // = 2700 * 900 * 8e-6 / (50 * 0.0024) = 162 s. 400 implicit Euler steps over 2τ: each step leaves θ a little high,
        // about (t/τ) (Δt/2τ), 0.5% at 2τ
        let (part, mut study) = block([0.02, 0.02, 0.02], aluminium(), 8);
        study.cases[0].convection = vec![air(&[0, 1, 2, 3, 4, 5], 50.0, 20.0)];
        let tau = 2700.0 * 900.0 * 8e-6 / (50.0 * 0.0024);
        study.transient = Some(Transient { start: 100.0, duration: 2.0 * tau, steps: 400 });
        let r = one(&part, &study);
        assert_eq!(r.history.len(), 400);
        assert!((r.history[399].time - 2.0 * tau).abs() < 1e-9);
        for m in &r.history {
            let theta = 80.0 * (-m.time / tau).exp();
            assert!(((m.mean - 20.0) - theta).abs() < 0.01 * theta, "{} °C vs {} °C at {} s", m.mean, 20.0 + theta, m.time);
            // one temperature all through: the faces lead the middle by about h θ a / 2k = 0.1 K (a = 10 mm, half the side)
            // once the cooling has reached it (a²/α = 1.2 s), by a little more before
            assert!(m.hottest - m.coldest < 0.005 * theta, "{} to {} at {} s", m.coldest, m.hottest, m.time);
        }
        // the heat it loses goes into the air
        assert!(r.heat_air[0] < 0.0 && (r.heat_stored - r.heat_air[0]).abs() < 1e-6 * r.heat_air[0].abs());
    }

    /// ζ₁ of a slab at Biot number `bi`: the first root of ζ tan ζ = Bi.
    fn first_root(bi: f64) -> f64 {
        let (mut lo, mut hi) = (0.0, std::f64::consts::FRAC_PI_2 - 1e-12);
        for _ in 0..100 {
            let mid = 0.5 * (lo + hi);
            if mid * mid.tan() < bi {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }

    #[test]
    fn a_slab_cools_as_the_first_term_of_the_series() {
        // a slab 2L = 20 mm thick (k = 15 W/(m K), ρ = 8000, c = 500: α = 3.75e-6 m²/s) from 100 °C, both faces in water at
        // 20 °C with h = 1500 W/(m² K): Bi = h L / k = 1, too big for one lump. Incropera 5.5.2: θ* = C₁ exp(-ζ₁² Fo) cos(ζ₁ x*)
        // with ζ₁ tan ζ₁ = Bi, C₁ = 4 sin ζ₁ / (2ζ₁ + sin 2ζ₁): ζ₁ = 0.8603, C₁ = 1.1191 (Table 5.1). At Fo = α t / L² = 0.5
        // (t = 13.3 s) the centre is at θ* = 0.773 (81.8 °C), the faces at 0.504 (60.3 °C), the mean at θ₀* sin ζ₁ / ζ₁ = 0.681;
        // the next term of the series is 0.06% of it by then. Cubes 0.5 mm (40 across), 200 time steps: their errors together
        // well under 0.1%, within 0.2% of the first 80 K
        let material = Material::new("stainless", 193.0, 0.29, 215.0, 8000.0).with_heat(15.0, 500.0, 17.3);
        let (part, mut study) = block([0.02, 0.002, 0.002], material, 40);
        study.cases[0].convection = vec![air(&[0, 1], 1500.0, 20.0)];
        let (l, alpha) = (0.01, 15.0 / (8000.0 * 500.0));
        let t = 0.5 * l * l / alpha;
        study.transient = Some(Transient { start: 100.0, duration: t, steps: 200 });
        let r = one(&part, &study);
        let z = first_root(1.0);
        let c1 = 4.0 * z.sin() / (2.0 * z + (2.0 * z).sin());
        assert!((z - 0.8603).abs() < 1e-4 && (c1 - 1.1191).abs() < 1e-4, "{z} {c1}");
        let centre = c1 * (-z * z * 0.5).exp();
        for (p, temp) in corners(&r) {
            let want = 20.0 + 80.0 * centre * (z * (p[0] - l) / l).cos();
            assert!((temp - want).abs() < 0.002 * 80.0, "{temp} vs {want} at x = {} mm", p[0] * 1e3);
        }
        let mean = 20.0 + 80.0 * centre * z.sin() / z;
        assert!((r.mean - mean).abs() < 0.002 * 80.0, "{} vs {mean}", r.mean);
    }

    #[test]
    fn a_block_turned_off_the_axes_loses_heat_through_its_true_area() {
        // a 40 x 20 x 10 mm aluminium block turned 30° about z: the cubes stair-step its slanted sides, (cos 30° + sin 30°)
        // = 1.37 times their area, but the air sees their true area. Making q = 1e5 W/m³ and losing it to air at 20 °C with
        // h = 20 W/(m² K) from all of its 2800 mm² (Bi tiny), it settles where the heat made leaves: T - 20 = q V / (h A),
        // V the cubes' volume
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let (triangles, face_of) = boxed([0.0; 3], [0.04, 0.02, 0.01]);
        let triangles = triangles.iter().map(|t| t.map(|p| [p[0] * c - p[1] * s, p[0] * s + p[1] * c, p[2]])).collect();
        let part = Part { triangles, face_of };
        let mut study = Study::new(aluminium());
        study.divisions = 40;
        study.cases[0].convection = vec![air(&[0, 1, 2, 3, 4, 5], 20.0, 20.0)];
        study.cases[0].generation = 1e5;
        let r = one(&part, &study);
        let volume = r.cubes as f64 * r.cube_size.powi(3);
        assert!((r.heat_made - 1e5 * volume).abs() < 1e-12);
        assert!((r.heat_air[0] + r.heat_made).abs() < 1e-9 * r.heat_made, "{:?} vs {}", r.heat_air, r.heat_made);
        let rise = 1e5 * volume / (20.0 * 2.8e-3);
        assert!(((r.mean - 20.0) - rise).abs() < 0.002 * rise, "{} K vs {rise} K", r.mean - 20.0);
        assert!(r.hottest - r.coldest < 0.01 * rise);
    }

    #[test]
    fn heat_put_in_through_faces_is_shared_by_their_true_area() {
        // two 20 x 10 x 10 mm aluminium blocks apart, the second turned 30° about z, each held at 20 °C on its end at x = 0:
        // 2 W in through both their other ends (100 mm² each) gives each block 1 W, though the turned end's stair steps have
        // (cos 30° + sin 30°) = 1.37 times as many squares. Listing a face twice changes nothing
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let (mut triangles, mut face_of) = boxed([0.0; 3], [0.02, 0.01, 0.01]);
        let (t2, f2) = boxed([0.0; 3], [0.02, 0.01, 0.01]);
        triangles.extend(t2.iter().map(|t| t.map(|p| [p[0] * c - p[1] * s, p[0] * s + p[1] * c + 0.03, p[2]])));
        face_of.extend(f2.iter().map(|f| f + 6));
        let part = Part { triangles, face_of };
        let mut study = Study::new(aluminium());
        study.divisions = 40;
        study.cases[0].temperatures = vec![held(&[0], 20.0), held(&[6], 20.0)];
        study.cases[0].heat = vec![HeatInput { faces: vec![1, 7, 7], power: 2.0 }];
        let r = one(&part, &study);
        assert!((r.heat_made - 2.0).abs() < 1e-12);
        assert!((r.heat_fixed[0] + 1.0).abs() < 1e-6 && (r.heat_fixed[1] + 1.0).abs() < 1e-6, "{:?}", r.heat_fixed);
    }

    #[test]
    fn an_insulated_part_warms_evenly_and_what_cannot_be_solved_is_named() {
        let (part, mut study) = block([0.1, 0.01, 0.01], steel(), 20);
        study.cases[0].generation = 1e6;
        // nothing takes the heat away: no steady state
        assert!(run(&part, &study, &mut |_, _| {}).unwrap_err().contains("nothing sets"));
        // over time it warms all through at q / ρ c = 1e6 / (7850 * 486) = 0.262 K/s
        study.transient = Some(Transient { start: 20.0, duration: 10.0, steps: 10 });
        let r = one(&part, &study);
        let rise = 1e6 * 10.0 / (7850.0 * 486.0);
        assert!((r.coldest - 20.0 - rise).abs() < 1e-9 && (r.hottest - 20.0 - rise).abs() < 1e-9, "{} {}", r.coldest, r.hottest);
        assert!((r.heat_made - 10.0).abs() < 1e-9 && (r.heat_stored - 10.0).abs() < 1e-6, "{}", r.heat_stored);
        // a piece apart from the held one, in the steady state
        let (mut tris, mut faces) = boxed([0.0, 0.0, 0.0], [0.1, 0.01, 0.01]);
        let (t2, f2) = boxed([0.0, 0.03, 0.0], [0.1, 0.04, 0.01]);
        tris.extend(t2);
        faces.extend(f2.iter().map(|f| f + 6));
        let mut apart = Study::new(steel());
        apart.cases[0].temperatures = vec![held(&[0], 50.0)];
        let e = run(&Part { triangles: tris, face_of: faces }, &apart, &mut |_, _| {}).unwrap_err();
        assert!(e.contains("a piece of the part has nothing setting"), "{e}");
        // no conductivity, no case, a face that is not there
        let mut bare = Study::new(Material::new("unknown", 200.0, 0.3, 250.0, 7850.0));
        bare.cases[0].temperatures = vec![held(&[0], 50.0)];
        assert!(run(&part, &bare, &mut |_, _| {}).unwrap_err().contains("conductivity"));
        let mut none = Study::new(steel());
        none.cases.clear();
        assert!(run(&part, &none, &mut |_, _| {}).unwrap_err().contains("no case"));
        let mut missing = Study::new(steel());
        missing.cases[0].temperatures = vec![held(&[0], 50.0)];
        missing.cases[0].convection = vec![air(&[9], 10.0, 20.0)];
        assert!(run(&part, &missing, &mut |_, _| {}).unwrap_err().contains("too small"));
    }

    #[test]
    fn temperatures_on_one_grid_are_read_anywhere_in_the_part() {
        // points 1 m apart, 3 x 2 x 2 of them, T = 10 x where the part is; the points at x = 2 are outside it
        let values = (0..12).map(|i| (i % 3 < 2).then_some(10.0 * (i % 3) as f64)).collect();
        let field = TemperatureField { origin: [0.0; 3], h: 1.0, n: [3, 2, 2], values };
        assert_eq!(field.at([0.5, 0.5, 0.5], 2.0), Some(5.0), "trilinear between the points");
        assert_eq!(field.at([1.0, 1.0, 0.0], 2.0), Some(10.0), "on a point");
        assert_eq!(field.at([1.5, 0.2, 0.7], 2.0), Some(10.0), "only the points that have a temperature");
        assert_eq!(field.at([2.5, 0.5, 0.5], 2.0), Some(10.0), "just outside: the nearest");
        assert_eq!(field.at([5.0, 0.5, 0.5], 2.0), None, "further out than the reach");
        assert_eq!(field.at([5.0, 0.5, 0.5], 4.5), Some(10.0), "within a longer reach");
        // (1, 1, 0) is 3.9 away, (0, 1, 0) 4.02, both three cells out
        assert_eq!(field.at([1.0, 4.9, 0.0], 4.0), Some(10.0), "the nearest of those at the same number of cells");
        assert_eq!(field.at([-3.6, 0.0, 0.0], 4.0), Some(0.0), "from beyond the grid's low end");
        assert_eq!(field.at([-30.0, 0.0, 0.0], 4.0), None, "far beyond it");
        assert!(field.check().is_ok());
        let flat = TemperatureField { h: 0.0, ..field.clone() };
        assert!(flat.check().unwrap_err().contains("not laid out"));
        let short = TemperatureField { values: vec![Some(1.0); 11], ..field.clone() };
        assert!(short.check().unwrap_err().contains("do not fill"));
        let nan = TemperatureField { values: vec![Some(f64::NAN); 12], ..field };
        assert!(nan.check().unwrap_err().contains("must be a number"));
    }
}
