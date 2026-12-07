//! The geometry being edited, split into triangles and edges, kept between edits.
//!
//! Drawing and picking need every face's triangles and the edges to draw. Splitting a model of 100 000 faces whole after each
//! edit costs more than an edit should, and an edit touches a few faces: [`SplitCache`] keeps the split of the mesh it saw
//! last and, for the next one, splits again only the faces that changed (found by their identity, see [`crate::FaceId`], and
//! compared corner for corner and by where the corners are) and adjusts the edges by what those faces take away and add. What
//! it gives is exactly what [`Mesh::face_triangles_with`] and [`Mesh::edges_to_draw`] give.

use crate::mesh::{sorted_pairs, FaceId};
use crate::Mesh;
use std::collections::HashMap;

/// Separates the loops of a face (its outline, then each hole) in [`SplitCache`]'s list of corners.
const GAP: u32 = u32::MAX;

/// What splitting whole gives: each face's triangles, and the edges to draw.
#[cfg(test)]
type Split = (Vec<Vec<[u32; 3]>>, Vec<(u32, u32)>);

/// What the edges to draw depend on besides the faces: kept to know when it changed.
#[derive(Debug, Default, PartialEq)]
struct Side {
    seams: Vec<[u32; 2]>,
    hidden_edges: Vec<[u32; 2]>,
    edge_layers: Vec<([u32; 2], u16)>,
    layers_off: Vec<u16>,
}

/// More edges than this appearing or vanishing are put together again whole, not one by one into the sorted list.
const PATCH_AT_MOST: usize = 64;

/// The split of the last mesh seen.
#[derive(Debug, Default)]
pub struct SplitCache {
    show_hidden: bool,
    /// Per face of the mesh seen: its identity, its loops of corners (from `starts[f]` to `starts[f + 1]`, a [`GAP`] between
    /// loops) and whether it was shown.
    ids: Vec<FaceId>,
    max_id: FaceId,
    starts: Vec<u32>,
    corners: Vec<u32>,
    shown: Vec<bool>,
    /// Where its vertices were.
    positions: Vec<[f64; 3]>,
    tris: Vec<Vec<[u32; 3]>>,
    /// How many faces have each edge (low, high).
    edges: HashMap<(u32, u32), u32>,
    /// The edges to draw, sorted, and what they were made from: the loose lines and what is not drawn.
    drawn: Vec<(u32, u32)>,
    /// The loose lines, sorted, and the rest of what the drawn edges depend on.
    lines: Vec<(u32, u32)>,
    side: Side,
    /// How many faces the last update split.
    pub made: usize,
}

/// The loops of face `f` of `mesh` as one list of corners, a [`GAP`] between them.
fn push_loops(mesh: &Mesh, f: usize, out: &mut Vec<u32>) {
    for (k, ring) in mesh.loops(f).enumerate() {
        if k > 0 {
            out.push(GAP);
        }
        out.extend_from_slice(ring);
    }
}

/// The edges of the loops in `list`, each as (low, high).
fn loop_edges(list: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    list.split(|&v| v == GAP)
        .flat_map(|ring| (0..ring.len()).map(move |i| (ring[i], ring[(i + 1) % ring.len()])))
        .map(|(a, b)| (a.min(b), a.max(b)))
}

impl SplitCache {
    /// Each face's triangles, as [`Mesh::face_triangles_with`] gives them for the mesh of the last [`SplitCache::update`].
    pub fn tris(&self) -> &[Vec<[u32; 3]>] {
        &self.tris
    }

    /// The edges to draw, as [`Mesh::edges_to_draw`] gives them for the mesh of the last [`SplitCache::update`].
    pub fn edges(&self) -> &[(u32, u32)] {
        &self.drawn
    }

    /// Splits `mesh` (see [`SplitCache::tris`] and [`SplitCache::edges`]), from what was kept of the mesh before where the
    /// faces are the same. A mesh whose faces have no identities is split whole.
    pub fn update(&mut self, mesh: &Mesh, show_hidden: bool) {
        let n = mesh.faces.len();
        let had = if self.show_hidden == show_hidden { self.ids.len() } else { 0 };
        let mut starts = Vec::with_capacity(n + 1);
        let mut corners: Vec<u32> = Vec::with_capacity(self.corners.len());
        let mut shown = Vec::with_capacity(n);
        for f in 0..n {
            starts.push(corners.len() as u32);
            push_loops(mesh, f, &mut corners);
            shown.push(mesh.is_shown(f, show_hidden));
        }
        starts.push(corners.len() as u32);
        let old_loops = |o: usize| &self.corners[self.starts[o] as usize..self.starts[o + 1] as usize];
        let new_loops = |f: usize| &corners[starts[f] as usize..starts[f + 1] as usize];
        // the vertices that are not where they were
        let moved: Vec<bool> = mesh.positions.iter().enumerate().map(|(i, p)| self.positions.get(i) != Some(p)).collect();
        let unchanged = |o: usize, f: usize| {
            self.shown[o] == shown[f] && old_loops(o) == new_loops(f) && new_loops(f).iter().all(|&v| v == GAP || !moved[v as usize])
        };

        // each new face against the old face with its identity: usually where it was, or a few places on from the faces
        // erased in front of it; else found in a list of them all, made once
        let mut by_id: Option<HashMap<FaceId, usize>> = None;
        let mut kept = vec![false; had];
        let mut old_tris = std::mem::take(&mut self.tris);
        let mut tris: Vec<Vec<[u32; 3]>> = Vec::with_capacity(n);
        // (a mesh seen with the other setting is no help: nothing is kept of it)
        let mut counts = if had == 0 { HashMap::new() } else { std::mem::take(&mut self.edges) };
        let (mut appeared, mut vanished) = (Vec::new(), Vec::new());
        let (mut at, mut made, mut misses) = (0usize, 0usize, 0usize);
        for (f, &is_shown) in shown.iter().enumerate() {
            let id = mesh.face_id(f);
            // (an identity above all the old ones is a new face: nothing to look for)
            let found = if id == 0 || had == 0 || id > self.max_id {
                None
            } else {
                (at..(at + 8).min(had)).find(|&o| self.ids[o] == id).or_else(|| {
                    // a face moved far (a pushed face goes to the end): a few are looked for in the list, many in a map
                    misses += 1;
                    if misses <= 16 && by_id.is_none() {
                        return self.ids.iter().position(|&x| x == id);
                    }
                    let map = by_id.get_or_insert_with(|| self.ids.iter().enumerate().map(|(o, &id)| (id, o)).collect());
                    map.get(&id).copied()
                })
            };
            match found.filter(|&o| !kept[o] && unchanged(o, f)) {
                Some(o) => {
                    kept[o] = true;
                    tris.push(std::mem::take(&mut old_tris[o]));
                    at = o + 1;
                }
                None => {
                    if let Some(o) = found {
                        at = o + 1;
                    }
                    made += 1;
                    tris.push(if is_shown { mesh.triangulate_face(f) } else { Vec::new() });
                    for e in loop_edges(new_loops(f)) {
                        let c = counts.entry(e).or_default();
                        *c += 1;
                        if *c == 1 {
                            appeared.push(e);
                        }
                    }
                }
            }
        }
        // the old faces that are gone or changed take their edges away
        for o in (0..had).filter(|&o| !kept[o]) {
            for e in loop_edges(old_loops(o)) {
                if let Some(c) = counts.get_mut(&e) {
                    *c -= 1;
                    if *c == 0 {
                        counts.remove(&e);
                        vanished.push(e);
                    }
                }
            }
        }
        // the edges to draw: the faces' and the loose lines, as `Mesh::all_edges` has them, less what is hidden
        let side = Side {
            seams: mesh.seams.clone(),
            hidden_edges: mesh.hidden_edges.clone(),
            edge_layers: mesh.edge_layers.clone(),
            layers_off: mesh.layers_off.clone(),
        };
        let lines = sorted_pairs(mesh.lines.iter().copied());
        // the loose lines that came or went count like edges of faces that did
        let line_changes = |from: &[(u32, u32)], not_in: &[(u32, u32)]| -> Vec<(u32, u32)> {
            from.iter().copied().filter(|e| not_in.binary_search(e).is_err()).collect()
        };
        let (new_lines, old_lines) =
            if had > 0 { (line_changes(&lines, &self.lines), line_changes(&self.lines, &lines)) } else { Default::default() };
        if had > 0 && side == self.side && appeared.len() + vanished.len() + new_lines.len() + old_lines.len() <= PATCH_AT_MOST {
            // nothing hidden changed: the few edges that came or went are put in or taken out of the sorted list
            let hidden = mesh.not_drawn(show_hidden);
            for e in vanished.iter().chain(&old_lines).filter(|e| !counts.contains_key(e) && lines.binary_search(e).is_err()) {
                if let Ok(i) = self.drawn.binary_search(e) {
                    self.drawn.remove(i);
                }
            }
            for e in appeared.iter().chain(&new_lines).filter(|e| hidden.binary_search(e).is_err()) {
                if let Err(i) = self.drawn.binary_search(e) {
                    self.drawn.insert(i, *e);
                }
            }
        } else {
            let mut keys: Vec<(u32, u32)> = counts.keys().copied().collect();
            keys.sort_unstable();
            self.drawn = mesh.drawn_from(merge(keys.into_iter(), lines.iter().copied()).into_iter(), show_hidden);
        }
        (self.side, self.lines) = (side, lines);

        self.positions.clone_from(&mesh.positions);
        self.ids = (0..n).map(|f| mesh.face_id(f)).collect();
        self.max_id = self.ids.iter().copied().max().unwrap_or(0);
        (self.starts, self.corners, self.shown) = (starts, corners, shown);
        self.show_hidden = show_hidden;
        self.edges = counts;
        self.made = made;
        self.tris = tris;
    }
}

/// Two sorted lists as one, each pair once.
fn merge(a: impl Iterator<Item = (u32, u32)>, b: impl Iterator<Item = (u32, u32)>) -> Vec<(u32, u32)> {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    let mut out = Vec::new();
    loop {
        let next = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => match x.cmp(y) {
                std::cmp::Ordering::Less => a.next(),
                std::cmp::Ordering::Greater => b.next(),
                std::cmp::Ordering::Equal => {
                    b.next();
                    a.next()
                }
            },
            (Some(_), None) => a.next(),
            (None, Some(_)) => b.next(),
            (None, None) => break,
        };
        out.extend(next);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Model;

    /// What splitting `mesh` whole gives.
    fn whole(mesh: &Mesh, show_hidden: bool) -> Split {
        (mesh.face_triangles_with(show_hidden), mesh.edges_to_draw(show_hidden))
    }

    /// `cache` gives what splitting whole gives, with hidden faces shown or not; returns how many faces it split.
    fn same(cache: &mut SplitCache, mesh: &Mesh, show_hidden: bool) -> usize {
        cache.update(mesh, show_hidden);
        assert_eq!((cache.tris().to_vec(), cache.edges().to_vec()), whole(mesh, show_hidden), "show_hidden {show_hidden}");
        cache.made
    }

    fn sheet(n: u32) -> Model {
        let mut mesh = Mesh::new();
        for j in 0..=n {
            for i in 0..=n {
                mesh.add_vertex([i as f64, j as f64, 0.0]);
            }
        }
        for j in 0..n {
            for i in 0..n {
                let at = |i: u32, j: u32| j * (n + 1) + i;
                mesh.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        Model::from_mesh(crate::HalfEdgeMesh::from_mesh(&mesh).unwrap())
    }

    #[test]
    fn an_edit_splits_only_the_faces_it_changed() {
        let mut m = sheet(10);
        let mut cache = SplitCache::default();
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 100, "the first time everything is split");
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 0, "and nothing the second");
        m.paint(&[7], Some([9, 9, 9].into())).unwrap();
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 0, "a colour changes no triangle");
        // a face erased in front of the rest moves every number after it
        m.erase_face(3).unwrap();
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 0);
        // a line across a face splits it in two, and the faces above it and below take the new corners on their edges
        m.add_line([0.5, 0.0, 0.0], [0.5, 1.0, 0.0]).unwrap();
        let made = same(&mut cache, &m.mesh().to_mesh(), false);
        assert!((2..=3).contains(&made), "{made}");
        // a push/pull takes a face out and puts the walls in
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_vertices(f).len() == 4).unwrap();
        m.push_pull(top, 1.0).unwrap();
        let made = same(&mut cache, &m.mesh().to_mesh(), false);
        assert!(made <= 12, "{made}");
        assert!(m.undo() && m.undo());
        let made = same(&mut cache, &m.mesh().to_mesh(), false);
        assert!(made <= 4, "undoing two steps splits what they put back, not all of it: {made}");
    }

    #[test]
    fn a_moved_corner_splits_the_faces_round_it_and_hidden_faces_come_and_go() {
        let mut m = sheet(6);
        let mut cache = SplitCache::default();
        same(&mut cache, &m.mesh().to_mesh(), false);
        let corner = m.mesh().face_vertices(14)[0];
        m.transform_all(&[corner], &[], &crate::scene::Xform::translation([0.0, 0.0, 0.5])).unwrap();
        let made = same(&mut cache, &m.mesh().to_mesh(), false);
        assert!((1..=4).contains(&made), "{made}");
        m.hide(&[2, 3], &[], &[]).unwrap();
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 2, "a hidden face has no triangles");
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), true), 36, "with Hidden Geometry on everything is split again");
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), true), 0);
        assert_eq!(same(&mut cache, &m.mesh().to_mesh(), false), 36);
        m.unhide_all();
        same(&mut cache, &m.mesh().to_mesh(), false);
    }

    #[test]
    fn lines_seams_hidden_edges_layers_and_meshes_without_identities_come_out_the_same() {
        let mut m = sheet(4);
        m.add_line([9.0, 9.0, 0.0], [9.0, 12.0, 0.0]).unwrap();
        let l = m.add_layer("Other").unwrap();
        m.assign_layer(&[1], &[], &[], l).unwrap();
        m.hide(&[], &[[0, 1]], &[]).unwrap();
        let mut cache = SplitCache::default();
        for show in [false, true] {
            same(&mut cache, &m.mesh().to_mesh(), show);
        }
        m.set_layer_visible(l, false).unwrap();
        for show in [false, true, false] {
            same(&mut cache, &m.mesh().to_mesh(), show);
        }
        let mut mesh = m.mesh().to_mesh();
        mesh.seams.push([5, 6]);
        mesh.face_ids.clear();
        assert_eq!(same(&mut cache, &mesh, false), mesh.faces.len(), "no identities: split whole");
        mesh.face_ids = vec![0; 3];
        same(&mut cache, &mesh, false);
    }

    #[test]
    fn a_run_of_edits_and_undos_always_gives_what_splitting_whole_gives() {
        let mut m = sheet(7);
        let mut cache = SplitCache::default();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = |k: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % k.max(1) as u64) as usize
        };
        for step in 0..120 {
            let faces = m.mesh().face_count();
            let f = next(faces);
            let _ = match next(9) {
                0 => m.paint(&[f], Some([next(255) as u8, 1, 2].into())),
                1 => m.erase_face(f),
                2 => m.push_pull(f, 0.5).map(|_| ()),
                3 => m.push_pull(f, -0.25).map(|_| ()),
                4 => {
                    let (a, b) = (next(8) as f64, next(8) as f64);
                    m.add_line([a, 0.0, 0.0], [a, b, 0.0]).map(|_| ())
                }
                5 => m.hide(&[f], &[], &[]).map(|_| ()),
                6 => m.merge_coplanar().map(|_| ()),
                7 => {
                    m.undo();
                    Ok(())
                }
                _ => {
                    m.redo();
                    Ok(())
                }
            };
            if m.mesh().face_count() == 0 {
                m = sheet(5);
            }
            let mesh = m.mesh().to_mesh();
            for show in [step % 2 == 0, step % 3 == 0] {
                same(&mut cache, &mesh, show);
            }
        }
    }
}
