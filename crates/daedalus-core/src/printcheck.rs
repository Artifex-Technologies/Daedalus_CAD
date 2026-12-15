//! Print check: what a 3D printer (one that lays down filament) will make of a model, before it goes to a slicer.
//!
//! The model is laid on the bed, its lowest point on it, as a slicer places it. Then:
//! - its size is held against the bed's, a printer's from [`BEDS`] or one typed in, turned a quarter if only that fits;
//! - its volume (from `props`) gives the mass and the length of filament it takes printed solid, in a material from
//!   [`FILAMENTS`] on 1.75 mm filament;
//! - overhangs are the faces looking down that lean out further than a chosen angle from upright (45 degrees to start: a face
//!   at 45 degrees prints without support, a flatter one sags), except those lying all over on the bed or on the top of
//!   another part (a group standing on another);
//! - thin walls are the faces where most of the material behind them is thinner than a chosen size: rays are cast inward from
//!   points spread over each face to where they come out again.
//!
//! The mesh is the model as it prints (`Scene::flatten`, which leaves out what is hidden): closed solids, one for each part,
//! with their faces pointing out. Parts are checked one by one, not joined: where two overlap, the overlap is counted in
//! both volumes, a face inside the other part counts as an overhang or a thin wall as it would on its own, and a wall made
//! of two parts side by side is measured part by part. Lengths are in metres, as everywhere in the model; densities in
//! kilograms per cubic metre.

use crate::halfedge::ray_triangle;
use crate::inspect::{cross, dot};
use crate::Mesh;

/// A printer's bed: what it is called in the list, and the room it builds in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bed {
    pub name: &'static str,
    /// Width (x), depth (y) and height (z), metres.
    pub size: [f64; 3],
}

/// Common beds, smallest first. The printer itself is not known here, so a size can be typed in too.
pub const BEDS: [Bed; 5] = [
    Bed { name: "180 × 180 × 180 mm (Prusa MINI, Bambu Lab A1 mini)", size: [0.18, 0.18, 0.18] },
    Bed { name: "220 × 220 × 250 mm (Creality Ender-3)", size: [0.22, 0.22, 0.25] },
    Bed { name: "250 × 210 × 220 mm (Prusa MK4)", size: [0.25, 0.21, 0.22] },
    Bed { name: "256 × 256 × 256 mm (Bambu Lab X1, P1, A1)", size: [0.256, 0.256, 0.256] },
    Bed { name: "300 × 300 × 400 mm (Creality CR-10)", size: [0.3, 0.3, 0.4] },
];

/// The bed chosen to start with.
pub const DEFAULT_BED: usize = 3;

/// A filament's material and its density (typical values).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filament {
    pub name: &'static str,
    /// Kilograms per cubic metre.
    pub density: f64,
}

pub const FILAMENTS: [Filament; 5] = [
    Filament { name: "PLA", density: 1240.0 },
    Filament { name: "PETG", density: 1270.0 },
    Filament { name: "ABS", density: 1040.0 },
    Filament { name: "ASA", density: 1070.0 },
    Filament { name: "TPU", density: 1210.0 },
];

/// The filament's diameter, metres.
pub const FILAMENT_DIAMETER: f64 = 0.00175;

/// Overhangs lean out further than this from upright to start with, degrees.
pub const DEFAULT_OVERHANG: f64 = 45.0;

/// Walls thinner than this are thin to start with, metres (two lines of a 0.4 mm nozzle).
pub const DEFAULT_WALL: f64 = 0.0008;

/// The thickest a thin wall can be chosen to be, metres: rays are cast no further.
pub const MAX_WALL: f64 = 0.005;

/// A face within this of the bed's height lies on it, metres: far below any layer.
const ON_BED: f64 = 1e-5;

/// The points rays are cast from: about this many over the whole model at most, and none closer together than
/// [`MIN_SPACING`] (metres).
const MAX_SAMPLES: f64 = 100_000.0;
const MIN_SPACING: f64 = 0.0005;

/// How the model sits on a bed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Fits,
    /// Only when turned a quarter on the bed.
    Turned,
    TooBig,
}

/// What printing the model solid takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Amount {
    /// Cubic metres.
    pub volume: f64,
    /// Kilograms.
    pub mass: f64,
    /// Metres of filament.
    pub filament: f64,
}

/// The model laid on the bed: the lowest corner of the box round its faces, and its size (width, depth, height). None when it
/// has no faces. Loose lines are not printed, so they do not count.
pub fn extent(mesh: &Mesh) -> Option<([f64; 3], [f64; 3])> {
    let mut corners = (0..mesh.faces.len()).flat_map(|f| mesh.loops(f)).flatten().map(|&v| mesh.positions[v as usize]);
    let first = corners.next()?;
    let (lo, hi) =
        corners.fold((first, first), |(lo, hi), p| (std::array::from_fn(|a| lo[a].min(p[a])), std::array::from_fn(|a| hi[a].max(p[a]))));
    Some((lo, std::array::from_fn(|a| hi[a] - lo[a])))
}

/// How a model of `size` (width, depth, height) sits on a bed of `bed`.
pub fn fit(size: [f64; 3], bed: [f64; 3]) -> Fit {
    // a hair over the bed's size is the bed's size (a model drawn to it, in millimetres, may come out a rounding over)
    let within = |a: f64, b: f64| a <= b * (1.0 + 1e-9);
    if !within(size[2], bed[2]) {
        Fit::TooBig
    } else if within(size[0], bed[0]) && within(size[1], bed[1]) {
        Fit::Fits
    } else if within(size[1], bed[0]) && within(size[0], bed[1]) {
        Fit::Turned
    } else {
        Fit::TooBig
    }
}

/// Metres of filament a solid of `volume` (cubic metres) takes.
pub fn filament_length(volume: f64) -> f64 {
    let r = FILAMENT_DIAMETER / 2.0;
    volume / (std::f64::consts::PI * r * r)
}

/// What printing the model solid takes in `filament`; None when it is not a closed solid (it has no volume then).
pub fn amount(mesh: &Mesh, filament: &Filament) -> Option<Amount> {
    let p = crate::props::mass_properties(mesh, filament.density)?;
    Some(Amount { volume: p.volume, mass: p.mass, filament: filament_length(p.volume) })
}

/// Which faces are held up all over: each one looking down whose every point lies on the bed or on a face of another part
/// looking up at it (the top of a group or component it stands on: the model is checked part by part, see
/// `Scene::flatten`). The rest are false.
pub fn resting(mesh: &Mesh) -> Vec<bool> {
    let normals: Vec<Option<[f64; 3]>> = (0..mesh.faces.len()).map(|f| normal(mesh, f)).collect();
    let mut out: Vec<bool> = normals.iter().map(|n| n.is_some_and(|n| n[2] < 0.0)).collect();
    let Some((lo, _)) = extent(mesh) else { return out };
    let s = Surface::new(mesh);
    for (k, tri) in s.tris.iter().enumerate() {
        let f = s.owner[k];
        let Some(n) = normals[f].filter(|_| out[f]) else { continue };
        out[f] = spread(tri, s.spacing)
            .into_iter()
            .all(|p| p[2] - lo[2] <= ON_BED || s.bvh.any_near(p, ON_BED, |j| s.owner[j] != f && under(&s.tris[j], p, n)));
    }
    out
}

/// Whether triangle `t` looks the other way from a face looking `n` and lies under point `p` of it, within [`ON_BED`].
fn under(t: &[[f64; 3]; 3], p: [f64; 3], n: [f64; 3]) -> bool {
    let c = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let l = length(c);
    if l <= 0.0 {
        return false;
    }
    let m = c.map(|x| x / l);
    // facing it, in its plane, and inside the triangle: no further outside any of its sides than the tolerance
    dot(m, n) < -1.0 + 1e-6
        && dot(sub(p, t[0]), m).abs() <= ON_BED
        && (0..3).all(|i| {
            let side = sub(t[(i + 1) % 3], t[i]);
            dot(sub(p, t[i]), cross(m, side)) >= -ON_BED * length(side)
        })
}

/// The faces that overhang: looking down and leaning out more than `angle` degrees from upright, and not held up all over
/// (`resting`, from [`resting`]).
pub fn overhangs(mesh: &Mesh, angle: f64, resting: &[bool]) -> Vec<usize> {
    // leaning out by `angle` from upright, a face's normal points down by the sine of it
    let limit = angle.to_radians().sin() + 1e-9;
    (0..mesh.faces.len())
        .filter(|&f| normal(mesh, f).is_some_and(|n| -n[2] > limit))
        .filter(|&f| !resting.get(f).copied().unwrap_or(false))
        .collect()
}

/// How thick the model is behind each face: the thickness that at least half the face has, or less (a face over a wall that
/// thins out to a sharp edge is mostly thick, and is not a thin wall). None where that is more than `reach`, and for a face
/// with no area.
pub fn wall_thickness(mesh: &Mesh, reach: f64) -> Vec<Option<f64>> {
    let s = Surface::new(mesh);
    let normals: Vec<Option<[f64; 3]>> = (0..mesh.faces.len()).map(|f| normal(mesh, f)).collect();
    // each face's samples: the thickness found (infinite past `reach`) and the share of the face it stands for
    let mut found: Vec<Vec<(f64, f64)>> = vec![Vec::new(); mesh.faces.len()];
    for (k, tri) in s.tris.iter().enumerate() {
        let f = s.owner[k];
        let Some(n) = normals[f] else { continue };
        let inward = n.map(|c| -c);
        let points = spread(tri, s.spacing);
        let weight = triangle_area(tri) / points.len() as f64;
        for p in points {
            let t = s.bvh.first_hit(&s.tris, p, inward, reach, |j| s.owner[j] == f).unwrap_or(f64::INFINITY);
            found[f].push((t, weight));
        }
    }
    found
        .into_iter()
        .map(|mut samples| {
            samples.sort_by(|a, b| a.0.total_cmp(&b.0));
            let half = samples.iter().map(|x| x.1).sum::<f64>() / 2.0;
            let mut so_far = 0.0;
            let t = samples.iter().find(|x| {
                so_far += x.1;
                so_far >= half
            })?;
            t.0.is_finite().then_some(t.0)
        })
        .collect()
}

/// The faces whose thickness (from [`wall_thickness`]) is less than `size`.
pub fn thin_walls(thickness: &[Option<f64>], size: f64) -> Vec<usize> {
    (0..thickness.len()).filter(|&f| thickness[f].is_some_and(|t| t < size)).collect()
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

/// Face `f`'s outward normal, of length 1 (Newell's, from its outline); None for a face with no area.
fn normal(mesh: &Mesh, f: usize) -> Option<[f64; 3]> {
    let ring = &mesh.faces[f];
    let mut n = [0.0f64; 3];
    for i in 0..ring.len() {
        let (p, q) = (mesh.positions[ring[i] as usize], mesh.positions[ring[(i + 1) % ring.len()] as usize]);
        n[0] += (p[1] - q[1]) * (p[2] + q[2]);
        n[1] += (p[2] - q[2]) * (p[0] + q[0]);
        n[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    let l = length(n);
    (l > 0.0 && l.is_finite()).then(|| n.map(|c| c / l))
}

fn triangle_area(t: &[[f64; 3]; 3]) -> f64 {
    length(cross(sub(t[1], t[0]), sub(t[2], t[0]))) / 2.0
}

/// Points spread over a triangle about `spacing` apart, in rows along its longest side; its middle when none falls inside (a
/// triangle smaller than the spacing).
fn spread(t: &[[f64; 3]; 3], spacing: f64) -> Vec<[f64; 3]> {
    let middle = [0, 1, 2].map(|a| (t[0][a] + t[1][a] + t[2][a]) / 3.0);
    // the longest side as the base: the corner opposite lies over it, so the rows' box holds little more than the triangle
    let side = |i: usize| length(sub(t[(i + 1) % 3], t[i]));
    let k = (0..3).max_by(|&i, &j| side(i).total_cmp(&side(j))).unwrap_or(0);
    let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
    let base = side(k);
    if base <= 0.0 {
        return vec![middle];
    }
    let u = sub(b, a).map(|x| x / base);
    let along = dot(sub(c, a), u);
    let up = sub(sub(c, a), u.map(|x| x * along));
    let height = length(up);
    if height <= 0.0 {
        return vec![middle];
    }
    let v = up.map(|x| x / height);
    // in the triangle's plane the corners are (0, 0), (base, 0) and (along, height)
    let (cols, rows) = ((base / spacing).ceil().max(1.0), (height / spacing).ceil().max(1.0));
    let mut out = Vec::new();
    for j in 0..rows as usize {
        let y = (j as f64 + 0.5) * height / rows;
        let (left, right) = (along * y / height, base + (along - base) * y / height);
        for i in 0..cols as usize {
            let x = (i as f64 + 0.5) * base / cols;
            if x > left && x < right {
                out.push([0, 1, 2].map(|d| a[d] + u[d] * x + v[d] * y));
            }
        }
    }
    if out.is_empty() {
        out.push(middle);
    }
    out
}

/// The faces as triangles, the face each is of, and a tree of boxes round them; with how far apart points spread over them are.
struct Surface {
    tris: Vec<[[f64; 3]; 3]>,
    owner: Vec<usize>,
    bvh: Bvh,
    spacing: f64,
}

impl Surface {
    fn new(mesh: &Mesh) -> Surface {
        let mut tris = Vec::new();
        let mut owner = Vec::new();
        for f in 0..mesh.faces.len() {
            for t in mesh.triangulate_face(f) {
                tris.push(t.map(|v| mesh.positions[v as usize]));
                owner.push(f);
            }
        }
        let area: f64 = tris.iter().map(triangle_area).sum();
        let bvh = Bvh::new(&tris);
        Surface { tris, owner, bvh, spacing: (area / MAX_SAMPLES).sqrt().max(MIN_SPACING) }
    }
}

/// Triangles in a tree of boxes (each box round the triangles under it), to find the first a ray meets without trying them
/// all.
struct Bvh {
    nodes: Vec<Node>,
    /// The triangles' numbers, each node's a run of them.
    order: Vec<usize>,
}

struct Node {
    lo: [f64; 3],
    hi: [f64; 3],
    /// Its run in `order`.
    from: usize,
    to: usize,
    /// Its two halves (none for a leaf).
    halves: Option<(usize, usize)>,
}

/// A leaf holds this many triangles at most.
const LEAF: usize = 4;

impl Bvh {
    fn new(tris: &[[[f64; 3]; 3]]) -> Bvh {
        let mut bvh = Bvh { nodes: Vec::new(), order: (0..tris.len()).collect() };
        if !tris.is_empty() {
            let middles: Vec<[f64; 3]> = tris.iter().map(|t| [0, 1, 2].map(|a| (t[0][a] + t[1][a] + t[2][a]) / 3.0)).collect();
            bvh.build(tris, &middles, 0, tris.len());
        }
        bvh
    }

    /// The node over triangles `order[from..to]`, its halves the two halves of them along the longest side of their middles'
    /// box.
    fn build(&mut self, tris: &[[[f64; 3]; 3]], middles: &[[f64; 3]], from: usize, to: usize) -> usize {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let (mut mlo, mut mhi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for &k in &self.order[from..to] {
            for p in tris[k] {
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
            }
            for a in 0..3 {
                mlo[a] = mlo[a].min(middles[k][a]);
                mhi[a] = mhi[a].max(middles[k][a]);
            }
        }
        // a hair larger, so a ray along a face's plane still meets its box
        let pad = 1e-9 * (1.0 + lo.iter().chain(&hi).fold(0.0f64, |m, c| m.max(c.abs())));
        let at = self.nodes.len();
        self.nodes.push(Node { lo: lo.map(|c| c - pad), hi: hi.map(|c| c + pad), from, to, halves: None });
        if to - from > LEAF {
            let axis = (0..3).max_by(|&a, &b| (mhi[a] - mlo[a]).total_cmp(&(mhi[b] - mlo[b]))).unwrap_or(0);
            let mid = (from + to) / 2;
            self.order[from..to].select_nth_unstable_by(mid - from, |&i, &j| middles[i][axis].total_cmp(&middles[j][axis]));
            let first = self.build(tris, middles, from, mid);
            let second = self.build(tris, middles, mid, to);
            self.nodes[at].halves = Some((first, second));
        }
        at
    }

    /// How far along the ray from `origin` in the (unit) direction `dir` the first triangle it meets is, within `reach`;
    /// triangles `skip` says are left out.
    fn first_hit(&self, tris: &[[[f64; 3]; 3]], origin: [f64; 3], dir: [f64; 3], reach: f64, skip: impl Fn(usize) -> bool) -> Option<f64> {
        let mut best: Option<f64> = None;
        let mut stack = if self.nodes.is_empty() { Vec::new() } else { vec![0] };
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if !meets(n, origin, dir, best.unwrap_or(reach)) {
                continue;
            }
            match n.halves {
                Some((a, b)) => stack.extend([a, b]),
                None => {
                    for &k in &self.order[n.from..n.to] {
                        if skip(k) {
                            continue;
                        }
                        if let Some(t) = ray_triangle(origin, dir, tris[k]) {
                            if t <= best.unwrap_or(reach) {
                                best = Some(t);
                            }
                        }
                    }
                }
            }
        }
        best
    }

    /// Whether `hit` says yes to a triangle whose box is within `tol` of point `p`.
    fn any_near(&self, p: [f64; 3], tol: f64, hit: impl Fn(usize) -> bool) -> bool {
        let mut stack = if self.nodes.is_empty() { Vec::new() } else { vec![0] };
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if (0..3).any(|a| p[a] < n.lo[a] - tol || p[a] > n.hi[a] + tol) {
                continue;
            }
            match n.halves {
                Some((a, b)) => stack.extend([a, b]),
                None => {
                    if self.order[n.from..n.to].iter().any(|&k| hit(k)) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Whether the ray from `origin` in `dir` passes through the node's box within `reach` (the slab test).
fn meets(n: &Node, origin: [f64; 3], dir: [f64; 3], reach: f64) -> bool {
    let (mut near, mut far) = (0.0f64, reach);
    for a in 0..3 {
        if dir[a] == 0.0 {
            if origin[a] < n.lo[a] || origin[a] > n.hi[a] {
                return false;
            }
            continue;
        }
        let (t0, t1) = ((n.lo[a] - origin[a]) / dir[a], (n.hi[a] - origin[a]) / dir[a]);
        near = near.max(t0.min(t1));
        far = far.min(t0.max(t1));
        if near > far {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: f64 = 0.001;

    /// An axis-aligned box from `lo` to `hi` (mm), faces out (`inward`: faces into it, a cavity), added to `m`. Faces: bottom,
    /// top, front (-y), back (+y), left (-x), right (+x).
    fn add_box(m: &mut Mesh, lo: [f64; 3], hi: [f64; 3], inward: bool) {
        let base = m.positions.len() as u32;
        for z in [lo[2], hi[2]] {
            for y in [lo[1], hi[1]] {
                for x in [lo[0], hi[0]] {
                    m.add_vertex([x * MM, y * MM, z * MM]);
                }
            }
        }
        for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            let mut ring: Vec<u32> = f.iter().map(|i| base + i).collect();
            if inward {
                ring.reverse();
            }
            m.add_face(ring);
        }
    }

    fn cuboid(lo: [f64; 3], hi: [f64; 3]) -> Mesh {
        let mut m = Mesh::new();
        add_box(&mut m, lo, hi, false);
        m
    }

    /// A profile in the x-z plane (mm) pushed `depth` mm along y: its two ends, then a side for each edge, faces out.
    fn prism(profile: &[[f64; 2]], depth: f64) -> Mesh {
        let mut m = Mesh::new();
        let n = profile.len() as u32;
        for y in [0.0, depth] {
            for p in profile {
                m.add_vertex([p[0] * MM, y * MM, p[1] * MM]);
            }
        }
        m.add_face((0..n).collect());
        m.add_face((0..n).rev().map(|i| i + n).collect());
        for i in 0..n {
            let j = (i + 1) % n;
            m.add_face(vec![i, i + n, j + n, j]);
        }
        if crate::inspect::signed_volume(&m) < 0.0 {
            m.faces.iter_mut().for_each(|f| f.reverse());
        }
        m
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// The faces of `m` that overhang past `angle`.
    fn hanging(m: &Mesh, angle: f64) -> Vec<usize> {
        overhangs(m, angle, &resting(m))
    }

    #[test]
    fn a_model_is_measured_as_it_lies_on_the_bed() {
        let mut m = cuboid([10.0, -5.0, 5.0], [30.0, 25.0, 25.0]);
        // a loose line is not printed: it does not make the model bigger
        let a = m.add_vertex([1.0, 1.0, -1.0]);
        let b = m.add_vertex([2.0, 2.0, 2.0]);
        m.lines.push([a, b]);
        let (lo, size) = extent(&m).unwrap();
        assert!(close(lo[2], 0.005, 1e-12), "the lowest point is the bed: {lo:?}");
        assert!(size.iter().zip([0.02, 0.03, 0.02]).all(|(a, b)| close(*a, b, 1e-12)), "{size:?}");
        assert_eq!(extent(&Mesh::new()), None);
    }

    #[test]
    fn a_model_fits_a_bed_as_it_is_turned_a_quarter_or_not_at_all() {
        let bed = [0.25, 0.21, 0.22];
        assert_eq!(fit([0.2, 0.2, 0.2], bed), Fit::Fits);
        assert_eq!(fit([0.25, 0.21, 0.22], bed), Fit::Fits, "the bed's own size fits");
        assert_eq!(fit([0.2, 0.24, 0.1], bed), Fit::Turned, "too deep, but turned it is wide enough");
        assert_eq!(fit([0.2, 0.2, 0.23], bed), Fit::TooBig, "too tall");
        assert_eq!(fit([0.26, 0.26, 0.1], bed), Fit::TooBig);
    }

    #[test]
    fn a_solid_takes_its_volume_in_filament_and_its_mass_at_the_material_s_density() {
        // a 10 mm cube: 1 cm³; PLA at 1.24 g/cm³; 1.75 mm filament takes 1 cm³ in 415.75 mm
        let cube = cuboid([0.0; 3], [10.0; 3]);
        let pla = FILAMENTS.iter().find(|f| f.name == "PLA").unwrap();
        let a = amount(&cube, pla).unwrap();
        assert!(close(a.volume, 1e-6, 1e-15), "{}", a.volume);
        assert!(close(a.mass, 0.00124, 1e-12), "{}", a.mass);
        assert!(close(a.filament, 0.415_752, 1e-6), "{}", a.filament);
        assert!(close(filament_length(2e-6), 2.0 * a.filament, 1e-12));
        // TPU weighs less for the same volume
        let tpu = FILAMENTS.iter().find(|f| f.name == "TPU").unwrap();
        assert!(amount(&cube, tpu).unwrap().mass < a.mass);
        // an open box has no volume
        let mut open = cube.clone();
        open.faces.pop();
        assert_eq!(amount(&open, pla), None);
    }

    #[test]
    fn a_face_looking_down_overhangs_unless_it_lies_on_the_bed() {
        // one box on the bed and one floating above it
        let mut m = cuboid([0.0; 3], [10.0; 3]);
        add_box(&mut m, [20.0, 0.0, 20.0], [30.0, 10.0, 30.0], false);
        assert_eq!(hanging(&m, 45.0), vec![6], "the floating box's bottom only");
        // with the floating box alone, it lies on the bed: nothing overhangs
        assert!(hanging(&cuboid([20.0, 0.0, 20.0], [30.0, 10.0, 30.0]), 45.0).is_empty());
    }

    #[test]
    fn a_part_standing_on_another_overhangs_only_where_it_reaches_past_it() {
        // a 10 mm box on a 20 x 20 mm base, two parts (two groups, as the model is checked): it stands on the base's top
        let mut m = cuboid([0.0; 3], [20.0, 20.0, 10.0]);
        add_box(&mut m, [5.0, 5.0, 10.0], [15.0, 15.0, 20.0], false);
        assert!(resting(&m)[6], "the box's bottom");
        assert!(hanging(&m, DEFAULT_OVERHANG).is_empty());
        // on a base just as big, edge to edge
        let mut m = cuboid([0.0; 3], [20.0, 20.0, 10.0]);
        add_box(&mut m, [0.0, 0.0, 10.0], [20.0, 20.0, 20.0], false);
        assert!(hanging(&m, DEFAULT_OVERHANG).is_empty());
        // reaching out past the base: its bottom overhangs, as it would were the two one part
        let mut m = cuboid([0.0; 3], [10.0, 10.0, 10.0]);
        add_box(&mut m, [-5.0, 0.0, 10.0], [15.0, 10.0, 20.0], false);
        assert_eq!(hanging(&m, DEFAULT_OVERHANG), vec![6]);
        // a hair above the base, not on it: it overhangs
        let mut m = cuboid([0.0; 3], [20.0, 20.0, 10.0]);
        add_box(&mut m, [5.0, 5.0, 10.1], [15.0, 15.0, 20.0], false);
        assert_eq!(hanging(&m, DEFAULT_OVERHANG), vec![6]);
    }

    #[test]
    fn a_face_overhangs_when_it_leans_out_further_than_the_angle() {
        // a block whose right side leans out over the bed: 10 mm tall, its top `lean` degrees past the foot
        let leaning = |lean: f64| {
            let out = 10.0 * lean.to_radians().tan();
            prism(&[[0.0, 0.0], [10.0, 0.0], [10.0 + out, 10.0], [0.0, 10.0]], 10.0)
        };
        // the leaning side is the face on the profile's edge from (10, 0): face 3
        let steep = leaning(60.0);
        assert_eq!(hanging(&steep, 45.0), vec![3], "60 degrees out is past 45");
        let mild = leaning(30.0);
        assert!(hanging(&mild, 45.0).is_empty(), "30 degrees out prints");
        assert_eq!(hanging(&mild, 20.0), vec![3], "unless the angle chosen is smaller");
        // a face at exactly the angle prints
        assert!(hanging(&leaning(45.0), 45.0).is_empty());
    }

    #[test]
    fn a_thin_plate_s_top_and_bottom_are_thin_walls() {
        // 20 x 20 mm, half a millimetre thick
        let plate = cuboid([0.0; 3], [20.0, 20.0, 0.5]);
        let t = wall_thickness(&plate, MAX_WALL);
        for f in [0, 1] {
            assert!(t[f].is_some_and(|t| close(t, 0.0005, 1e-9)), "face {f}: {:?}", t[f]);
        }
        // across the plate it is 20 mm: further than the rays reach
        assert!(t[2..].iter().all(Option::is_none), "{t:?}");
        assert_eq!(thin_walls(&t, DEFAULT_WALL), vec![0, 1]);
        assert!(thin_walls(&t, 0.0004).is_empty(), "thicker than 0.4 mm");
    }

    #[test]
    fn a_finely_meshed_plate_s_thin_walls_are_found_as_a_plain_one_s_are() {
        // 1 x 1 mm, half a millimetre thick, its top and bottom each 40 x 40 squares of 0.025 mm (triangles of 0.0003 mm², as
        // a scan or a finely meshed figure has), its sides one face each
        let n = 40u32;
        let mut m = Mesh::new();
        for z in [0.0, 0.5] {
            for j in 0..=n {
                for i in 0..=n {
                    m.add_vertex([i as f64 / n as f64 * MM, j as f64 / n as f64 * MM, z * MM]);
                }
            }
        }
        let at = |z: u32, i: u32, j: u32| z * (n + 1) * (n + 1) + j * (n + 1) + i;
        for j in 0..n {
            for i in 0..n {
                m.add_face(vec![at(0, i, j), at(0, i, j + 1), at(0, i + 1, j + 1), at(0, i + 1, j)]);
                m.add_face(vec![at(1, i, j), at(1, i + 1, j), at(1, i + 1, j + 1), at(1, i, j + 1)]);
            }
        }
        m.add_face(vec![at(0, 0, 0), at(0, n, 0), at(1, n, 0), at(1, 0, 0)]);
        m.add_face(vec![at(0, n, 0), at(0, n, n), at(1, n, n), at(1, n, 0)]);
        m.add_face(vec![at(0, 0, n), at(1, 0, n), at(1, n, n), at(0, n, n)]);
        m.add_face(vec![at(0, 0, 0), at(1, 0, 0), at(1, 0, n), at(0, 0, n)]);
        let t = wall_thickness(&m, MAX_WALL);
        let grid = 2 * (n * n) as usize;
        let off: Vec<usize> = (0..grid).filter(|&f| !t[f].is_some_and(|t| close(t, 0.0005, 1e-9))).collect();
        assert!(
            off.is_empty(),
            "{} of {grid} faces not half a millimetre: {:?}",
            off.len(),
            off.iter().map(|&f| t[f]).take(4).collect::<Vec<_>>()
        );
        assert_eq!(thin_walls(&t, DEFAULT_WALL), (0..grid).collect::<Vec<_>>(), "the top and bottom, not the sides");
    }

    #[test]
    fn a_hollow_box_with_thin_walls_is_thin_all_round() {
        // a 20 mm box, hollow, its walls 0.6 mm thick: every face, outside and in, is thin
        let mut m = cuboid([0.0; 3], [20.0; 3]);
        add_box(&mut m, [0.6; 3], [19.4; 3], true);
        let t = wall_thickness(&m, MAX_WALL);
        assert!(t.iter().all(|t| t.is_some_and(|t| close(t, 0.0006, 1e-9))), "{t:?}");
        assert_eq!(thin_walls(&t, DEFAULT_WALL), (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn a_solid_block_has_no_thin_walls() {
        let t = wall_thickness(&cuboid([0.0; 3], [20.0, 20.0, 10.0]), MAX_WALL);
        assert!(thin_walls(&t, DEFAULT_WALL).is_empty(), "{t:?}");
        // 3 mm thick: measured, and thin only for a size above it
        let t = wall_thickness(&cuboid([0.0; 3], [20.0, 20.0, 3.0]), MAX_WALL);
        assert!(t[0].is_some_and(|t| close(t, 0.003, 1e-9)), "{:?}", t[0]);
        assert!(thin_walls(&t, DEFAULT_WALL).is_empty());
        assert_eq!(thin_walls(&t, 0.004), vec![0, 1]);
    }

    #[test]
    fn the_tip_of_a_sharp_edge_is_not_a_thin_wall() {
        // a wedge 20 mm long rising to 10 mm: thin only near its point
        let wedge = prism(&[[0.0, 0.0], [20.0, 0.0], [0.0, 10.0]], 10.0);
        let t = wall_thickness(&wedge, MAX_WALL);
        assert!(thin_walls(&t, DEFAULT_WALL).is_empty(), "{t:?}");
    }
}
