//! Synthetic scans for the tests: numbers drawn from the fixed generator, a box to scan, and points spread over a mesh's
//! faces.

use super::{add, cross, dot, scale, sub, unit, Lcg, V};
use crate::Mesh;
use std::f64::consts::TAU;

/// A millimetre, in metres.
pub(super) const MM: f64 = 0.001;

/// A number from 0 up to 1 (not included).
pub(super) fn uniform(g: &mut Lcg) -> f64 {
    g.next() as f64 / (1u64 << 31) as f64
}

/// A number from the standard normal distribution (Box and Muller).
pub(super) fn gauss(g: &mut Lcg) -> f64 {
    (-2.0 * (1.0 - uniform(g)).ln()).sqrt() * (TAU * uniform(g)).cos()
}

/// A box from `lo` to `hi`, faces out: bottom, top, front (-y), back (+y), left (-x), right (+x).
pub(super) fn cuboid(lo: V, hi: V) -> Mesh {
    let mut m = Mesh::new();
    for z in [lo[2], hi[2]] {
        for y in [lo[1], hi[1]] {
            for x in [lo[0], hi[0]] {
                m.add_vertex([x, y, z]);
            }
        }
    }
    for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
        m.add_face(f.to_vec());
    }
    m
}

/// `count` points spread at random over the faces of `mesh` (each face takes its share by its area), each with its face's
/// outward normal.
pub(super) fn sample(mesh: &Mesh, count: usize, g: &mut Lcg) -> Vec<(V, V)> {
    let tris: Vec<[V; 3]> =
        (0..mesh.faces.len()).flat_map(|f| mesh.triangulate_face(f)).map(|t| t.map(|v| mesh.positions[v as usize])).collect();
    let normal = |t: &[V; 3]| cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let mut total = 0.0;
    let upto: Vec<f64> = tris
        .iter()
        .map(|t| {
            total += dot(normal(t), normal(t)).sqrt() / 2.0;
            total
        })
        .collect();
    (0..count)
        .map(|_| {
            let at = uniform(g) * total;
            let t = tris[upto.partition_point(|&u| u <= at).min(tris.len() - 1)];
            let (mut r, mut s) = (uniform(g), uniform(g));
            if r + s > 1.0 {
                (r, s) = (1.0 - r, 1.0 - s);
            }
            let p = add(t[0], add(scale(sub(t[1], t[0]), r), scale(sub(t[2], t[0]), s)));
            (p, unit(normal(&t)).expect("a triangle with an area"))
        })
        .collect()
}
