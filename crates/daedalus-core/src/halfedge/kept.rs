//! The geometry being edited as an undo step keeps it (see `Model`'s `Snapshot`): each of the mesh's lists in chunks, a chunk
//! the same as the one at its place in the step before being that very one (an `Arc`), so a step costs the chunks the edit
//! changed, not the whole mesh. An edit that changes a few faces in place (see [`HalfEdgeMesh::edit_near`]) changes a few
//! chunks.

use super::HalfEdgeMesh;
use crate::VertexId;
use std::collections::HashSet;
use std::sync::Arc;

/// How many items a chunk holds.
const CHUNK: usize = 512;

/// A list kept in chunks of [`CHUNK`] items, the last one maybe shorter.
#[derive(Debug, Clone)]
struct Chunks<T> {
    len: usize,
    parts: Vec<Arc<[T]>>,
}

impl<T: Clone + PartialEq> Chunks<T> {
    /// `now` in chunks, each the one `old` holds at its place when that one is the same.
    fn keep(now: &[T], old: Option<&Chunks<T>>) -> Self {
        let parts = now
            .chunks(CHUNK)
            .enumerate()
            .map(|(i, c)| match old.and_then(|o| o.parts.get(i)) {
                Some(p) if **p == *c => p.clone(),
                _ => Arc::from(c),
            })
            .collect();
        Chunks { len: now.len(), parts }
    }

    /// Whether every chunk is the one `other` holds.
    fn same(&self, other: &Self) -> bool {
        self.len == other.len && self.parts.iter().zip(&other.parts).all(|(a, b)| Arc::ptr_eq(a, b))
    }

    /// Puts the list into `live`, copying only the chunks that differ from what it holds.
    fn put(&self, live: &mut Vec<T>) {
        live.truncate(self.len);
        for (i, p) in self.parts.iter().enumerate() {
            let at = i * CHUNK;
            match live.get_mut(at..at + p.len()) {
                Some(have) => {
                    if *have != **p {
                        have.clone_from_slice(p);
                    }
                }
                None => {
                    live.truncate(at);
                    live.extend_from_slice(p);
                }
            }
        }
    }

    fn to_vec(&self) -> Vec<T> {
        let mut v = Vec::with_capacity(self.len);
        for p in &self.parts {
            v.extend_from_slice(p);
        }
        v
    }

    /// Item `i`, if the list is that long.
    fn get(&self, i: usize) -> Option<&T> {
        self.parts.get(i / CHUNK)?.get(i % CHUNK)
    }

    /// Item `i` (as `list[i]`).
    fn item(&self, i: usize) -> &T {
        &self.parts[i / CHUNK][i % CHUNK]
    }

    /// The items in order, read where they are kept.
    fn iter(&self) -> impl Iterator<Item = &T> {
        self.parts.iter().flat_map(|p| p.iter())
    }

    /// The numbers of the chunks where `now` differs from this list (a chunk either lacks differs).
    fn differing(&self, now: &[T]) -> Vec<usize> {
        let count = self.parts.len().max(now.len().div_ceil(CHUNK));
        (0..count).filter(|&i| self.parts.get(i).map(|p| &**p) != now.chunks(CHUNK).nth(i)).collect()
    }

    /// The chunks not shared with `other` (for the tests: what a step copies).
    #[cfg(test)]
    fn apart_from<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'a [T]> {
        self.parts.iter().filter(|p| !other.parts.iter().any(|q| Arc::ptr_eq(p, q))).map(|p| &**p)
    }
}

/// Runs `$do` for each list of the mesh, by its field's name.
macro_rules! each_list {
    ($do:ident) => {
        $do!(
            positions,
            half_edges,
            faces,
            holes,
            lines,
            seams,
            colors,
            hidden,
            hidden_edges,
            face_layers,
            edge_layers,
            layers_off,
            edge_colors,
            face_ids,
            vertex_ids
        )
    };
}

/// A [`HalfEdgeMesh`] as an undo step keeps it: a list for each of its fields.
#[derive(Debug, Clone)]
pub(crate) struct KeptMesh {
    positions: Chunks<[f64; 3]>,
    half_edges: Chunks<super::HalfEdge>,
    faces: Chunks<u32>,
    holes: Chunks<Vec<u32>>,
    lines: Chunks<[u32; 2]>,
    seams: Chunks<[u32; 2]>,
    colors: Chunks<Option<crate::Paint>>,
    hidden: Chunks<bool>,
    hidden_edges: Chunks<[u32; 2]>,
    face_layers: Chunks<u16>,
    edge_layers: Chunks<([u32; 2], u16)>,
    layers_off: Chunks<u16>,
    edge_colors: Chunks<([u32; 2], [u8; 3])>,
    face_ids: Chunks<crate::FaceId>,
    vertex_ids: Chunks<crate::VertexId>,
}

impl KeptMesh {
    /// `now` as a step keeps it, sharing with `old` (the step before) every chunk that is the same.
    pub(crate) fn keep(now: &HalfEdgeMesh, old: Option<&KeptMesh>) -> Self {
        macro_rules! keep {
            ($($f:ident),*) => { KeptMesh { $($f: Chunks::keep(&now.$f, old.map(|o| &o.$f)),)* } };
        }
        each_list!(keep)
    }

    /// Whether every chunk is the one `other` holds: the same mesh, nothing copied.
    pub(crate) fn same(&self, other: &KeptMesh) -> bool {
        macro_rules! same {
            ($($f:ident),*) => { $(self.$f.same(&other.$f))&&* };
        }
        each_list!(same)
    }

    /// Puts the mesh kept into `live`, copying only what differs.
    pub(crate) fn put(&self, live: &mut HalfEdgeMesh) {
        macro_rules! put {
            ($($f:ident),*) => {{ $(self.$f.put(&mut live.$f);)* }};
        }
        each_list!(put);
    }

    /// The edges of the faces and the loose lines with an end whose identity is one of `ids` (sorted), each by its ends'
    /// identities, the lower first (as [`HalfEdgeMesh::edge_id`] knows it), sorted, each once. Read where the chunks keep
    /// them, in one pass over the corners, the half-edges and the lines (the mesh has no list of the half-edges at a
    /// corner): the mesh is not made again.
    pub(crate) fn edges_at(&self, ids: &[VertexId]) -> Vec<[VertexId; 2]> {
        let mut at = vec![false; self.positions.len];
        for (a, id) in at.iter_mut().zip(self.vertex_ids.iter()) {
            *a = ids.binary_search(id).is_ok();
        }
        let is_at = |v: u32| at.get(v as usize).copied().unwrap_or(false);
        let he = |h: u32| self.half_edges.item(h as usize);
        let mut ends: Vec<[u32; 2]> = self.lines.iter().copied().filter(|l| l.iter().any(|&v| is_at(v))).collect();
        for (h, e) in self.half_edges.iter().enumerate().filter(|(_, e)| is_at(e.origin)) {
            // the edge from the corner and the one into it, the half-edge before round its loop (an edge of one face alone
            // has a half-edge from one of its ends only)
            let h = h as u32;
            let mut before = h;
            while he(before).next != h {
                before = he(before).next;
            }
            ends.extend([[e.origin, he(e.next).origin], [he(before).origin, e.origin]]);
        }
        let id = |v: u32| self.vertex_ids.get(v as usize).copied().unwrap_or(0);
        let mut edges: Vec<[VertexId; 2]> = ends
            .into_iter()
            .map(|[a, b]| {
                let (x, y) = (id(a), id(b));
                [x.min(y), x.max(y)]
            })
            .collect();
        edges.sort_unstable();
        edges.dedup();
        edges
    }

    /// Whether `now`, the geometry an edit made from this one left, may hold a face or a loose line the edit made that is
    /// still on Layer0 (see [`crate::settle::made`]): false only when it holds none, no face with an identity this lacks
    /// and no line between corners no edge of this joined. Read from the chunks that differ (one that is the same holds
    /// what it held: an identity names one face and one corner) and, for the lines that may be new, from the edges of this
    /// at their ends ([`KeptMesh::edges_at`]).
    pub(crate) fn may_have_made(&self, now: &HalfEdgeMesh) -> bool {
        let changed = self.face_ids.differing(&now.face_ids);
        let old: HashSet<crate::FaceId> =
            changed.iter().filter_map(|&i| self.face_ids.parts.get(i)).flat_map(|p| p.iter().copied()).collect();
        let made = |&i: &usize| {
            let faces = (i * CHUNK..now.face_ids.len().min((i + 1) * CHUNK)).filter(|&f| !old.contains(&now.face_ids[f]));
            faces.into_iter().any(|f| now.layer_of(f) == 0)
        };
        if changed.iter().any(made) {
            return true;
        }
        // lines: one in a chunk that changed, or with an end whose identity is in one or that has none
        let lines: HashSet<usize> = self.lines.differing(&now.lines).into_iter().collect();
        let corners: HashSet<usize> = self.vertex_ids.differing(&now.vertex_ids).into_iter().collect();
        let renamed = |v: u32| corners.contains(&(v as usize / CHUNK)) || now.vertex_id(v) == 0;
        let ends: Vec<[VertexId; 2]> = (0..now.lines.len())
            .filter(|&i| lines.contains(&(i / CHUNK)) || now.lines[i].iter().any(|&v| renamed(v)))
            .map(|i| now.lines[i])
            .filter(|&[a, b]| now.edge_layer(a, b) == 0)
            .map(|e| now.edge_id(e))
            .collect();
        if ends.iter().any(|e| e[0] == 0) {
            return true;
        }
        let mut ids: Vec<VertexId> = ends.iter().flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let there: HashSet<[VertexId; 2]> = if ids.is_empty() { HashSet::new() } else { self.edges_at(&ids).into_iter().collect() };
        ends.iter().any(|e| !there.contains(e))
    }

    /// The mesh kept, as a mesh of its own.
    pub(crate) fn mesh(&self) -> HalfEdgeMesh {
        macro_rules! whole {
            ($($f:ident),*) => { HalfEdgeMesh { $($f: self.$f.to_vec(),)* } };
        }
        each_list!(whole)
    }

    /// The bytes of the chunks this holds that `other` does not share, with the lists of openings their faces have (for the
    /// tests: what a step costs).
    #[cfg(test)]
    pub(crate) fn bytes_apart_from(&self, other: &KeptMesh) -> usize {
        macro_rules! bytes {
            ($($f:ident),*) => { 0 $(+ self.$f.apart_from(&other.$f).map(std::mem::size_of_val).sum::<usize>())* };
        }
        let openings: usize = self.holes.apart_from(&other.holes).flatten().map(|h| std::mem::size_of_val(h.as_slice())).sum();
        each_list!(bytes) + openings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_list_shares_the_chunks_that_did_not_change_and_puts_back_only_the_others() {
        let a: Vec<u32> = (0..2000).collect();
        let first = Chunks::keep(&a, None);
        let mut b = a.clone();
        b[700] = 0;
        let second = Chunks::keep(&b, Some(&first));
        let shared = |i: usize| Arc::ptr_eq(&first.parts[i], &second.parts[i]);
        assert!(shared(0) && !shared(1) && shared(2) && shared(3), "only the chunk with item 700 is new");
        assert_eq!(second.apart_from(&first).map(std::mem::size_of_val).sum::<usize>(), CHUNK * 4);
        // put back over a longer and over a shorter list
        let mut live = b.clone();
        live.extend([7, 8, 9]);
        first.put(&mut live);
        assert_eq!(live, a);
        live.truncate(10);
        second.put(&mut live);
        assert_eq!(live, b);
        assert_eq!(second.to_vec(), b);
    }

    #[test]
    fn the_edges_at_some_corners_are_read_from_the_chunks_as_the_mesh_has_them() {
        // a strip of 600 squares (its lists run over several chunks) and a loose line from its last corner
        let mut m = crate::Mesh::new();
        for i in 0..=600 {
            m.add_vertex([i as f64, 0.0, 0.0]);
            m.add_vertex([i as f64, 1.0, 0.0]);
        }
        for i in 0..600 {
            m.add_face(vec![2 * i, 2 * i + 2, 2 * i + 3, 2 * i + 1]);
        }
        let end = m.add_vertex([601.0, 2.0, 0.0]);
        m.lines.push([1201, end]);
        let mesh = HalfEdgeMesh::from_mesh(&m).unwrap();
        let kept = KeptMesh::keep(&mesh, None);
        // a corner on the strip's end, one in its middle, the line's end on it, and one that is no corner of it
        let mut ids: Vec<VertexId> = [0, 600, 1201].iter().map(|&v| mesh.vertex_id(v)).chain([VertexId::MAX]).collect();
        ids.sort_unstable();
        let mut edges: Vec<[VertexId; 2]> = mesh
            .to_mesh()
            .all_edges()
            .into_iter()
            .map(|(a, b)| mesh.edge_id([a, b]))
            .filter(|e| e.iter().any(|id| ids.contains(id)))
            .collect();
        edges.sort_unstable();
        assert_eq!(edges.len(), 2 + 3 + 3);
        assert_eq!(kept.edges_at(&ids), edges);
    }

    #[test]
    fn what_a_kept_mesh_holds_counts_the_lists_of_openings_its_faces_have() {
        let nothing = KeptMesh::keep(&HalfEdgeMesh::default(), None);
        let mesh = HalfEdgeMesh { holes: vec![vec![7; 100]], ..HalfEdgeMesh::default() };
        let kept = KeptMesh::keep(&mesh, None);
        assert_eq!(kept.bytes_apart_from(&nothing), std::mem::size_of::<Vec<u32>>() + 100 * 4);
    }
}
