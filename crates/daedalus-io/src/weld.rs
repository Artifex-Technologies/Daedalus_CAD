use daedalus_core::Mesh;
use std::collections::{HashMap, HashSet};

/// Welds vertices: bit-identical ones (`default`), or (`within`) any closer than a tolerance, found through a grid of
/// tolerance-sized cells: a new point is compared with the points of the 27 cells around its own, and the first one within
/// the tolerance is used as it is. Only a point worked out ([`Welder::computed`]) moves: to a point given as it is that
/// welds to it.
#[derive(Default)]
pub(crate) struct Welder {
    tol: f64,
    exact: HashMap<[u64; 3], u32>,
    grid: HashMap<[i64; 3], Vec<u32>>,
    /// The vertices of points worked out that no point given as it is has taken the place of yet.
    computed: HashSet<u32>,
}

impl Welder {
    pub(crate) fn within(tol: f64) -> Welder {
        Welder { tol: if tol.is_finite() && tol > 0.0 { tol } else { 0.0 }, ..Welder::default() }
    }

    /// The vertex of a point given as it is (a line's end, a face's corner).
    pub(crate) fn vertex(&mut self, mesh: &mut Mesh, p: [f64; 3]) -> u32 {
        self.weld(mesh, p, false)
    }

    /// The vertex of a point worked out rather than given (along an arc or a curve): welded alike, but a point given as it is
    /// that welds to it later takes its place, so a line drawn to an arc's end keeps the very numbers it was given.
    pub(crate) fn computed(&mut self, mesh: &mut Mesh, p: [f64; 3]) -> u32 {
        self.weld(mesh, p, true)
    }

    fn cell(&self, p: [f64; 3]) -> [i64; 3] {
        p.map(|x| (x / self.tol).floor() as i64)
    }

    fn weld(&mut self, mesh: &mut Mesh, p: [f64; 3], computed: bool) -> u32 {
        if self.tol == 0.0 || !p.iter().all(|c| c.is_finite()) {
            let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
            return *self.exact.entry(key).or_insert_with(|| mesh.add_vertex(p));
        }
        let c = self.cell(p);
        let mut found = None;
        'cells: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &i in self.grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]).into_iter().flatten() {
                        let q = mesh.positions[i as usize];
                        let d2 = (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2);
                        if d2 <= self.tol * self.tol {
                            found = Some(i);
                            break 'cells;
                        }
                    }
                }
            }
        }
        if let Some(i) = found {
            // a point given takes the place of one worked out, in the cell of where it now is
            if !computed && self.computed.remove(&i) {
                let old = self.cell(mesh.positions[i as usize]);
                if let Some(v) = self.grid.get_mut(&old) {
                    v.retain(|&j| j != i);
                }
                self.grid.entry(c).or_default().push(i);
                mesh.positions[i as usize] = p;
            }
            return i;
        }
        let i = mesh.add_vertex(p);
        self.grid.entry(c).or_default().push(i);
        if computed {
            self.computed.insert(i);
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_within_the_tolerance_are_one_vertex() {
        let mut m = Mesh::new();
        let mut w = Welder::within(1e-6);
        let a = w.vertex(&mut m, [1.0, 2.0, 3.0]);
        // across a cell boundary and within the tolerance
        assert_eq!(w.vertex(&mut m, [1.0 + 4e-7, 2.0 - 4e-7, 3.0]), a);
        assert_ne!(w.vertex(&mut m, [1.0 + 2e-6, 2.0, 3.0]), a);
        // exact welding by default
        let mut e = Welder::default();
        let b = e.vertex(&mut m, [5.0, 5.0, 5.0]);
        assert_ne!(e.vertex(&mut m, [5.0 + 1e-12, 5.0, 5.0]), b);
        assert_eq!(e.vertex(&mut m, [5.0, 5.0, 5.0]), b);
    }

    #[test]
    fn a_point_given_takes_the_place_of_a_point_worked_out_near_it() {
        let mut m = Mesh::new();
        let mut w = Welder::within(1.0);
        let worked = w.computed(&mut m, [1.4, 0.0, 0.0]);
        let given = w.vertex(&mut m, [0.5, 0.0, 0.0]);
        assert_eq!(given, worked);
        assert_eq!(m.positions[given as usize], [0.5, 0.0, 0.0]);
        // it stays where it was given: neither a second point given nor one worked out moves it
        assert_eq!(w.vertex(&mut m, [0.6, 0.0, 0.0]), given);
        assert_eq!(w.computed(&mut m, [0.4, 0.0, 0.0]), given);
        assert_eq!(m.positions[given as usize], [0.5, 0.0, 0.0]);
        // and it is found from the cell it is in now: 0.9 below it, two cells from the one it was worked out in
        assert_eq!(w.vertex(&mut m, [-0.4, 0.0, 0.0]), given);
        assert_eq!(m.positions.len(), 1);
    }
}
