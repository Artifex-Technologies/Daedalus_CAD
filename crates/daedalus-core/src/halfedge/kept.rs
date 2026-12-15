//! The geometry being edited as an undo step keeps it (see `Model`'s `Snapshot`): each of the mesh's lists in chunks, a chunk
//! the same as the one at its place in the step before being that very one (an `Arc`), so a step costs the chunks the edit
//! changed, not the whole mesh. An edit that changes a few faces in place (see [`HalfEdgeMesh::edit_near`]) changes a few
//! chunks.

use super::HalfEdgeMesh;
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
    fn what_a_kept_mesh_holds_counts_the_lists_of_openings_its_faces_have() {
        let nothing = KeptMesh::keep(&HalfEdgeMesh::default(), None);
        let mesh = HalfEdgeMesh { holes: vec![vec![7; 100]], ..HalfEdgeMesh::default() };
        let kept = KeptMesh::keep(&mesh, None);
        assert_eq!(kept.bytes_apart_from(&nothing), std::mem::size_of::<Vec<u32>>() + 100 * 4);
    }
}
