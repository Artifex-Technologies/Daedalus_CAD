//! Shell elements for flat sheets and thin plates.
//!
//! A part that is a flat plate (two parallel flat faces a small distance apart, every other face square to them, so the same
//! outline all through) is not filled with cubes: a layer of cubes across a thin wall would be too stiff or too few. It is
//! made of flat rectangular shell elements on its mid-surface instead, the plate's thickness a number of the element. Each
//! element carries membrane action (a 4-node plane-stress square with Wilson's incompatible modes, so a bent-in-plane strip is
//! not too stiff) and plate bending with transverse shear (a 4-node Mindlin-Reissner element, shear strains interpolated from
//! the middles of its sides, MITC4 of Bathe and Dvorkin, so a thin plate does not lock), six degrees of freedom to a node
//! (the turn about the plate's normal held by a small stiffness only). K u = f is solved by a banded Cholesky factorisation,
//! one factor for all the load cases.
//!
//! Supports and loads on the plate's edge faces (the faces square to its surface) take the nodes along that edge: a support
//! there clamps them. A support on a top or bottom face holds the plate's normal movement under it; a load on one spreads
//! over the nodes under it. A load's force acts at the mid-surface (the small turning moment of a force on an edge face about
//! the mid-surface is left out), and the transverse shear stress is not part of the von Mises stress reported (a thin plate's
//! is small). The stress reported is the one on the top or bottom surface, the larger of the two.
//!
//! Edges of holes and outlines are stair-stepped to the element size, as the cubes' are.

use crate::voxel::{bounds, mesh_volume};
use crate::{distance_to_triangle, LoadCase, Material, Part, Report, Study, SurfaceQuad};

type V3 = [f64; 3];

/// Shear correction of a plate in bending.
const KAPPA: f64 = 5.0 / 6.0;
/// A plate is at most this fraction of its longest side thick (a 2 mm sheet to 20 mm), and of its shorter side.
const THIN: f64 = 0.1;
const WIDER: f64 = 0.25;
/// The most numbers a banded factor may hold (8 bytes each, so about 480 MB).
const MAX_BAND: usize = 60_000_000;

/// A flat plate found in a part: which way its thickness runs, where its mid-surface is, how thick, and the outline.
#[derive(Clone, Debug)]
pub struct Plate {
    /// The axis the thickness runs along (0, 1, 2); the plate's x and y are the next two, in order (so x, y, normal are
    /// right-handed).
    pub axis: usize,
    pub thickness: f64,
    /// The mid-surface's height on `axis`.
    pub mid: f64,
    /// The plate's corner (lowest x and y) and its size in its own x and y.
    pub origin: [f64; 2],
    pub size: [f64; 2],
    /// Triangles of the top and bottom faces in the plate's own x, y: (corners, model face).
    top: Vec<([[f64; 2]; 3], usize)>,
    bottom: Vec<([[f64; 2]; 3], usize)>,
}

fn point_in(t: &[[f64; 2]; 3], p: [f64; 2]) -> bool {
    let s = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let (d1, d2, d3) = (s(t[0], t[1]), s(t[1], t[2]), s(t[2], t[0]));
    let e = 1e-12 * (d1.abs() + d2.abs() + d3.abs());
    !((d1 < -e || d2 < -e || d3 < -e) && (d1 > e || d2 > e || d3 > e))
}

/// The plate a part is, if it is one: a thin prism, flat on top and bottom, its sides square to them, the same outline all the
/// way through.
pub fn plate(part: &Part) -> Option<Plate> {
    if part.triangles.is_empty() || part.triangles.len() != part.face_of.len() {
        return None;
    }
    let inward = mesh_volume(&part.triangles) < 0.0;
    let (lo, hi) = bounds(&part.triangles);
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let axis = (0..3).min_by(|&a, &b| size[a].total_cmp(&size[b]))?;
    let thickness = size[axis];
    let longest = size.iter().copied().fold(0.0, f64::max);
    // thin against its length, and against its width (a square bar is a solid)
    let width = (0..3).filter(|&a| a != axis).map(|a| size[a]).fold(f64::INFINITY, f64::min);
    if !(thickness > 0.0 && thickness <= THIN * longest && thickness <= WIDER * width) {
        return None;
    }
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    let tol = 1e-6 * thickness;
    for (t, &face) in part.triangles.iter().zip(&part.face_of) {
        let n = crate::cross(crate::sub(t[1], t[0]), crate::sub(t[2], t[0]));
        let l = crate::len(n);
        if l == 0.0 {
            continue;
        }
        let along = n[axis] / l * if inward { -1.0 } else { 1.0 };
        let flat = |z: f64| t.iter().all(|p| (p[axis] - z).abs() <= tol);
        let xy = [0, 1, 2].map(|k| [t[k][(axis + 1) % 3], t[k][(axis + 2) % 3]]);
        if along > 1.0 - 1e-9 && flat(hi[axis]) {
            top.push((xy, face));
        } else if along < -1.0 + 1e-9 && flat(lo[axis]) {
            bottom.push((xy, face));
        } else if (along * l).abs() > 1e-9 * l {
            // neither a top, a bottom nor a side square to them: a bend, a step or a slope
            return None;
        }
    }
    if top.is_empty() || bottom.is_empty() {
        return None;
    }
    // the same outline top and bottom: equal areas, and the volume is that outline's area times the thickness
    let area = |tris: &[([[f64; 2]; 3], usize)]| {
        tris.iter()
            .map(|(t, _)| ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs() / 2.0)
            .sum::<f64>()
    };
    let (a_top, a_bottom) = (area(&top), area(&bottom));
    let volume = mesh_volume(&part.triangles).abs();
    if (a_top - a_bottom).abs() > 1e-6 * a_top || (volume - a_top * thickness).abs() > 1e-6 * volume {
        return None;
    }
    Some(Plate {
        axis,
        thickness,
        mid: (lo[axis] + hi[axis]) / 2.0,
        origin: [lo[(axis + 1) % 3], lo[(axis + 2) % 3]],
        size: [size[(axis + 1) % 3], size[(axis + 2) % 3]],
        top,
        bottom,
    })
}

/// The 24x24 stiffness of one rectangular element (`hx` by `hy`, thickness `t`), its dofs per corner (counter-clockwise from
/// the lowest corner) u, v, w, turn about x, turn about y, turn about z; and, for stresses, what turns the corner dofs into
/// the incompatible modes' amounts.
struct Element {
    ke: [[f64; 24]; 24],
    /// The modes' amounts from the element's 8 membrane displacements: alpha = modes * u_membrane.
    modes: [[f64; 8]; 4],
    hx: f64,
    hy: f64,
}

const CORNER: [[f64; 2]; 4] = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];

/// Shape functions' derivatives with respect to x and y, and the values, at (xi, eta).
fn shape(hx: f64, hy: f64, xi: f64, eta: f64) -> ([f64; 4], [f64; 4], [f64; 4]) {
    let (mut n, mut dx, mut dy) = ([0.0; 4], [0.0; 4], [0.0; 4]);
    for (i, c) in CORNER.iter().enumerate() {
        n[i] = 0.25 * (1.0 + c[0] * xi) * (1.0 + c[1] * eta);
        dx[i] = 0.25 * c[0] * (1.0 + c[1] * eta) * 2.0 / hx;
        dy[i] = 0.25 * c[1] * (1.0 + c[0] * xi) * 2.0 / hy;
    }
    (n, dx, dy)
}

/// The membrane strain rows (3 x 8: eps_x, eps_y, gamma_xy) of the corner displacements, and of the 4 incompatible modes, at a
/// point.
fn membrane_b(hx: f64, hy: f64, xi: f64, eta: f64) -> ([[f64; 8]; 3], [[f64; 4]; 3]) {
    let (_, dx, dy) = shape(hx, hy, xi, eta);
    let mut b = [[0.0; 8]; 3];
    for i in 0..4 {
        b[0][2 * i] = dx[i];
        b[1][2 * i + 1] = dy[i];
        b[2][2 * i] = dy[i];
        b[2][2 * i + 1] = dx[i];
    }
    // modes 1 - xi^2 and 1 - eta^2 on u and on v
    let (px, qy) = (-4.0 * xi / hx, -4.0 * eta / hy);
    let g = [[px, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, qy], [0.0, qy, px, 0.0]];
    (b, g)
}

/// The bending rows (3 x 12: kappa_x, kappa_y, kappa_xy of w, turn x, turn y of each corner) at a point.
fn bending_b(hx: f64, hy: f64, xi: f64, eta: f64) -> [[f64; 12]; 3] {
    let (_, dx, dy) = shape(hx, hy, xi, eta);
    let mut b = [[0.0; 12]; 3];
    for i in 0..4 {
        b[0][3 * i + 2] = dx[i];
        b[1][3 * i + 1] = -dy[i];
        b[2][3 * i + 1] = -dx[i];
        b[2][3 * i + 2] = dy[i];
    }
    b
}

/// The transverse shear rows (2 x 12: gamma_xz, gamma_yz) at a point, interpolated from the middles of the sides (MITC4).
fn shear_b(hx: f64, hy: f64, xi: f64, eta: f64) -> [[f64; 12]; 2] {
    let direct = |xi: f64, eta: f64| {
        let (n, dx, dy) = shape(hx, hy, xi, eta);
        let mut b = [[0.0; 12]; 2];
        for i in 0..4 {
            b[0][3 * i] = dx[i];
            b[0][3 * i + 2] = n[i];
            b[1][3 * i] = dy[i];
            b[1][3 * i + 1] = -n[i];
        }
        b
    };
    let (a, c, d, bb) = (direct(0.0, 1.0), direct(0.0, -1.0), direct(1.0, 0.0), direct(-1.0, 0.0));
    let mut b = [[0.0; 12]; 2];
    for k in 0..12 {
        b[0][k] = 0.5 * (1.0 + eta) * a[0][k] + 0.5 * (1.0 - eta) * c[0][k];
        b[1][k] = 0.5 * (1.0 + xi) * d[1][k] + 0.5 * (1.0 - xi) * bb[1][k];
    }
    b
}

/// Inverse of a 4x4 matrix (the incompatible modes' own stiffness), Gauss-Jordan.
fn invert4(m: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut a = m;
    let mut inv = [[0.0; 4]; 4];
    for (i, row) in inv.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for c in 0..4 {
        let p = (c..4).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs())).unwrap_or(c);
        a.swap(c, p);
        inv.swap(c, p);
        let d = a[c][c];
        for k in 0..4 {
            a[c][k] /= d;
            inv[c][k] /= d;
        }
        for r in 0..4 {
            if r != c {
                let f = a[r][c];
                for k in 0..4 {
                    a[r][k] -= f * a[c][k];
                    inv[r][k] -= f * inv[c][k];
                }
            }
        }
    }
    inv
}

impl Element {
    fn new(m: &Material, t: f64, hx: f64, hy: f64) -> Element {
        let (e, nu) = (m.youngs_modulus, m.poissons_ratio);
        let g = e / (2.0 * (1.0 + nu));
        let dm = {
            let c = e * t / (1.0 - nu * nu);
            [[c, c * nu, 0.0], [c * nu, c, 0.0], [0.0, 0.0, c * (1.0 - nu) / 2.0]]
        };
        let db = {
            let c = e * t.powi(3) / (12.0 * (1.0 - nu * nu));
            [[c, c * nu, 0.0], [c * nu, c, 0.0], [0.0, 0.0, c * (1.0 - nu) / 2.0]]
        };
        let ds = KAPPA * g * t;
        let q = 1.0 / 3f64.sqrt();
        let area_weight = hx * hy / 4.0;
        let (mut kuu, mut kua, mut kaa) = ([[0.0; 8]; 8], [[0.0; 4]; 8], [[0.0; 4]; 4]);
        let (mut kb, mut ks) = ([[0.0; 12]; 12], [[0.0; 12]; 12]);
        for &(xi, eta) in &[(-q, -q), (q, -q), (q, q), (-q, q)] {
            let (b, g) = membrane_b(hx, hy, xi, eta);
            let db_m: Vec<[f64; 8]> = (0..3).map(|r| std::array::from_fn(|k| (0..3).map(|s| dm[r][s] * b[s][k]).sum())).collect();
            let dg: Vec<[f64; 4]> = (0..3).map(|r| std::array::from_fn(|k| (0..3).map(|s| dm[r][s] * g[s][k]).sum())).collect();
            for i in 0..8 {
                for j in 0..8 {
                    kuu[i][j] += area_weight * (0..3).map(|r| b[r][i] * db_m[r][j]).sum::<f64>();
                }
                for j in 0..4 {
                    kua[i][j] += area_weight * (0..3).map(|r| b[r][i] * dg[r][j]).sum::<f64>();
                }
            }
            for i in 0..4 {
                for j in 0..4 {
                    kaa[i][j] += area_weight * (0..3).map(|r| g[r][i] * dg[r][j]).sum::<f64>();
                }
            }
            let bb = bending_b(hx, hy, xi, eta);
            for i in 0..12 {
                for j in 0..12 {
                    kb[i][j] += area_weight * (0..3).map(|r| (0..3).map(|s| bb[r][i] * db[r][s] * bb[s][j]).sum::<f64>()).sum::<f64>();
                }
            }
            let bs = shear_b(hx, hy, xi, eta);
            for i in 0..12 {
                for j in 0..12 {
                    ks[i][j] += area_weight * ds * (bs[0][i] * bs[0][j] + bs[1][i] * bs[1][j]);
                }
            }
        }
        // the modes condensed out: K = Kuu - Kua Kaa^-1 Kau
        let inv = invert4(kaa);
        let mut modes = [[0.0; 8]; 4];
        for (i, row) in modes.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = -(0..4).map(|k| inv[i][k] * kua[j][k]).sum::<f64>();
            }
        }
        let mut ke = [[0.0; 24]; 24];
        // the dofs of corner c: membrane (6c, 6c+1), plate (6c+2, 6c+3, 6c+4), turn about the normal 6c+5
        let mem = |i: usize| 6 * (i / 2) + i % 2;
        let pla = |i: usize| 6 * (i / 3) + 2 + i % 3;
        for i in 0..8 {
            for j in 0..8 {
                let condensed = kuu[i][j] + (0..4).map(|k| kua[i][k] * modes[k][j]).sum::<f64>();
                ke[mem(i)][mem(j)] += condensed;
            }
        }
        for i in 0..12 {
            for j in 0..12 {
                ke[pla(i)][pla(j)] += kb[i][j] + ks[i][j];
            }
        }
        // a small stiffness for the turn about the normal, which nothing else holds: it is no part of the answer
        let drill = 1e-4 * e * t * hx * hy / 4.0;
        for c in 0..4 {
            ke[6 * c + 5][6 * c + 5] += drill;
        }
        Element { ke, modes, hx, hy }
    }

    /// Membrane strain, curvature and so the stress (plane stress, at distance `z` from the mid-surface) at corner `c` of an
    /// element whose dofs are `u`.
    fn corner_stress(&self, m: &Material, c: usize, u: &[f64; 24], z: f64) -> [f64; 3] {
        let (e, nu) = (m.youngs_modulus, m.poissons_ratio);
        let (xi, eta) = (CORNER[c][0], CORNER[c][1]);
        let um: [f64; 8] = std::array::from_fn(|i| u[6 * (i / 2) + i % 2]);
        let ub: [f64; 12] = std::array::from_fn(|i| u[6 * (i / 3) + 2 + i % 3]);
        let alpha: [f64; 4] = std::array::from_fn(|k| (0..8).map(|j| self.modes[k][j] * um[j]).sum());
        let (b, g) = membrane_b(self.hx, self.hy, xi, eta);
        let bb = bending_b(self.hx, self.hy, xi, eta);
        let eps: [f64; 3] = std::array::from_fn(|r| {
            (0..8).map(|j| b[r][j] * um[j]).sum::<f64>()
                + (0..4).map(|k| g[r][k] * alpha[k]).sum::<f64>()
                + z * (0..12).map(|j| bb[r][j] * ub[j]).sum::<f64>()
        });
        let c = e / (1.0 - nu * nu);
        [c * (eps[0] + nu * eps[1]), c * (nu * eps[0] + eps[1]), c * (1.0 - nu) / 2.0 * eps[2]]
    }
}

fn von_mises(s: [f64; 3]) -> f64 {
    (s[0] * s[0] - s[0] * s[1] + s[1] * s[1] + 3.0 * s[2] * s[2]).max(0.0).sqrt()
}

/// A symmetric positive definite matrix in band storage, factored in place (Cholesky).
struct Band {
    n: usize,
    /// Half bandwidth: entries (i, j) with i - b <= j <= i.
    b: usize,
    /// Row i holds (i, i - b ..= i) at `i * (b + 1) + (j + b - i)`.
    a: Vec<f64>,
}

impl Band {
    fn at(&self, i: usize, j: usize) -> usize {
        i * (self.b + 1) + (j + self.b - i)
    }

    fn add(&mut self, i: usize, j: usize, v: f64) {
        if j <= i {
            let k = self.at(i, j);
            self.a[k] += v;
        }
    }

    /// Factors K = L L^T; false when a pivot is not positive (the plate is not held).
    fn factor(&mut self) -> bool {
        let (n, b) = (self.n, self.b);
        for i in 0..n {
            let j0 = i.saturating_sub(b);
            for j in j0..=i {
                let k0 = i.saturating_sub(b).max(j.saturating_sub(b));
                let mut s = self.a[self.at(i, j)];
                let original = s;
                for k in k0..j {
                    s -= self.a[self.at(i, k)] * self.a[self.at(j, k)];
                }
                if i == j {
                    // a pivot that rounding alone left over: the plate can move without straining
                    if s.is_nan() || s <= 1e-12 * original {
                        return false;
                    }
                    let k = self.at(i, i);
                    self.a[k] = s.sqrt();
                } else {
                    let d = self.a[self.at(j, j)];
                    let k = self.at(i, j);
                    self.a[k] = s / d;
                }
            }
        }
        true
    }

    fn solve(&self, f: &[f64]) -> Vec<f64> {
        let (n, b) = (self.n, self.b);
        let mut x = f.to_vec();
        for i in 0..n {
            let mut s = x[i];
            for k in i.saturating_sub(b)..i {
                s -= self.a[self.at(i, k)] * x[k];
            }
            x[i] = s / self.a[self.at(i, i)];
        }
        for i in (0..n).rev() {
            let s = x[i] / self.a[self.at(i, i)];
            x[i] = s;
            for k in i.saturating_sub(b)..i {
                x[k] -= self.a[self.at(i, k)] * s;
            }
        }
        x
    }
}

/// The shell model of a plate: the grid of elements and the nodes they touch.
struct PlateMesh {
    nx: usize,
    ny: usize,
    hx: f64,
    hy: f64,
    /// Whether cell (i, j) is part of the plate (index i * ny + j).
    cell: Vec<bool>,
    /// Node (i, j) -> its number among the nodes in use, or NONE (index i * (ny + 1) + j).
    node: Vec<usize>,
    nodes: Vec<[usize; 2]>,
}

const NONE: usize = usize::MAX;

impl PlateMesh {
    fn cell(&self, i: usize, j: usize) -> usize {
        i * self.ny + j
    }

    fn node_of(&self, i: usize, j: usize) -> usize {
        self.node[i * (self.ny + 1) + j]
    }

    /// The node numbers at the corners of cell (i, j), counter-clockwise from the lowest.
    fn corners(&self, i: usize, j: usize) -> [usize; 4] {
        [self.node_of(i, j), self.node_of(i + 1, j), self.node_of(i + 1, j + 1), self.node_of(i, j + 1)]
    }

    fn cells(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (0..self.nx).flat_map(move |i| (0..self.ny).map(move |j| (i, j))).filter(|&(i, j)| self.cell[self.cell(i, j)])
    }

    /// A node's place on the plate, in its own x, y.
    fn position(&self, plate: &Plate, n: usize) -> [f64; 2] {
        let [i, j] = self.nodes[n];
        [plate.origin[0] + i as f64 * self.hx, plate.origin[1] + j as f64 * self.hy]
    }
}

/// Elements along the longest side when the study leaves it to the solver.
const AUTO_ELEMENTS: usize = 100;

fn mesh_plate(plate: &Plate, divisions: usize) -> Result<PlateMesh, String> {
    let longest = plate.size[0].max(plate.size[1]);
    let d = if divisions == 0 { AUTO_ELEMENTS } else { divisions.clamp(4, 400) };
    let h = longest / d as f64;
    let nx = ((plate.size[0] / h).round() as usize).max(1);
    let ny = ((plate.size[1] / h).round() as usize).max(1);
    let (hx, hy) = (plate.size[0] / nx as f64, plate.size[1] / ny as f64);
    let mut cell = vec![false; nx * ny];
    for i in 0..nx {
        for j in 0..ny {
            let c = [plate.origin[0] + (i as f64 + 0.5) * hx, plate.origin[1] + (j as f64 + 0.5) * hy];
            cell[i * ny + j] = plate.top.iter().any(|(t, _)| point_in(t, c));
        }
    }
    let mut node = vec![NONE; (nx + 1) * (ny + 1)];
    let mut nodes = Vec::new();
    // numbered so that connected nodes are near each other in the number: along the shorter side first
    let order: Vec<(usize, usize)> = if nx <= ny {
        (0..=ny).flat_map(|j| (0..=nx).map(move |i| (i, j))).collect()
    } else {
        (0..=nx).flat_map(|i| (0..=ny).map(move |j| (i, j))).collect()
    };
    let used = |i: usize, j: usize| {
        [(i.wrapping_sub(1), j.wrapping_sub(1)), (i, j.wrapping_sub(1)), (i.wrapping_sub(1), j), (i, j)]
            .iter()
            .any(|&(a, b)| a < nx && b < ny && cell[a * ny + b])
    };
    for (i, j) in order {
        if used(i, j) {
            node[i * (ny + 1) + j] = nodes.len();
            nodes.push([i, j]);
        }
    }
    if nodes.is_empty() {
        return Err("the plate is too thin for this many elements: raise the number of elements".into());
    }
    Ok(PlateMesh { nx, ny, hx, hy, cell, node, nodes })
}

/// Nodes a face of the part takes, with each node's share of it (summing to 1), or none.
fn face_nodes(plate: &Plate, mesh: &PlateMesh, part: &Part, face: &[usize]) -> Vec<(usize, f64)> {
    let mut weight = vec![0.0; mesh.nodes.len()];
    let tol = 0.75 * mesh.hx.min(mesh.hy);
    // a top or bottom face: the cells whose centre is under it, a quarter of each cell to each corner
    for (i, j) in mesh.cells() {
        let c = [plate.origin[0] + (i as f64 + 0.5) * mesh.hx, plate.origin[1] + (j as f64 + 0.5) * mesh.hy];
        let under = plate.top.iter().chain(&plate.bottom).any(|(t, f)| face.contains(f) && point_in(t, c));
        if under {
            for n in mesh.corners(i, j) {
                weight[n] += mesh.hx * mesh.hy / 4.0;
            }
        }
    }
    // a side face: the nodes along it, half the area of each element side along it (its length by the plate's thickness) to
    // each end, so a load on a top face and a side face together is shared by their areas
    let sides: Vec<&[[f64; 3]; 3]> = part
        .triangles
        .iter()
        .zip(&part.face_of)
        .filter(|(t, f)| {
            let n = crate::cross(crate::sub(t[1], t[0]), crate::sub(t[2], t[0]));
            face.contains(f) && n[plate.axis].abs() < 1e-9 * crate::len(n)
        })
        .map(|(t, _)| t)
        .collect();
    if !sides.is_empty() {
        let on = |n: usize| {
            let [x, y] = mesh.position(plate, n);
            let mut p = [0.0; 3];
            p[(plate.axis + 1) % 3] = x;
            p[(plate.axis + 2) % 3] = y;
            p[plate.axis] = plate.mid;
            sides.iter().any(|t| distance_to_triangle(p, t) <= tol)
        };
        for (i, j) in mesh.cells() {
            let c = mesh.corners(i, j);
            for k in 0..4 {
                let (a, b) = (c[k], c[(k + 1) % 4]);
                if on(a) && on(b) {
                    // the element's side along x for k = 0, 2 and along y for k = 1, 3; only a side on the plate's edge counts
                    let len = if k % 2 == 0 { mesh.hx } else { mesh.hy };
                    let next = match k {
                        0 => j > 0 && mesh.cell[mesh.cell(i, j - 1)],
                        1 => i + 1 < mesh.nx && mesh.cell[mesh.cell(i + 1, j)],
                        2 => j + 1 < mesh.ny && mesh.cell[mesh.cell(i, j + 1)],
                        _ => i > 0 && mesh.cell[mesh.cell(i - 1, j)],
                    };
                    if !next {
                        weight[a] += len * plate.thickness / 2.0;
                        weight[b] += len * plate.thickness / 2.0;
                    }
                }
            }
        }
    }
    let total: f64 = weight.iter().sum();
    if total <= 0.0 {
        return vec![];
    }
    weight.iter().enumerate().filter(|(_, w)| **w > 0.0).map(|(n, w)| (n, w / total)).collect()
}

/// Runs a study on a plate: an element mesh of its mid-surface, each load case solved on one factor of the stiffness.
pub fn run(plate: &Plate, part: &Part, study: &Study, progress: &mut dyn FnMut(f32, &str)) -> Result<Vec<Report>, String> {
    progress(0.02, "making shell elements of the plate");
    let m = &study.material;
    let mut divisions = if study.divisions == 0 { AUTO_ELEMENTS } else { study.divisions };
    // as fine as the factor's size allows
    let (mesh, band) = loop {
        let mesh = mesh_plate(plate, divisions)?;
        let band = band_of(&mesh);
        if mesh.nodes.len() * 6 * (band + 1) <= MAX_BAND || divisions <= 4 {
            break (mesh, band);
        }
        divisions = (divisions as f64 * 0.8) as usize;
    };
    let dofs = mesh.nodes.len() * 6;
    let t = plate.thickness;
    let el = Element::new(m, t, mesh.hx, mesh.hy);
    let elements = mesh.cells().count();
    // which model axis each of the plate's x, y, normal is
    let ax = [(plate.axis + 1) % 3, (plate.axis + 2) % 3, plate.axis];
    progress(0.05, "finding the supports");
    // supports: an edge face clamps its nodes, a top or bottom face holds their normal movement
    let mut fixed = vec![false; dofs];
    let mut held = 0;
    for &f in &study.fixed {
        let nodes = face_nodes(plate, &mesh, part, &[f]);
        let flat = plate.top.iter().chain(&plate.bottom).any(|(_, g)| *g == f);
        held += nodes.len();
        for (n, _) in nodes {
            for d in 0..6 {
                if !flat || d == 2 {
                    fixed[6 * n + d] = true;
                }
            }
        }
    }
    if held == 0 {
        return Err("the faces chosen as supports are too small for this element size: raise the number of elements".into());
    }
    progress(0.08, "factoring the plate's stiffness");
    let mut k = Band { n: dofs, b: band, a: vec![0.0; dofs * (band + 1)] };
    for (i, j) in mesh.cells() {
        let c = mesh.corners(i, j);
        let dof = |l: usize| 6 * c[l / 6] + l % 6;
        for (a, row) in el.ke.iter().enumerate() {
            for (b, &v) in row.iter().enumerate().take(a + 1) {
                let (p, q) = (dof(a), dof(b));
                // ordered as (larger, smaller) in the band
                if p >= q {
                    k.add(p, q, v);
                } else {
                    k.add(q, p, v);
                }
            }
        }
    }
    // held dofs: the row and column replaced by the identity
    for i in 0..dofs {
        for j in i.saturating_sub(band)..=i {
            if fixed[i] || fixed[j] {
                let at = k.at(i, j);
                k.a[at] = if i == j { 1.0 } else { 0.0 };
            }
        }
    }
    if !k.factor() {
        return Err("a piece of the plate is not held by any support (it would move freely): add a support on it".into());
    }
    let area: f64 = elements as f64 * mesh.hx * mesh.hy;
    let true_volume = mesh_volume(&part.triangles).abs();
    let volume_error = (area * t - true_volume) / true_volume;
    let mut notes = vec![format!(
        "worked out as a thin plate of shell elements ({} of {:.2} x {:.2} mm, {:.2} mm thick)",
        elements,
        mesh.hx * 1e3,
        mesh.hy * 1e3,
        t * 1e3
    )];
    if volume_error.abs() > 0.05 {
        notes.push(format!(
            "the elements' area differs from the plate's by {:.0}%: holes and edges are stepped to the element size; more elements give a truer result",
            volume_error * 100.0
        ));
    }
    let many = study.cases.len();
    let mut reports = Vec::with_capacity(many);
    for (ci, case) in study.cases.iter().enumerate() {
        progress(0.1 + 0.9 * ci as f32 / many as f32, &if many > 1 { format!("{}: solving", case.name) } else { "solving".to_string() });
        let f = case_forces(plate, &mesh, part, case, m, &ax)?;
        let mut rhs = f.clone();
        for (i, r) in rhs.iter_mut().enumerate() {
            if fixed[i] {
                *r = 0.0;
            }
        }
        let u = k.solve(&rhs);
        // the elements' forces at the held dofs are the reactions
        let mut reaction = [0.0; 3];
        let mut ku = vec![0.0; dofs];
        for (i, j) in mesh.cells() {
            let c = mesh.corners(i, j);
            let dof = |l: usize| 6 * c[l / 6] + l % 6;
            let ue: [f64; 24] = std::array::from_fn(|l| u[dof(l)]);
            for a in 0..24 {
                ku[dof(a)] += (0..24).map(|b| el.ke[a][b] * ue[b]).sum::<f64>();
            }
        }
        for n in 0..mesh.nodes.len() {
            for d in 0..3 {
                if fixed[6 * n + d] {
                    reaction[ax[d]] += ku[6 * n + d] - f[6 * n + d];
                }
            }
        }
        // stresses on the top and bottom surface at each node, averaged over the elements round it
        let mut top = vec![0.0; mesh.nodes.len()];
        let mut bottom = vec![0.0; mesh.nodes.len()];
        let mut count = vec![0u8; mesh.nodes.len()];
        for (i, j) in mesh.cells() {
            let c = mesh.corners(i, j);
            let ue: [f64; 24] = std::array::from_fn(|l| u[6 * c[l / 6] + l % 6]);
            for (l, &n) in c.iter().enumerate() {
                top[n] += von_mises(el.corner_stress(m, l, &ue, t / 2.0));
                bottom[n] += von_mises(el.corner_stress(m, l, &ue, -t / 2.0));
                count[n] += 1;
            }
        }
        for n in 0..mesh.nodes.len() {
            let c = count[n].max(1) as f64;
            top[n] /= c;
            bottom[n] /= c;
        }
        let model = |p: [f64; 2], z: f64| {
            let mut v = [0.0; 3];
            v[ax[0]] = p[0];
            v[ax[1]] = p[1];
            v[ax[2]] = plate.mid + z;
            v
        };
        let moved = |n: usize, z: f64| {
            // the surface at z moves with the mid-surface and its turn: u + z turn_y, v - z turn_x, w
            let g = |d: usize| u[6 * n + d];
            let mut v = [0.0; 3];
            v[ax[0]] = g(0) + z * g(4);
            v[ax[1]] = g(1) - z * g(3);
            v[ax[2]] = g(2);
            v
        };
        let (mut max_stress, mut max_stress_at) = (0.0f64, [0.0; 3]);
        let (mut max_displacement, mut max_displacement_at) = (0.0f64, [0.0; 3]);
        for n in 0..mesh.nodes.len() {
            let p = mesh.position(plate, n);
            for (s, z) in [(top[n], t / 2.0), (bottom[n], -t / 2.0)] {
                if s > max_stress {
                    max_stress = s;
                    max_stress_at = model(p, z);
                }
            }
            let d = crate::len(moved(n, 0.0));
            if d > max_displacement {
                max_displacement = d;
                max_displacement_at = model(p, 0.0);
            }
        }
        let face_of = |list: &[([[f64; 2]; 3], usize)], c: [f64; 2]| list.iter().find(|(t, _)| point_in(t, c)).map(|(_, f)| *f);
        let mut surface = Vec::new();
        for (i, j) in mesh.cells() {
            let c = mesh.corners(i, j);
            let centre = [plate.origin[0] + (i as f64 + 0.5) * mesh.hx, plate.origin[1] + (j as f64 + 0.5) * mesh.hy];
            for (z, stress, list) in [(t / 2.0, &top, &plate.top), (-t / 2.0, &bottom, &plate.bottom)] {
                let mut corners: [V3; 4] = std::array::from_fn(|l| model(mesh.position(plate, c[l]), z));
                let mut displacement: [V3; 4] = std::array::from_fn(|l| moved(c[l], z));
                let mut st: [f64; 4] = std::array::from_fn(|l| stress[c[l]]);
                if z < 0.0 {
                    // facing down: wound the other way round
                    corners.swap(1, 3);
                    displacement.swap(1, 3);
                    st.swap(1, 3);
                }
                surface.push(SurfaceQuad { corners, displacement, stress: st, face: face_of(list, centre) });
            }
        }
        reports.push(Report {
            case: case.name.clone(),
            cubes: elements,
            divisions,
            cube_size: mesh.hx.max(mesh.hy),
            max_stress,
            max_stress_at,
            max_displacement,
            max_displacement_at,
            safety_factor: if max_stress > 0.0 { m.yield_strength / max_stress } else { f64::INFINITY },
            mass: m.density * area * t,
            volume_error,
            iterations: 0,
            converged: true,
            reaction,
            surface,
            notes: notes.clone(),
            shells: true,
        });
    }
    progress(1.0, "done");
    Ok(reports)
}

/// The half bandwidth, in dofs, of the plate's stiffness.
fn band_of(mesh: &PlateMesh) -> usize {
    let mut b = 0;
    for (i, j) in mesh.cells() {
        let c = mesh.corners(i, j);
        let (lo, hi) = (c.iter().min().copied().unwrap_or(0), c.iter().max().copied().unwrap_or(0));
        b = b.max(6 * (hi - lo) + 5);
    }
    b
}

/// The forces of one load case on the dofs, in the plate's own axes.
fn case_forces(plate: &Plate, mesh: &PlateMesh, part: &Part, case: &LoadCase, m: &Material, ax: &[usize; 3]) -> Result<Vec<f64>, String> {
    let mut f = vec![0.0; mesh.nodes.len() * 6];
    for (li, load) in case.loads.iter().enumerate() {
        let nodes = face_nodes(plate, mesh, part, &load.faces);
        if nodes.is_empty() {
            return Err(format!(
                "the faces of load {} of {} are too small for this element size: raise the number of elements",
                li + 1,
                case.name
            ));
        }
        for (n, w) in nodes {
            for d in 0..3 {
                f[6 * n + d] += load.force[ax[d]] * w;
            }
        }
    }
    if let Some(g) = case.gravity {
        // a node carries a quarter of each element round it
        for (i, j) in mesh.cells() {
            let weight = m.density * plate.thickness * mesh.hx * mesh.hy / 4.0;
            for n in mesh.corners(i, j) {
                for d in 0..3 {
                    f[6 * n + d] += weight * g[ax[d]];
                }
            }
        }
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel::tests::boxed;
    use crate::Load;

    fn steel() -> Material {
        Material::new("steel", 200.0, 0.3, 250.0, 7850.0)
    }

    /// A sheet 100 mm long (x), 20 mm wide (y), 2 mm thick (z), held along its x = 0 end (face 0).
    fn strip(load: Load) -> (Part, Study) {
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.002]);
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![load];
        s.divisions = 50;
        (Part { triangles, face_of }, s)
    }

    fn solve(part: &Part, study: &Study) -> Vec<Report> {
        let p = plate(part).expect("a plate");
        run(&p, part, study, &mut |_, _| {}).unwrap()
    }

    #[test]
    fn a_plate_is_found_and_a_block_or_a_bent_part_is_not() {
        let (tris, faces) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.002]);
        let p = plate(&Part { triangles: tris, face_of: faces }).unwrap();
        assert_eq!(p.axis, 2);
        assert!((p.thickness - 0.002).abs() < 1e-15 && (p.mid - 0.001).abs() < 1e-15);
        assert!((p.size[0] - 0.1).abs() < 1e-15 && (p.size[1] - 0.02).abs() < 1e-15);
        let (tris, faces) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.02]);
        assert!(plate(&Part { triangles: tris, face_of: faces }).is_none(), "a bar is not a plate");
        // a thin part that is not a plain prism: an L section of two plates
        let (mut tris, mut faces) = boxed([0.0, 0.0, 0.0], [0.1, 0.02, 0.002]);
        let (t2, f2) = boxed([0.0, 0.0, 0.002], [0.002, 0.02, 0.01]);
        tris.extend(t2);
        faces.extend(f2.iter().map(|f| f + 6));
        assert!(plate(&Part { triangles: tris, face_of: faces }).is_none(), "a bend or a step is left to the cubes");
    }

    #[test]
    fn a_cantilever_sheet_bends_as_the_beam_formula_says() {
        // P = 1 N down on the free end of a 100 x 20 x 2 mm sheet: delta = P L^3 / 3 E I (+ shear), I = b t^3 / 12
        let (part, study) = strip(Load { faces: vec![1], force: [0.0, 0.0, -1.0] });
        let r = &solve(&part, &study)[0];
        let (p, l, e, b, t) = (1.0, 0.1, 200e9, 0.02, 0.002);
        let i = b * t * t * t / 12.0;
        let g = e / (2.0 * 1.3);
        let beam = p * l * l * l / (3.0 * e * i) + p * l / (5.0 / 6.0 * g * b * t);
        assert!(r.shells && r.converged);
        // a plate's own stiffness is up to 1/(1 - nu^2) = 10% above a beam's where it cannot curve across; at a width a fifth
        // of the length the answer lies within 4% of the beam's
        assert!((r.max_displacement - beam).abs() / beam < 0.04, "tip {} mm vs {} mm", r.max_displacement * 1e3, beam * 1e3);
        assert!((r.reaction[2] - 1.0).abs() < 1e-6, "the support holds it up: {:?}", r.reaction);
        // the bending stress at the root, M c / I = P L (t/2) / I, on the top surface
        let root = p * l * (t / 2.0) / i;
        assert!(r.max_stress > 0.9 * root && r.max_stress < 1.15 * root, "peak {} MPa vs {} MPa", r.max_stress / 1e6, root / 1e6);
        assert!(r.max_stress_at[0] < 0.01, "at the held end: {:?}", r.max_stress_at);
        // the bend shows on the surface drawn: top and bottom of every element
        assert_eq!(r.surface.len(), 2 * r.cubes);
        // finer elements agree
        let mut fine = study.clone();
        fine.divisions = 100;
        let f = &solve(&part, &fine)[0];
        assert!((f.max_displacement - r.max_displacement).abs() / f.max_displacement < 0.02);
    }

    #[test]
    fn a_load_on_the_top_and_the_end_together_is_shared_by_their_areas() {
        // 1 N down on the top (2000 mm2) and the free end (40 mm2) together: 2000/2040 of it spread along the top,
        // 40/2040 at the tip; delta = q L^4 / 8 E I + P L^3 / 3 E I (+ the shear of the tip load)
        let (part, study) = strip(Load { faces: vec![5, 1], force: [0.0, 0.0, -1.0] });
        let r = &solve(&part, &study)[0];
        let (l, e, b, t) = (0.1f64, 200e9, 0.02, 0.002);
        let i = b * t * t * t / 12.0;
        let g = e / (2.0 * 1.3);
        let (top, end) = (2000.0 / 2040.0, 40.0 / 2040.0);
        let beam = top * l.powi(3) / (8.0 * e * i) + end * l.powi(3) / (3.0 * e * i) + end * l / (5.0 / 6.0 * g * b * t);
        assert!((r.max_displacement - beam).abs() / beam < 0.05, "{} mm vs {} mm", r.max_displacement * 1e3, beam * 1e3);
        assert!((r.reaction[2] - 1.0).abs() < 1e-6, "{:?}", r.reaction);
    }

    #[test]
    fn a_sheet_pulled_along_itself_stretches_fl_over_ae() {
        let (part, study) = strip(Load { faces: vec![1], force: [100.0, 0.0, 0.0] });
        let r = &solve(&part, &study)[0];
        let (l, e, b, t) = (0.1, 200e9, 0.02, 0.002);
        let stretch = 100.0 * l / (e * b * t);
        // the held end keeps its width from shrinking: a little more than FL/AE is lost to it
        assert!((r.max_displacement - stretch).abs() / stretch < 0.03, "{} vs {stretch}", r.max_displacement);
        let sigma = 100.0 / (b * t);
        assert!(r.max_stress > 0.97 * sigma && r.max_stress < 1.25 * sigma, "{} vs {sigma}", r.max_stress);
        assert!((r.reaction[0] + 100.0).abs() < 1e-6 && r.reaction[2].abs() < 1e-6, "{:?}", r.reaction);
    }

    #[test]
    fn a_sheet_bent_in_its_own_plane_is_not_too_stiff() {
        // the same strip stood on its edge: 100 mm long, 20 mm deep, 2 mm wide, pushed sideways in its plane, P = 100 N:
        // delta = P L^3 / 3 E I with I = t b^3 / 12 and the shear part
        let (part, mut study) = strip(Load { faces: vec![1], force: [0.0, -100.0, 0.0] });
        study.divisions = 100;
        let r = &solve(&part, &study)[0];
        let (p, l, e, b, t) = (100.0, 0.1, 200e9, 0.02, 0.002);
        let i = t * b * b * b / 12.0;
        let g = e / (2.0 * 1.3);
        let beam = p * l * l * l / (3.0 * e * i) + p * l / (5.0 / 6.0 * g * b * t);
        assert!((r.max_displacement - beam).abs() / beam < 0.05, "{} mm vs {} mm", r.max_displacement * 1e3, beam * 1e3);
    }

    #[test]
    fn a_plate_under_its_own_weight_and_a_pressure_on_its_face() {
        let (part, mut study) = strip(Load { faces: vec![5], force: [0.0, 0.0, -10.0] });
        study.cases.push(LoadCase { name: "weight".into(), loads: vec![], gravity: Some([0.0, 0.0, -9.81]), temperature: None });
        let rs = solve(&part, &study);
        assert!((rs[0].reaction[2] - 10.0).abs() < 1e-6, "the whole 10 N on the top face is held: {:?}", rs[0].reaction);
        let weight = 7850.0 * 0.1 * 0.02 * 0.002 * 9.81;
        assert!((rs[1].reaction[2] - weight).abs() / weight < 1e-6, "{:?} vs {weight}", rs[1].reaction);
        assert!((rs[1].mass - 7850.0 * 0.1 * 0.02 * 0.002).abs() < 1e-9);
        // a uniform load on a cantilever: delta = q L^4 / 8 E I, q = F / L
        let (p, l, e, b, t) = (10.0, 0.1f64, 200e9, 0.02, 0.002);
        let i = b * t * t * t / 12.0;
        let beam = p / l * l.powi(4) / (8.0 * e * i);
        assert!((rs[0].max_displacement - beam).abs() / beam < 0.05, "{} vs {beam}", rs[0].max_displacement);
    }

    #[test]
    fn a_piece_of_the_plate_nothing_holds_is_refused() {
        // two plates side by side are no plate: the outline is not one piece the volume says
        let (mut tris, mut faces) = boxed([0.0, 0.0, 0.0], [0.05, 0.02, 0.002]);
        let (t2, f2) = boxed([0.06, 0.0, 0.0], [0.1, 0.02, 0.002]);
        tris.extend(t2);
        faces.extend(f2.iter().map(|f| f + 6));
        let part = Part { triangles: tris, face_of: faces };
        let p = plate(&part).expect("two plates apart are plate-like");
        let mut s = Study::new(steel());
        s.fixed = vec![0];
        s.cases[0].loads = vec![Load { faces: vec![1], force: [0.0, 0.0, -1.0] }];
        s.divisions = 50;
        // the second plate is not held: the factor says so
        assert!(run(&p, &part, &s, &mut |_, _| {}).unwrap_err().contains("not held"));
    }
}
