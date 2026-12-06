//! Mass properties of a closed solid: volume, surface area, centre of mass and mass.
//!
//! The solid is a [`Mesh`] that [`inspect`] calls a valid solid, faces pointing out. A cavity is part of the mesh with its
//! faces pointing into the cavity, so it takes its volume off. The density is uniform (mass per unit volume in the model's
//! units, metres: kilograms per cubic metre gives kilograms).

use crate::inspect::{area, cross, dot, inspect};
use crate::Mesh;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MassProperties {
    pub volume: f64,
    pub surface_area: f64,
    /// The centre of mass (the centroid, as the density is uniform).
    pub centroid: [f64; 3],
    pub mass: f64,
}

/// The mass properties of `mesh` at `density`, or None when it is not a valid solid with a volume.
pub fn mass_properties(mesh: &Mesh, density: f64) -> Option<MassProperties> {
    let report = inspect(mesh, mesh.tolerance());
    if !report.is_solid() || report.volume? <= 0.0 {
        return None;
    }
    // worked about a vertex of the model, so far from the origin the sums stay exact
    let o = mesh.positions[mesh.faces[0][0] as usize];
    let at = |v: u32| {
        let p = mesh.positions[v as usize];
        [p[0] - o[0], p[1] - o[1], p[2] - o[2]]
    };
    let (mut volume, mut moment, mut surface_area) = (0.0, [0.0; 3], 0.0);
    for f in 0..mesh.faces.len() {
        // outline minus holes, each loop a fan of tetrahedra from the origin (a hole is wound the other way, so it subtracts)
        for (i, ring) in mesh.loops(f).enumerate() {
            let a = area(&mesh.positions, ring);
            surface_area += if i == 0 { a } else { -a };
            for k in 1..ring.len() - 1 {
                let (p, q, r) = (at(ring[0]), at(ring[k]), at(ring[k + 1]));
                let v = dot(p, cross(q, r)) / 6.0;
                volume += v;
                for c in 0..3 {
                    moment[c] += v * (p[c] + q[c] + r[c]) / 4.0;
                }
            }
        }
    }
    if volume <= 0.0 {
        return None;
    }
    let centroid = [o[0] + moment[0] / volume, o[1] + moment[1] / volume, o[2] + moment[2] / volume];
    Some(MassProperties { volume, surface_area, centroid, mass: volume * density })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// An axis-aligned box from `lo` to `hi`, faces out (`inward`: faces into the box, a cavity).
    fn add_box(m: &mut Mesh, lo: [f64; 3], hi: [f64; 3], inward: bool) {
        let base = m.positions.len() as u32;
        for z in [lo[2], hi[2]] {
            for y in [lo[1], hi[1]] {
                for x in [lo[0], hi[0]] {
                    m.add_vertex([x, y, z]);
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

    #[test]
    fn a_box() {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0, 0.0, 0.0], [2.0, 3.0, 4.0], false);
        let p = mass_properties(&m, 7850.0).unwrap();
        assert!(close(p.volume, 24.0));
        assert!(close(p.surface_area, 2.0 * (6.0 + 8.0 + 12.0)));
        assert!(p.centroid.iter().zip([1.0, 1.5, 2.0]).all(|(a, b)| close(*a, b)), "{:?}", p.centroid);
        assert!(close(p.mass, 24.0 * 7850.0));
    }

    #[test]
    fn a_box_far_from_the_origin_keeps_its_centre() {
        let mut m = Mesh::new();
        add_box(&mut m, [1000.0, -2000.0, 500.0], [1002.0, -1997.0, 504.0], false);
        let p = mass_properties(&m, 1.0).unwrap();
        assert!(close(p.volume, 24.0));
        assert!(p.centroid.iter().zip([1001.0, -1998.5, 502.0]).all(|(a, b)| (a - b).abs() < 1e-6), "{:?}", p.centroid);
    }

    #[test]
    fn a_wedge() {
        // a right triangle with legs 3 (x) and 4 (y), 5 long in z: base 3 * 4 / 2 * 5 = 30
        let mut m = Mesh::new();
        for z in [0.0, 5.0] {
            for p in [[0.0, 0.0], [3.0, 0.0], [0.0, 4.0]] {
                m.add_vertex([p[0], p[1], z]);
            }
        }
        m.add_face(vec![0, 2, 1]);
        m.add_face(vec![3, 4, 5]);
        m.add_face(vec![0, 1, 4, 3]);
        m.add_face(vec![1, 2, 5, 4]);
        m.add_face(vec![2, 0, 3, 5]);
        let p = mass_properties(&m, 2.0).unwrap();
        assert!(close(p.volume, 30.0));
        assert!(close(p.surface_area, 2.0 * 6.0 + (3.0 + 4.0 + 5.0) * 5.0));
        // the triangle's centroid is a third along each leg, the middle of the length
        assert!(p.centroid.iter().zip([1.0, 4.0 / 3.0, 2.5]).all(|(a, b)| close(*a, b)), "{:?}", p.centroid);
        assert!(close(p.mass, 60.0));
    }

    #[test]
    fn a_hollow_box() {
        // 4 cube with a 2 cube cavity in the middle (its faces point into the cavity)
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [4.0; 3], false);
        add_box(&mut m, [1.0; 3], [3.0; 3], true);
        let p = mass_properties(&m, 1000.0).unwrap();
        assert!(close(p.volume, 64.0 - 8.0));
        assert!(close(p.surface_area, 96.0 + 24.0));
        assert!(p.centroid.iter().all(|&c| close(c, 2.0)), "{:?}", p.centroid);
        assert!(close(p.mass, 56_000.0));
    }

    #[test]
    fn an_off_centre_cavity_moves_the_centre_of_mass_away_from_it() {
        // a 4 cube with a 2 cube cavity off to one side, centred at 1.5 on each axis
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [4.0; 3], false);
        add_box(&mut m, [0.0; 3], [2.0; 3], true);
        // the cavity starts on the outer corner; move it in so it does not touch the skin
        m.positions.iter_mut().skip(8).for_each(|p| p.iter_mut().for_each(|c| *c += 0.5));
        let p = mass_properties(&m, 1.0).unwrap();
        // the solid's moment is the cube's less the cavity's: (64 * 2 - 8 * 1.5) / 56
        assert!(p.centroid.iter().all(|&c| close(c, (128.0 - 12.0) / 56.0)), "{:?}", p.centroid);
    }

    #[test]
    fn an_open_or_inverted_mesh_has_no_properties() {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [1.0; 3], false);
        let mut open = m.clone();
        open.faces.pop();
        assert!(mass_properties(&open, 1.0).is_none());
        let mut inside_out = m;
        inside_out.faces.iter_mut().for_each(|f| f.reverse());
        assert!(mass_properties(&inside_out, 1.0).is_none());
        assert!(mass_properties(&Mesh::new(), 1.0).is_none());
    }
}
