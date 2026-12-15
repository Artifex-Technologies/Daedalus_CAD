//! The element: an 8-node brick (trilinear) with Wilson's incompatible modes.
//!
//! A plain 8-node brick is far too stiff in bending (it cannot curve, so it shears instead): a beam a few bricks thick bends
//! half as much as it should. Three extra "bubble" shapes per direction (1 - ξ², 1 - η², 1 - ζ²) let each brick curve; they
//! belong to the brick alone and are solved out of its stiffness before assembly (static condensation), so the grid still
//! has three unknowns per corner. For bricks of a regular grid (cubes) the extra shapes pass the patch test as they are.
//!
//! Every voxel is the same cube, so the 24x24 matrix is worked out once, for a cube of side 1 and E = 1; a cube of side h and
//! modulus E has `E * h` times it.
//!
//! A thermal strain α (T - T_ref), the temperature trilinear between the corners, loads the cube with ∫ Bᵀ D ε_th dV, bubbles
//! included (a temperature changing across a cube curves it): condensed with the stiffness, so a free part whose temperature
//! changes evenly along it is free of stress. The heat study uses the same cube with one temperature per corner
//! (`unit_conductance`).

use crate::material::Material;

/// The corners in the order used everywhere: bottom face (z = 0) anticlockwise from the origin, then the top face.
pub const CORNERS: [[usize; 3]; 8] = [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0], [0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]];

fn sign(c: usize) -> f64 {
    if c == 0 {
        -1.0
    } else {
        1.0
    }
}

/// Gradients (x, y, z) of the eight shape functions at a point of the unit cube's parent element (ξ, η, ζ in -1..1), for a
/// cube of side 1 (d/dx = 2 d/dξ).
fn shape_gradients(p: [f64; 3]) -> [[f64; 3]; 8] {
    let mut g = [[0.0; 3]; 8];
    for (i, c) in CORNERS.iter().enumerate() {
        let s = [sign(c[0]), sign(c[1]), sign(c[2])];
        let f = [1.0 + s[0] * p[0], 1.0 + s[1] * p[1], 1.0 + s[2] * p[2]];
        g[i] = [2.0 * s[0] * f[1] * f[2] / 8.0, 2.0 * s[1] * f[0] * f[2] / 8.0, 2.0 * s[2] * f[0] * f[1] / 8.0];
    }
    g
}

/// Values of the eight shape functions at a point of the parent element.
fn shape_values(p: [f64; 3]) -> [f64; 8] {
    std::array::from_fn(|i| {
        let c = CORNERS[i];
        (1.0 + sign(c[0]) * p[0]) * (1.0 + sign(c[1]) * p[1]) * (1.0 + sign(c[2]) * p[2]) / 8.0
    })
}

/// The 2x2x2 Gauss points of the parent element (weights 1).
fn gauss_points() -> [[f64; 3]; 8] {
    let g = 1.0 / 3f64.sqrt();
    std::array::from_fn(|i| [if i & 1 == 0 { -g } else { g }, if i & 2 == 0 { -g } else { g }, if i & 4 == 0 { -g } else { g }])
}

/// The 8x8 conductance of a cube of side 1 with conductivity 1, one temperature per corner (hex8 order): ∫ ∇Nᵢ·∇Nⱼ dV by
/// 2x2x2 Gauss points (exact for these shapes). A cube of side h and conductivity k has `k * h` times it.
pub fn unit_conductance() -> [[f64; 8]; 8] {
    let mut k = [[0.0; 8]; 8];
    for p in gauss_points() {
        let g = shape_gradients(p);
        for i in 0..8 {
            for j in 0..8 {
                // detJ = (1/2)^3
                k[i][j] += (g[i][0] * g[j][0] + g[i][1] * g[j][1] + g[i][2] * g[j][2]) * 0.125;
            }
        }
    }
    k
}

/// Gradients of the three bubble shapes 1 - ξ², 1 - η², 1 - ζ² (each changes along its own direction only).
fn bubble_gradients(p: [f64; 3]) -> [[f64; 3]; 3] {
    let mut g = [[0.0; 3]; 3];
    for m in 0..3 {
        g[m][m] = 2.0 * -2.0 * p[m];
    }
    g
}

/// The strain matrix (6 rows: xx, yy, zz, xy, yz, zx) for shapes with the given gradients, 3 columns per shape.
fn strain_matrix(grads: &[[f64; 3]]) -> Vec<[f64; 6]> {
    // stored by column: one [f64; 6] per unknown
    let mut cols = Vec::with_capacity(grads.len() * 3);
    for g in grads {
        cols.push([g[0], 0.0, 0.0, g[1], 0.0, g[2]]);
        cols.push([0.0, g[1], 0.0, g[0], g[2], 0.0]);
        cols.push([0.0, 0.0, g[2], 0.0, g[1], g[0]]);
    }
    cols
}

fn btdb(a: &[[f64; 6]], b: &[[f64; 6]], d: &[[f64; 6]; 6], w: f64, out: &mut [Vec<f64>]) {
    for (i, ca) in a.iter().enumerate() {
        let mut da = [0.0; 6];
        for r in 0..6 {
            for k in 0..6 {
                da[r] += d[r][k] * ca[k];
            }
        }
        for (j, cb) in b.iter().enumerate() {
            let mut s = 0.0;
            for r in 0..6 {
                s += da[r] * cb[r];
            }
            out[i][j] += s * w;
        }
    }
}

/// Solves `a x = b` for several right-hand sides (columns of `b`), in place; `a` is small and symmetric positive definite.
fn solve_dense(mut a: Vec<Vec<f64>>, mut b: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let n = a.len();
    for k in 0..n {
        let p = (k..n).max_by(|&i, &j| a[i][k].abs().total_cmp(&a[j][k].abs())).unwrap();
        a.swap(k, p);
        b.swap(k, p);
        for i in k + 1..n {
            let f = a[i][k] / a[k][k];
            if f == 0.0 {
                continue;
            }
            // two rows of the same matrix: an iterator would need split_at_mut
            #[allow(clippy::needless_range_loop)]
            for j in k..n {
                a[i][j] -= f * a[k][j];
            }
            for j in 0..b[i].len() {
                b[i][j] -= f * b[k][j];
            }
        }
    }
    for k in (0..n).rev() {
        for j in 0..b[k].len() {
            let mut s = b[k][j];
            for i in k + 1..n {
                s -= a[k][i] * b[i][j];
            }
            b[k][j] = s / a[k][k];
        }
    }
    b
}

/// The cube element for one Poisson's ratio: its stiffness, how its bubble shapes follow from the corner displacements, and
/// the load of a thermal strain.
pub struct Element {
    /// 24x24 stiffness of a cube of side 1 with E = 1, unknowns ordered corner by corner (x, y, z each).
    pub stiffness: [[f64; 24]; 24],
    /// The bubble amplitudes (9) from the corner displacements (24): -Kaa^-1 Kau. The same for every cube size and E.
    pub bubbles: [[f64; 24]; 9],
    /// The corner forces (24) of a thermal strain at each corner (8), for a cube of side 1 and E = 1: ∫ Bᵀ D ε_th dV
    /// condensed, Gu - Kua Kaa^-1 Ga. A cube of side h and modulus E has `E * h²` times it.
    pub thermal_forces: [[f64; 8]; 24],
    /// The bubble amplitudes from the corners' thermal strains when no corner moves, Kaa^-1 Ga, for a cube of side 1; `h`
    /// times it for a cube of side h.
    pub thermal_bubbles: [[f64; 8]; 9],
}

impl Element {
    pub fn new(poissons_ratio: f64) -> Element {
        let unit = Material { poissons_ratio, youngs_modulus: 1.0, ..Material::new("", 1.0, poissons_ratio, 1.0, 1.0) };
        let d = unit.elasticity();
        let mut kuu = vec![vec![0.0; 24]; 24];
        let mut kua = vec![vec![0.0; 9]; 24];
        let mut kaa = vec![vec![0.0; 9]; 9];
        // thermal loads: ∫ Bᵀ D m N dV per corner temperature, m = (1, 1, 1, 0, 0, 0) the strain of a unit expansion
        let mut gu = vec![[0.0; 8]; 24];
        let mut ga = vec![[0.0; 8]; 9];
        let dm: [f64; 6] = std::array::from_fn(|r| d[r][0] + d[r][1] + d[r][2]);
        // detJ for a cube of side 1 mapped from -1..1: (1/2)^3; Gauss weights are 1
        let w = 0.125;
        for p in gauss_points() {
            let bu = strain_matrix(&shape_gradients(p));
            let ba = strain_matrix(&bubble_gradients(p));
            btdb(&bu, &bu, &d, w, &mut kuu);
            btdb(&bu, &ba, &d, w, &mut kua);
            btdb(&ba, &ba, &d, w, &mut kaa);
            let n = shape_values(p);
            for (b, g) in bu.iter().zip(gu.iter_mut()).chain(ba.iter().zip(ga.iter_mut())) {
                let s: f64 = (0..6).map(|r| b[r] * dm[r]).sum();
                for j in 0..8 {
                    g[j] += s * n[j] * w;
                }
            }
        }
        // K = Kuu - Kua Kaa^-1 Kau; the thermal load the same way, Gu - Kua Kaa^-1 Ga
        let rhs: Vec<Vec<f64>> = (0..9).map(|i| (0..24).map(|j| kua[j][i]).chain(ga[i]).collect()).collect();
        let x = solve_dense(kaa, rhs); // 9 x 32: Kaa^-1 Kau, then Kaa^-1 Ga
        let mut k = [[0.0; 24]; 24];
        for i in 0..24 {
            for j in 0..24 {
                let mut s = kuu[i][j];
                for m in 0..9 {
                    s -= kua[i][m] * x[m][j];
                }
                k[i][j] = s;
            }
        }
        // exact symmetry (rounding); k[i][j] and k[j][i] together need both indices
        #[allow(clippy::needless_range_loop)]
        for i in 0..24 {
            for j in i + 1..24 {
                let m = 0.5 * (k[i][j] + k[j][i]);
                k[i][j] = m;
                k[j][i] = m;
            }
        }
        let bubbles = std::array::from_fn(|m| std::array::from_fn(|j| -x[m][j]));
        let thermal_forces =
            std::array::from_fn(|i| std::array::from_fn(|j| gu[i][j] - (0..9).map(|m| kua[i][m] * x[m][24 + j]).sum::<f64>()));
        let thermal_bubbles = std::array::from_fn(|m| std::array::from_fn(|j| x[m][24 + j]));
        Element { stiffness: k, bubbles, thermal_forces, thermal_bubbles }
    }

    /// The strain that stresses the cube at each of its corners (hex8 order), for a cube of side `h`: the strain of its corner
    /// displacements, bubbles included, less the thermal strain α (T - T_ref) of each corner (`thermal`, zeros for none). At
    /// the corners a bent cube shows its outer-fibre strain; at its centre it shows the average.
    pub fn corner_strains(&self, u: &[[f64; 3]; 8], thermal: &[f64; 8], h: f64) -> [[f64; 6]; 8] {
        let flat: [f64; 24] = std::array::from_fn(|i| u[i / 3][i % 3]);
        let alpha: [f64; 9] = std::array::from_fn(|m| {
            (0..24).map(|j| self.bubbles[m][j] * flat[j]).sum::<f64>()
                + h * (0..8).map(|j| self.thermal_bubbles[m][j] * thermal[j]).sum::<f64>()
        });
        std::array::from_fn(|corner| {
            let c = CORNERS[corner];
            let p = [sign(c[0]), sign(c[1]), sign(c[2])];
            let bu = strain_matrix(&shape_gradients(p));
            let ba = strain_matrix(&bubble_gradients(p));
            let mut e = [0.0; 6];
            for (col, v) in bu.iter().zip(flat.iter()).chain(ba.iter().zip(alpha.iter())) {
                for r in 0..6 {
                    e[r] += col[r] * v / h;
                }
            }
            for v in &mut e[..3] {
                *v -= thermal[corner];
            }
            e
        })
    }
}

/// The 24x24 stiffness of a cube of side 1 with E = 1 (see `Element`).
pub fn unit_stiffness(poissons_ratio: f64) -> [[f64; 24]; 24] {
    Element::new(poissons_ratio).stiffness
}

/// Von Mises stress from a stress vector (xx, yy, zz, xy, yz, zx).
pub fn von_mises(s: &[f64; 6]) -> f64 {
    let (a, b, c) = (s[0] - s[1], s[1] - s[2], s[2] - s[0]);
    (0.5 * (a * a + b * b + c * c) + 3.0 * (s[3] * s[3] + s[4] * s[4] + s[5] * s[5])).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rigid_motion_costs_nothing_and_the_matrix_is_positive() {
        let k = unit_stiffness(0.3);
        // a translation and a small rotation about z: no force at any corner
        for motion in [|_: [usize; 3]| [1.0, 0.0, 0.0], |c: [usize; 3]| [-(c[1] as f64), c[0] as f64, 0.0]] {
            let u: Vec<f64> = CORNERS.iter().flat_map(|&c| motion(c)).collect();
            for (i, row) in k.iter().enumerate() {
                let f: f64 = row.iter().zip(&u).map(|(a, b)| a * b).sum();
                assert!(f.abs() < 1e-12, "row {i}: {f}");
            }
        }
        for (i, row) in k.iter().enumerate() {
            assert!(row[i] > 0.0);
        }
    }

    #[test]
    fn a_stretched_cube_has_the_stress_of_the_material() {
        // every corner moved by x * 0.001: strain xx = 0.001 everywhere
        let u: [[f64; 3]; 8] = std::array::from_fn(|i| [CORNERS[i][0] as f64 * 0.001, 0.0, 0.0]);
        let el = Element::new(0.3);
        for e in el.corner_strains(&u, &[0.0; 8], 1.0) {
            assert!((e[0] - 0.001).abs() < 1e-15 && e[1].abs() < 1e-15 && e[3].abs() < 1e-15, "the same at every corner");
        }
        assert!((von_mises(&[100.0, 0.0, 0.0, 0.0, 0.0, 0.0]) - 100.0).abs() < 1e-12);
        assert!((von_mises(&[0.0, 0.0, 0.0, 10.0, 0.0, 0.0]) - 10.0 * 3f64.sqrt()).abs() < 1e-12);
    }

    #[test]
    fn the_cube_s_conductance_is_the_textbook_trilinear_one() {
        // ∫ ∇Nᵢ·∇Nⱼ over a unit cube: 1/3 on the diagonal, 0 to a corner along an edge, -1/12 across a face and across the cube
        // (by hand: the diagonal is 3 * (1/8)(1/16) * 2 * (8/3)², across the cube 3 * -(1/8)(1/16) * 2 * (4/3)²)
        let k = unit_conductance();
        for (i, row) in k.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                let apart = (0..3).filter(|&a| CORNERS[i][a] != CORNERS[j][a]).count();
                let want = [1.0 / 3.0, 0.0, -1.0 / 12.0, -1.0 / 12.0][apart];
                assert!((v - want).abs() < 1e-15, "{i} {j}: {v} vs {want}");
            }
            // one temperature throughout carries no heat
            assert!(row.iter().sum::<f64>().abs() < 1e-15);
        }
    }

    /// K u - the thermal load, for corner displacements and corner thermal strains of a unit cube.
    fn unbalanced(el: &Element, u: &[[f64; 3]; 8], thermal: &[f64; 8]) -> f64 {
        let flat: Vec<f64> = u.iter().flatten().copied().collect();
        (0..24)
            .map(|i| {
                let ku: f64 = el.stiffness[i].iter().zip(&flat).map(|(a, b)| a * b).sum();
                let ft: f64 = el.thermal_forces[i].iter().zip(thermal).map(|(a, b)| a * b).sum();
                (ku - ft).abs()
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_free_cube_expands_with_its_temperature_without_stress() {
        let el = Element::new(0.3);
        // the same thermal strain everywhere: each corner moves e times its position, balanced by the thermal load
        let e = 1e-3;
        let u: [[f64; 3]; 8] = std::array::from_fn(|i| CORNERS[i].map(|c| c as f64 * e));
        assert!(unbalanced(&el, &u, &[e; 8]) < 1e-15);
        for s in el.corner_strains(&u, &[e; 8], 1.0) {
            assert!(s.iter().all(|v| v.abs() < 1e-15), "{s:?}");
        }
        // held where it is, the cube pushes on its holds with E e / (1 - 2ν) over each face: a quarter of it per corner
        let push = e / (1.0 - 2.0 * 0.3) / 4.0;
        for (i, row) in el.thermal_forces.iter().enumerate() {
            let f: f64 = row.iter().sum::<f64>() * e;
            let outward = if CORNERS[i / 3][i % 3] == 1 { 1.0 } else { -1.0 };
            assert!((f - outward * push).abs() < 1e-15, "{i}: {f}");
        }
        // a thermal strain rising along x (e = x): the free cube takes the curved shape u = ((x² - y² - z²)/2, xy, xz), whose
        // strain is the thermal strain exactly, and the bubbles hold its curve
        let thermal: [f64; 8] = std::array::from_fn(|i| CORNERS[i][0] as f64);
        let u: [[f64; 3]; 8] = std::array::from_fn(|i| {
            let [x, y, z] = CORNERS[i].map(|c| c as f64);
            [(x * x - y * y - z * z) / 2.0, x * y, x * z]
        });
        assert!(unbalanced(&el, &u, &thermal) < 1e-14);
        for s in el.corner_strains(&u, &thermal, 1.0) {
            assert!(s.iter().all(|v| v.abs() < 1e-14), "{s:?}");
        }
    }
}
