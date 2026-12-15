//! Assembling and solving K u = f on the voxel grid without storing K.
//!
//! Every cube has the same 24x24 stiffness, so K times a vector is worked out corner by corner: a node's force is the sum,
//! over the (up to eight) solid cubes around it, of that cube's rows for the node times the cube's corner displacements. Each
//! node writes only its own three numbers, so the nodes are shared out between threads with nothing to lock. The system is
//! solved by conjugate gradients with the diagonal as preconditioner; supported nodes are held at zero. The heat study
//! (`thermal`) solves its own system, one temperature per node, the same way.

use crate::hex8;
use crate::voxel::Grid;

pub struct System<'a> {
    pub grid: &'a Grid,
    /// E * h times the unit cube's matrix.
    ke: [[f64; 24]; 24],
    /// For every grid node: its number among the nodes that touch a solid cube, or `NONE`.
    pub index: Vec<u32>,
    /// The grid number of each such node.
    pub nodes: Vec<usize>,
    /// Per unknown (3 per node): held at zero.
    pub fixed: Vec<bool>,
    diag: Vec<f64>,
}

pub const NONE: u32 = u32::MAX;

pub struct Solved {
    /// Per node of `System::nodes`: its displacement, m.
    pub displacement: Vec<[f64; 3]>,
    pub iterations: usize,
    /// |f - K u| / |f| at the end.
    pub residual: f64,
    pub converged: bool,
}

fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(32)
}

/// The grid nodes that touch a solid cube, numbered in grid order: for every grid node its number or `NONE`, and the grid
/// number of each numbered node.
pub fn number_nodes(grid: &Grid) -> (Vec<u32>, Vec<usize>) {
    let mut index = vec![NONE; grid.nodes().iter().product::<usize>()];
    for c in 0..grid.solid.len() {
        if grid.solid[c] {
            for n in grid.cube_nodes(c) {
                index[n] = 0; // numbered below, in grid order
            }
        }
    }
    let mut nodes = Vec::new();
    for (n, ix) in index.iter_mut().enumerate() {
        if *ix != NONE {
            *ix = nodes.len() as u32;
            nodes.push(n);
        }
    }
    (index, nodes)
}

/// Fills `out` (`width` numbers per node) node by node: `f(node, its numbers)`, the nodes shared out between threads.
pub fn per_node(out: &mut [f64], width: usize, f: impl Fn(usize, &mut [f64]) + Sync) {
    let per = (out.len() / width).div_ceil(threads()).max(256);
    let f = &f;
    std::thread::scope(|s| {
        for (chunk, out) in out.chunks_mut(per * width).enumerate() {
            s.spawn(move || {
                for (o, slot) in out.chunks_mut(width).enumerate() {
                    f(chunk * per + o, slot);
                }
            });
        }
    });
}

/// What conjugate gradients found.
pub struct Cg {
    pub x: Vec<f64>,
    pub iterations: usize,
    /// |b - A x| / `scale` at the end.
    pub residual: f64,
    pub converged: bool,
}

/// Solves A x = b by conjugate gradients, `apply` working out y = A x. `inverse_diagonal` is 1 / A's diagonal, the
/// preconditioner, and 0 for the unknowns held at zero. It stops when |b - A x| falls below `tolerance` times `scale` (the size
/// of the numbers the system is made of; |b| when x starts far from the answer). A `scale` that is not a number (b holds one)
/// does not settle.
pub fn conjugate_gradients(
    apply: &dyn Fn(&[f64], &mut [f64]),
    inverse_diagonal: &[f64],
    b: &[f64],
    scale: f64,
    tolerance: f64,
    max_iterations: usize,
    progress: &mut dyn FnMut(usize, f64),
) -> Cg {
    let n = b.len();
    let held = |i: usize| inverse_diagonal[i] == 0.0;
    let mut x = vec![0.0; n];
    if !scale.is_finite() {
        return Cg { x, iterations: 0, residual: f64::NAN, converged: false };
    }
    let mut r: Vec<f64> = (0..n).map(|i| if held(i) { 0.0 } else { b[i] }).collect();
    let mut residual = if scale > 0.0 { dot(&r, &r).sqrt() / scale } else { 0.0 };
    if residual < tolerance {
        return Cg { x, iterations: 0, residual, converged: true };
    }
    let mut z: Vec<f64> = r.iter().zip(inverse_diagonal).map(|(r, d)| r * d).collect();
    let mut p = z.clone();
    let mut ap = vec![0.0; n];
    let mut rz = dot(&r, &z);
    let mut it = 0;
    while it < max_iterations {
        apply(&p, &mut ap);
        for (i, a) in ap.iter_mut().enumerate() {
            if held(i) {
                *a = 0.0;
            }
        }
        let pap = dot(&p, &ap);
        if pap.is_nan() || pap <= 0.0 {
            break; // not positive: the part is not held (it can move without straining)
        }
        let alpha = rz / pap;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
        }
        it += 1;
        residual = dot(&r, &r).sqrt() / scale;
        if it % 25 == 0 {
            progress(it, residual);
        }
        if residual < tolerance {
            break;
        }
        for i in 0..n {
            z[i] = r[i] * inverse_diagonal[i];
        }
        let rz_new = dot(&r, &z);
        let beta = rz_new / rz;
        rz = rz_new;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
    }
    Cg { x, iterations: it, residual, converged: residual < tolerance }
}

impl<'a> System<'a> {
    pub fn new(grid: &'a Grid, youngs_modulus: f64, poissons_ratio: f64) -> System<'a> {
        let unit = hex8::unit_stiffness(poissons_ratio);
        let s = youngs_modulus * grid.h;
        let ke = unit.map(|row| row.map(|v| v * s));
        let (index, nodes) = number_nodes(grid);
        let mut sys = System { grid, ke, index, fixed: vec![false; nodes.len() * 3], diag: vec![0.0; nodes.len() * 3], nodes };
        for c in 0..grid.solid.len() {
            if grid.solid[c] {
                for (l, n) in grid.cube_nodes(c).iter().enumerate() {
                    let at = sys.index[*n] as usize * 3;
                    for d in 0..3 {
                        sys.diag[at + d] += sys.ke[3 * l + d][3 * l + d];
                    }
                }
            }
        }
        sys
    }

    pub fn unknowns(&self) -> usize {
        self.nodes.len() * 3
    }

    /// y = K x (x and y per unknown).
    pub fn apply(&self, x: &[f64], y: &mut [f64]) {
        per_node(y, 3, |me, slot| {
            let mut f = [0.0; 3];
            for (c, l) in self.grid.cubes_around(self.nodes[me]) {
                for (q, m) in self.grid.cube_nodes(c).iter().enumerate() {
                    let at = self.index[*m] as usize * 3;
                    let u = [x[at], x[at + 1], x[at + 2]];
                    for (d, fd) in f.iter_mut().enumerate() {
                        let row = &self.ke[3 * l + d];
                        *fd += row[3 * q] * u[0] + row[3 * q + 1] * u[1] + row[3 * q + 2] * u[2];
                    }
                }
            }
            slot.copy_from_slice(&f);
        });
    }

    /// Solves K u = f with the fixed unknowns held at zero.
    pub fn solve(&self, f: &[f64], tolerance: f64, max_iterations: usize, progress: &mut dyn FnMut(usize, f64)) -> Solved {
        let inverse: Vec<f64> = self.diag.iter().zip(&self.fixed).map(|(d, fx)| if *fx || *d == 0.0 { 0.0 } else { 1.0 / d }).collect();
        let norm_f = f.iter().zip(&inverse).map(|(v, d)| if *d == 0.0 { 0.0 } else { v * v }).sum::<f64>().sqrt();
        let cg = conjugate_gradients(&|x, y| self.apply(x, y), &inverse, f, norm_f, tolerance, max_iterations, progress);
        let displacement = cg.x.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        Solved { displacement, iterations: cg.iterations, residual: cg.residual, converged: cg.converged }
    }

    /// The corner displacements of a cube.
    pub fn cube_displacements(&self, c: usize, u: &[[f64; 3]]) -> [[f64; 3]; 8] {
        self.grid.cube_nodes(c).map(|n| u[self.index[n] as usize])
    }
}

pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_holding_a_number_that_is_not_finite_does_not_settle() {
        // A = 2 I, scaled by |b|
        let apply = |x: &[f64], y: &mut [f64]| {
            for (y, x) in y.iter_mut().zip(x) {
                *y = 2.0 * x;
            }
        };
        let solve = |b: &[f64]| conjugate_gradients(&apply, &[0.5, 0.5], b, dot(b, b).sqrt(), 1e-10, 10, &mut |_, _| {});
        let fine = solve(&[2.0, 4.0]);
        assert!(fine.converged && fine.x == [1.0, 2.0], "{:?}", fine.x);
        let nothing = solve(&[0.0, 0.0]);
        assert!(nothing.converged && nothing.iterations == 0 && nothing.x == [0.0, 0.0]);
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let cg = solve(&[1.0, v]);
            assert!(!cg.converged && cg.iterations == 0, "{v}: {} steps, residual {}", cg.iterations, cg.residual);
        }
    }
}
