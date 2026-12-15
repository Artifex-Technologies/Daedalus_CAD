//! Merge Coplanar Faces on a big mesh: what merging every face would change is read from the half-edges
//! ([`HalfEdgeMesh::merge_changes`]), and the merge is made on the faces near those changes alone
//! ([`HalfEdgeMesh::merge_near`], see [`HalfEdgeMesh::edit_near`]), so a merge that joins two faces of a big mesh rebuilds
//! only the faces near them, and one that changes nothing makes no step. Reading what it changes is still one pass over every
//! face's plane and edges (about 10 ms on 100k faces).

use super::{HalfEdgeMesh, Part, NONE};
use crate::merge::{find, in_line, outline, plane_of, same_plane, Marks};
use crate::mesh::{bounds_of, tolerance_within};
use crate::Mesh;
use std::collections::BTreeMap;

/// What merging every face of a mesh would change (see [`HalfEdgeMesh::merge_changes`]).
#[derive(Debug)]
pub(crate) struct Merging {
    /// The faces it joins with the faces in their plane round them, lowest first.
    joins: Vec<usize>,
    /// A box round the corners of those faces and every point it may take out of the middle of a straight edge.
    region: [[f64; 3]; 2],
}

/// The half-edges of the loop from `start`, in order.
fn round(m: &HalfEdgeMesh, start: u32) -> impl Iterator<Item = u32> + '_ {
    let mut at = Some(start);
    std::iter::from_fn(move || {
        let h = at?;
        let next = m.half_edges[h as usize].next;
        at = (next != start).then_some(next);
        Some(h)
    })
}

impl HalfEdgeMesh {
    /// The corners of the loop from `start`, in order.
    fn corners_from(&self, start: u32) -> impl Iterator<Item = u32> + '_ {
        round(self, start).map(|h| self.half_edges[h as usize].origin)
    }

    /// What merging every face ([`crate::merge::merge_coplanar`], at the mesh's tolerance) would change, None when it would
    /// change nothing: the groups of faces in one plane that it joins (each a group whose faces carry the same colour, Hide
    /// flag and layer and whose border is one outline round any openings), and the points it takes out of the middle of
    /// straight edges. Read from the half-edges as the merge reads the faces, in a few passes over them.
    pub(crate) fn merge_changes(&self) -> Option<Merging> {
        let tol = tolerance_within(bounds_of(self.positions.iter()));
        let count = self.faces.len();
        let mut ring = Vec::new();
        let mut planes = Vec::with_capacity(count);
        for &start in &self.faces {
            ring.clear();
            ring.extend(self.corners_from(start));
            planes.push(plane_of(&self.positions, &ring));
        }
        // faces in one plane across an edge of both their outlines are one group (the merge reads the outlines alone)
        let mut outer = vec![false; self.half_edges.len()];
        for &start in &self.faces {
            round(self, start).for_each(|h| outer[h as usize] = true);
        }
        let mut parent: Vec<usize> = (0..count).collect();
        for (h, e) in self.half_edges.iter().enumerate() {
            if e.twin == NONE || (e.twin as usize) < h || !outer[h] || !outer[e.twin as usize] {
                continue;
            }
            let other = self.half_edges[e.twin as usize].face as usize;
            let (a, b) = ((e.face as usize).min(other), (e.face as usize).max(other));
            let (Some(pa), Some(pb)) = (planes[a], planes[b]) else { continue };
            if a != b && same_plane(pa, pb, self.corners_from(self.faces[b]).map(|v| self.positions[v as usize]), tol) {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra != rb {
                    parent[ra] = rb;
                }
            }
        }
        // the groups of more than one face, all of a colour, Hide flag and layer: those whose border is one outline join
        let marks = |f: usize| (self.colors.get(f).copied().flatten(), self.hide_flag(f), self.layer_of(f));
        let roots: Vec<usize> = (0..count).map(|f| find(&mut parent, f)).collect();
        let (mut size, mut same) = (vec![0u32; count], vec![true; count]);
        for (f, &r) in roots.iter().enumerate() {
            size[r] += 1;
            same[r] &= marks(f) == marks(r);
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for f in (0..count).filter(|&f| size[roots[f]] > 1 && same[roots[f]]) {
            groups.entry(roots[f]).or_default().push(f);
        }
        let mut joins = Vec::new();
        for members in groups.into_values() {
            let Some((n, _)) = planes[members[0]] else { continue };
            // their outlines as a mesh of their own
            let mut local = Mesh::new();
            let mut at = std::collections::HashMap::new();
            for &f in &members {
                let mut r = Vec::new();
                for v in self.corners_from(self.faces[f]) {
                    r.push(*at.entry(v).or_insert_with(|| local.add_vertex(self.positions[v as usize])));
                }
                local.faces.push(r);
            }
            if outline(&local, &(0..members.len()).collect::<Vec<_>>(), n, tol).is_some() {
                joins.extend(members);
            }
        }
        joins.sort_unstable();
        // a point of a face's loop goes when it has two neighbours in all (along faces' edges and loose lines), in a straight
        // run, the edges either side carrying the same marks (one on loose lines alone stays: only loops lose points)
        let mut beside = vec![[NONE; 2]; self.positions.len()];
        let mut many = vec![false; self.positions.len()];
        let mut on_loop = vec![false; self.positions.len()];
        let mut meet = |v: u32, w: u32| {
            let b = &mut beside[v as usize];
            match b.iter().position(|&x| x == w || x == NONE) {
                Some(i) => b[i] = w,
                None => many[v as usize] = true,
            }
        };
        for e in &self.half_edges {
            let w = self.half_edges[e.next as usize].origin;
            on_loop[e.origin as usize] = true;
            meet(e.origin, w);
            meet(w, e.origin);
        }
        for &[a, b] in &self.lines {
            meet(a, b);
            meet(b, a);
        }
        let p = |v: u32| self.positions[v as usize];
        let lookup: std::cell::OnceCell<Marks> = std::cell::OnceCell::new();
        let edge = |a: u32, b: u32| {
            lookup.get_or_init(|| Marks::of(&self.edge_colors, &self.edge_layers, &self.hidden_edges, &self.seams)).at(a, b)
        };
        let straight: Vec<bool> = (0..self.positions.len() as u32)
            .map(|v| {
                let [a, b] = beside[v as usize];
                on_loop[v as usize]
                    && !many[v as usize]
                    && b != NONE
                    && in_line(p(a.min(b)), p(v), p(a.max(b)), tol)
                    && edge(a, v) == edge(v, b)
            })
            .collect();
        // with no faces joined, a loop of more than three corners loses some and keeps three or more, or nothing changes
        if joins.is_empty() {
            if !straight.contains(&true) {
                return None;
            }
            let changes = (0..count).any(|f| {
                std::iter::once(self.faces[f]).chain(self.holes[f].iter().copied()).any(|start| {
                    let (mut len, mut goes) = (0, 0);
                    for v in self.corners_from(start) {
                        len += 1;
                        goes += straight[v as usize] as usize;
                    }
                    len > 3 && goes > 0 && len - goes >= 3
                })
            });
            if !changes {
                return None;
            }
        }
        // the corners of the faces joined (some lose their neighbours across the edges that go) and every point that may go
        let points = joins
            .iter()
            .flat_map(|&f| std::iter::once(self.faces[f]).chain(self.holes[f].iter().copied()))
            .flat_map(|start| self.corners_from(start))
            .chain((0..self.positions.len() as u32).filter(|&v| straight[v as usize]));
        let (lo, hi) = bounds_of(points.map(|v| &self.positions[v as usize]))?;
        Some(Merging { joins, region: [lo, hi] })
    }

    /// The merge of every face ([`crate::merge::merge_coplanar`]) made on the faces near what `merging` says it changes
    /// ([`HalfEdgeMesh::edit_near`]): there only the faces it joins join, and only a point every face and line round which
    /// is in the part may go, so it leaves what the merge of the whole mesh leaves. The part it was made on; None, and the
    /// mesh as it was, when it is not made there.
    pub(crate) fn merge_near(&mut self, merging: &Merging) -> Option<Part> {
        let near = self.edit_near(merging.region, |p, part| {
            let mut joins = vec![false; p.face_count()];
            for &f in &merging.joins {
                joins[part.of(f)?] = true;
            }
            let (lo, hi) = part.whole_within();
            let mesh = p.to_mesh();
            let inside = |v: u32| {
                let q = mesh.positions[v as usize];
                (0..3).all(|i| lo[i] <= q[i] && q[i] <= hi[i])
            };
            let (merged, _) = crate::merge::merge_marked(&mesh, mesh.tolerance(), &joins, &inside);
            *p = HalfEdgeMesh::from_mesh(&merged).ok()?;
            Some(())
        });
        near.map(|((), part)| part)
    }
}
