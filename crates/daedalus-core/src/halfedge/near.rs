//! Edits made on a part of the mesh (see [`HalfEdgeMesh::edit_near`]): the faces round where an edit works are taken out as a
//! small mesh of their own, edited there by the very code that edits a whole mesh, and put back in their places, so an edit
//! of a few faces in a big mesh costs what it touches and changes the mesh's lists only there.

use super::{Bounds, HalfEdge, HalfEdgeMesh, NONE};
use crate::mesh::{bounds_of, fresh_vertex_id, tolerance_within, with_around};
use crate::{FaceId, Mesh, VertexId};
use std::collections::{HashMap, HashSet};

/// A mesh with fewer faces than this is edited whole: taking a part out would not pay.
const SMALL: usize = 1000;

/// How far round the box an edit works in a part reaches, in tolerances. Every test an edit makes is within a few tolerances
/// (the widest, a push's slack, is 100) of what it touches: the faces in the box (see [`HalfEdgeMesh::edit_near`]).
const REACH: f64 = 1000.0;

/// The faces taken out of a mesh for an edit made on them alone ([`HalfEdgeMesh::edit_near`]), and where they went back.
#[derive(Debug)]
pub(crate) struct Part {
    /// Face k of the part was face `faces[k]` of the mesh (lowest first, as they were ordered in the mesh), and corner k of
    /// the part corner `verts[k]` (lowest first).
    faces: Vec<usize>,
    verts: Vec<u32>,
    /// Face k of the part, once edited, is face `placed[k]` of the mesh.
    placed: Vec<usize>,
    /// The box in which every corner of the mesh has all its faces and lines in the part.
    round: Bounds,
    /// The identities the part gave the corners that had none (see `Taken::ids`), sorted.
    given: Vec<VertexId>,
    /// The part as it was taken out, its corners known as the mesh knew them (one the part gave an identity by none), and
    /// the part as the edit left it.
    was: Mesh,
    now: HalfEdgeMesh,
    /// Corner k of the edited part is corner `corners[k]` of the mesh.
    corners: Vec<u32>,
    /// The edges of the part as it was (by their ends' identities) that faces outside it share, and the corners of the part
    /// the edit left unused that the mesh keeps (lines or faces outside it use them), by identity, where they are.
    shared: Vec<[VertexId; 2]>,
    stayed: Vec<(VertexId, [f64; 3])>,
}

impl Part {
    /// The number face `f` of the mesh has in the part, if it is in it.
    pub(crate) fn of(&self, f: usize) -> Option<usize> {
        self.faces.binary_search(&f).ok()
    }

    /// The number face `k` of the edited part has in the mesh.
    pub(crate) fn placed(&self, k: usize) -> usize {
        self.placed[k]
    }

    /// The box in which every corner of the mesh has all its faces and lines in the part: a search along lines and edges
    /// that stays in it goes as it would on the whole mesh.
    pub(crate) fn whole_within(&self) -> Bounds {
        self.round
    }

    /// Whether `id` is one the part gave a corner that had none: on the whole mesh that corner is known by none while it is
    /// edited, so what an edit says of it by identity (a push's welds) is left out, as there.
    pub(crate) fn gave(&self, id: VertexId) -> bool {
        self.given.binary_search(&id).is_ok()
    }

    /// The number corner `v` of the mesh has in the part, if it is one of its corners.
    pub(crate) fn corner_of(&self, v: u32) -> Option<u32> {
        self.verts.binary_search(&v).ok().map(|k| k as u32)
    }

    /// Whether every face of the part that the edit took away (its identity gone from `now`, the part as edited) lay where
    /// the part holds every face round its corners ([`Part::whole_within`]): what went with it then went as on the whole
    /// mesh (the faces across its edges are in the part).
    pub(crate) fn took_within(&self, now: &HalfEdgeMesh) -> bool {
        let left: HashSet<FaceId> = now.face_ids.iter().copied().collect();
        (0..self.was.faces.len())
            .filter(|&k| !left.contains(&self.was.face_id(k)))
            .all(|k| bounds_of(self.was.faces[k].iter().map(|&v| &self.was.positions[v as usize])).is_some_and(|b| meet(b, self.round)))
    }

    /// What the edit made on the part that is still on Layer0 ([`crate::settle::made`] of the part as it was and as it is):
    /// its faces, and the loose lines and edges it made, by their numbers in the mesh. What lies outside the part is as it
    /// was, so this is what the same edit made on the whole mesh made. `tol`: the mesh's tolerance, ten times over.
    pub(crate) fn made_on_layer0(&self, tol: f64) -> (Vec<usize>, Vec<[u32; 2]>) {
        let outside = crate::settle::Outside { kept: &self.shared, at: &self.stayed };
        let (faces, edges) = crate::settle::made(&self.was, &self.now.to_mesh(), outside, tol);
        (faces.into_iter().map(|k| self.placed[k]).collect(), edges.into_iter().map(|e| e.map(|v| self.corners[v as usize])).collect())
    }
}

/// Item `i` of a list that may be shorter than the faces it describes (the rest are `none`).
fn item<T: Copy>(list: &[T], i: usize, none: T) -> T {
    list.get(i).copied().unwrap_or(none)
}

/// Sets item `i` of such a list.
fn set_item<T: Copy + PartialEq>(list: &mut Vec<T>, i: usize, x: T, none: T) {
    if list.len() <= i {
        if x == none {
            return;
        }
        list.resize(i + 1, none);
    }
    list[i] = x;
}

/// Such a list for `len` faces, without the `none` items at its end.
fn trim<T: PartialEq>(list: &mut Vec<T>, len: usize, none: T) {
    list.truncate(len);
    while list.last() == Some(&none) {
        list.pop();
    }
}

/// `list` without the items `handed` marks, then `new`.
fn swap_in<T>(list: &mut Vec<T>, handed: &[bool], new: impl Iterator<Item = T>) {
    let mut marks = handed.iter();
    list.retain(|_| !marks.next().copied().unwrap_or(false));
    list.extend(new);
}

/// Whether the boxes `a` and `b` meet.
fn meet(a: Bounds, b: Bounds) -> bool {
    (0..3).all(|i| a.0[i] <= b.1[i] && a.1[i] >= b.0[i])
}

/// The box round the boxes `a` and `b`.
fn hull(a: Bounds, b: Bounds) -> Bounds {
    ([0, 1, 2].map(|i| a.0[i].min(b.0[i])), [0, 1, 2].map(|i| a.1[i].max(b.1[i])))
}

/// An undirected edge, the lower end first.
fn key([a, b]: [u32; 2]) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// What a part was taken out with, to put the edited part back.
struct Taken {
    /// The part's faces (mesh numbers, lowest first) and corners (mesh numbers, lowest first).
    faces: Vec<usize>,
    verts: Vec<u32>,
    /// The identity each corner goes by in the part: its own, or a new one when it has none, which it keeps if the part
    /// is put back.
    ids: Vec<VertexId>,
    /// The loose lines handed to the part (their numbers, lowest first).
    lines: Vec<usize>,
    /// The box round the faces where the edit works: every face and line meeting it is in the part.
    round: Bounds,
    /// Which of the seams, hidden edges, edge layers and edge colours were handed to it.
    seams: Vec<bool>,
    hidden_edges: Vec<bool>,
    edge_layers: Vec<bool>,
    edge_colors: Vec<bool>,
}

impl HalfEdgeMesh {
    /// Makes an edit on a part of the mesh. The faces whose outline's box meets `region` (where the edit works, grown by
    /// [`REACH`] tolerances), the faces in the box round those (grown the same), the faces across the edges of all of them, the
    /// loose lines in that box and every corner where the edit works are taken out as a mesh of their own, with their
    /// colours, layers, Hide flags, identities and edge marks; `op` edits that, by the code
    /// that edits a whole mesh (the tolerance is still the whole mesh's: see [`with_around`]), and what it leaves is put back:
    /// a face that kept its identity in its own place, a new face in the place of one that went, then after the last face; a
    /// place left over takes the last face. A corner the edit left unused (a push drops them) goes, the last corner taking its
    /// place; the rest keep their numbers. So the edit costs what it touches, and an undo step copies little ([`super::KeptMesh`]).
    ///
    /// None, and the mesh as it was, when the mesh is small, the part would be a large share of it, or `op` returns None: it
    /// failed, or the edit needs more than the part (a search for a loop of lines that goes past it). The caller then makes the
    /// edit on the whole mesh, which also gives the error. `op` gets the part and its faces' numbers in the mesh ([`Part`]).
    pub(crate) fn edit_near<R>(
        &mut self,
        region: [[f64; 3]; 2],
        op: impl FnOnce(&mut HalfEdgeMesh, &Part) -> Option<R>,
    ) -> Option<(R, Part)> {
        let count = self.faces.len();
        if count < SMALL {
            return None;
        }
        let taken = self.take(region)?;
        let (mut part, mut was) = self.part(&taken)?;
        // the part's tolerance takes in the bounds of everything else
        let mut k = 0;
        let rest = self.positions.iter().enumerate().filter(|&(v, _)| {
            let inside = taken.verts.get(k) == Some(&(v as u32));
            k += inside as usize;
            !inside
        });
        let around = bounds_of(rest.map(|(_, p)| p));
        let mut given: Vec<VertexId> =
            taken.verts.iter().zip(&taken.ids).filter(|&(&v, _)| self.vertex_id(v) == 0).map(|(_, &id)| id).collect();
        given.sort_unstable();
        for id in &mut was.vertex_ids {
            if given.binary_search(id).is_ok() {
                *id = 0;
            }
        }
        let mut info = Part {
            faces: taken.faces.clone(),
            verts: taken.verts.clone(),
            placed: Vec::new(),
            round: taken.round,
            given,
            was,
            now: HalfEdgeMesh::default(),
            corners: Vec::new(),
            shared: Vec::new(),
            stayed: Vec::new(),
        };
        let done = with_around(around, || op(&mut part, &info))?;
        self.put_back(&part, &taken, &mut info)?;
        info.now = part;
        Some((done, info))
    }

    /// What a part round `region` takes out (see [`HalfEdgeMesh::edit_near`]); None when it would be a large share of the
    /// mesh or a face of it has no identity of its own.
    fn take(&self, region: [[f64; 3]; 2]) -> Option<Taken> {
        let tol = tolerance_within(bounds_of(self.positions.iter()));
        // a line's own tolerance grows with its length (`line_tolerance`)
        let span = (0..3).map(|i| (region[1][i] - region[0][i]).powi(2)).sum::<f64>().sqrt();
        let grow = REACH * tol.max(span * 1e-7);
        let widen = |(lo, hi): Bounds| -> Bounds { (lo.map(|c| c - grow), hi.map(|c| c + grow)) };
        let area = widen((region[0], region[1]));
        let boxes: Vec<Bounds> = self.faces.iter().map(|&start| self.loop_box(start)).collect();
        // the faces round where the edit works, then every face in the box round them: what a push leaves tidied reaches that
        // far (a face lying back to back on one of them is taken apart from it once the push lands a corner on it, a corner
        // lying along one of its edges is put into that edge), and a face the push stretches stays in it
        let round = widen(boxes.iter().filter(|&&b| meet(b, area)).fold(area, |a, &b| hull(a, b)));
        let mut faces: Vec<usize> = (0..self.faces.len()).filter(|&f| meet(boxes[f], round)).collect();
        if faces.len() * 4 > self.faces.len() {
            return None;
        }
        let mut beside = Vec::new();
        for &f in &faces {
            for &start in std::iter::once(&self.faces[f]).chain(&self.holes[f]) {
                for h in self.walk(start) {
                    let t = self.half_edges[h as usize].twin;
                    if t != NONE {
                        beside.push(self.half_edges[t as usize].face as usize);
                    }
                }
            }
        }
        faces.extend(beside);
        faces.sort_unstable();
        faces.dedup();
        if faces.len() * 4 > self.faces.len() {
            return None;
        }
        let mut ids = HashSet::new();
        if !faces.iter().all(|&f| self.face_ids[f] != 0 && ids.insert(self.face_ids[f])) {
            return None;
        }
        let lines: Vec<usize> = (0..self.lines.len())
            .filter(|&i| {
                let [a, b] = self.lines[i].map(|v| self.positions[v as usize]);
                meet(bounds_of([a, b].iter()).expect("two ends"), round)
            })
            .collect();
        let mut verts: Vec<u32> = faces
            .iter()
            .flat_map(|&f| std::iter::once(self.faces[f]).chain(self.holes[f].iter().copied()))
            .flat_map(|start| self.walk(start))
            .map(|h| self.half_edges[h as usize].origin)
            .chain(lines.iter().flat_map(|&i| self.lines[i]))
            .chain((0..self.positions.len() as u32).filter(|&v| meet((self.positions[v as usize], self.positions[v as usize]), area)))
            .collect();
        verts.sort_unstable();
        verts.dedup();
        // every corner of the part is known by its identity when it comes back
        let ids = verts.iter().map(|&v| Some(self.vertex_id(v)).filter(|&id| id != 0).unwrap_or_else(fresh_vertex_id)).collect();
        // an edge's marks go with the part when the edge is one of its faces' or lines'
        let own: HashSet<(u32, u32)> = faces
            .iter()
            .flat_map(|&f| std::iter::once(self.faces[f]).chain(self.holes[f].iter().copied()))
            .flat_map(|start| self.walk(start))
            .map(|h| {
                let e = self.half_edges[h as usize];
                key([e.origin, self.half_edges[e.next as usize].origin])
            })
            .chain(lines.iter().map(|&i| key(self.lines[i])))
            .collect();
        let handed = |e: [u32; 2]| own.contains(&key(e));
        Some(Taken {
            seams: self.seams.iter().map(|&e| handed(e)).collect(),
            hidden_edges: self.hidden_edges.iter().map(|&e| handed(e)).collect(),
            edge_layers: self.edge_layers.iter().map(|&(e, _)| handed(e)).collect(),
            edge_colors: self.edge_colors.iter().map(|&(e, _)| handed(e)).collect(),
            faces,
            verts,
            ids,
            lines,
            round,
        })
    }

    /// The box round the loop from half-edge `start`.
    fn loop_box(&self, start: u32) -> Bounds {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let mut h = start;
        loop {
            let e = self.half_edges[h as usize];
            let p = self.positions[e.origin as usize];
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
            h = e.next;
            if h == start {
                return (lo, hi);
            }
        }
    }

    /// The part `taken` as a mesh of its own, numbered as `taken` lists its faces and corners, as a half-edge mesh and as the
    /// mesh it is made from.
    fn part(&self, taken: &Taken) -> Option<(HalfEdgeMesh, Mesh)> {
        let at = |v: u32| taken.verts.binary_search(&v).expect("a corner of the part") as u32;
        let mut sub = Mesh::new();
        sub.positions = taken.verts.iter().map(|&v| self.positions[v as usize]).collect();
        sub.vertex_ids = taken.ids.clone();
        for (k, &f) in taken.faces.iter().enumerate() {
            sub.faces.push(self.face_vertices(f).into_iter().map(at).collect());
            sub.set_holes(k, self.face_holes(f).into_iter().map(|h| h.into_iter().map(at).collect()).collect());
            sub.set_color(k, self.colors.get(f).copied().flatten());
            sub.set_hidden(k, self.hide_flag(f));
            sub.set_layer(k, self.layer_of(f));
            sub.set_face_id(k, self.face_ids[f]);
        }
        sub.lines = taken.lines.iter().map(|&i| self.lines[i].map(at)).collect();
        let mine = |handed: &[bool], i: usize| handed[i];
        sub.seams = (0..self.seams.len()).filter(|&i| mine(&taken.seams, i)).map(|i| self.seams[i].map(at)).collect();
        sub.hidden_edges =
            (0..self.hidden_edges.len()).filter(|&i| mine(&taken.hidden_edges, i)).map(|i| self.hidden_edges[i].map(at)).collect();
        sub.edge_layers = (0..self.edge_layers.len())
            .filter(|&i| mine(&taken.edge_layers, i))
            .map(|i| (self.edge_layers[i].0.map(at), self.edge_layers[i].1))
            .collect();
        sub.edge_colors = (0..self.edge_colors.len())
            .filter(|&i| mine(&taken.edge_colors, i))
            .map(|i| (self.edge_colors[i].0.map(at), self.edge_colors[i].1))
            .collect();
        sub.layers_off = self.layers_off.clone();
        Some((HalfEdgeMesh::from_mesh(&sub).ok()?, sub))
    }

    /// Puts the edited part `r` back where `taken` came from (see [`HalfEdgeMesh::edit_near`]), and tells `info` where each
    /// of its faces and corners went and what outside it holds of the part as it was. None, and the mesh as it was, when one
    /// of its edges runs the same way as an edge of a face outside it (the edit needs the whole mesh to say what then
    /// happens).
    fn put_back(&mut self, r: &HalfEdgeMesh, taken: &Taken, info: &mut Part) -> Option<()> {
        // the part's corners by identity: those that were in it are where they were, new ones go after the last
        let by_id: HashMap<VertexId, u32> = taken.ids.iter().copied().zip(taken.verts.iter().copied()).collect();
        let mut fresh = self.positions.len() as u32;
        let mut kept = vec![false; taken.verts.len()];
        let at: Vec<u32> = (0..r.positions.len() as u32)
            .map(|v| match by_id.get(&r.vertex_id(v)).filter(|_| r.vertex_id(v) != 0) {
                Some(&w) => {
                    kept[taken.verts.binary_search(&w).expect("a corner of the part")] = true;
                    w
                }
                None => {
                    fresh += 1;
                    fresh - 1
                }
            })
            .collect();
        let ends = |h: u32| {
            let e = r.half_edges[h as usize];
            (at[e.origin as usize], at[r.half_edges[e.next as usize].origin as usize])
        };
        // the part's half-edges as they were, by their ends, and the half-edges of the faces outside across from them
        let mut was: HashMap<(u32, u32), u32> = HashMap::new();
        let mut across: HashMap<(u32, u32), u32> = HashMap::new();
        for &f in &taken.faces {
            for &start in std::iter::once(&self.faces[f]).chain(&self.holes[f]) {
                for h in self.walk(start) {
                    let e = self.half_edges[h as usize];
                    let to = self.half_edges[e.next as usize].origin;
                    was.insert((e.origin, to), h);
                    if e.twin != NONE && taken.faces.binary_search(&(self.half_edges[e.twin as usize].face as usize)).is_err() {
                        across.insert((to, e.origin), e.twin);
                    }
                }
            }
        }
        if (0..r.half_edges.len() as u32).any(|h| across.contains_key(&ends(h))) {
            return None;
        }
        let shared: Vec<[VertexId; 2]> = across
            .keys()
            .filter_map(|&(a, b)| {
                let (x, y) = (self.vertex_id(a), self.vertex_id(b));
                (x != 0 && y != 0).then_some([x.min(y), x.max(y)])
            })
            .collect();

        // corners: moved ones in place, new ones after the last
        for (v, &w) in at.iter().enumerate() {
            let p = r.positions[v];
            if (w as usize) < self.positions.len() {
                self.positions[w as usize] = p;
                if self.vertex_id(w) == 0 {
                    self.vertex_ids.resize(self.positions.len(), 0);
                    self.vertex_ids[w as usize] = r.vertex_id(v as u32);
                }
            } else {
                self.positions.push(p);
                let id = Some(r.vertex_id(v as u32)).filter(|&id| id != 0).unwrap_or_else(fresh_vertex_id);
                self.vertex_ids.resize(w as usize, 0);
                self.vertex_ids.push(id);
            }
        }

        // faces: each that kept its identity in its own place, new ones in the places of those gone, then after the last
        let place: HashMap<FaceId, usize> = taken.faces.iter().map(|&f| (self.face_ids[f], f)).collect();
        let mut slot: Vec<usize> = r.face_ids.iter().map(|id| place.get(id).copied().unwrap_or(usize::MAX)).collect();
        let used: HashSet<usize> = slot.iter().copied().collect();
        let mut free = taken.faces.iter().copied().filter(|f| !used.contains(f));
        let mut end = self.faces.len();
        for s in slot.iter_mut().filter(|s| **s == usize::MAX) {
            *s = free.next().unwrap_or_else(|| {
                end += 1;
                end - 1
            });
        }
        let left: Vec<usize> = free.collect();

        // half-edges: each with the ends of one that was there in its place, new ones in the places of those gone, then after
        // the last
        let mut he: Vec<u32> = (0..r.half_edges.len() as u32).map(|h| was.remove(&ends(h)).unwrap_or(NONE)).collect();
        let mut free_he: Vec<u32> = was.into_values().collect();
        free_he.sort_unstable();
        let mut free_he = free_he.into_iter();
        let mut he_end = self.half_edges.len() as u32;
        for h in he.iter_mut().filter(|h| **h == NONE) {
            *h = free_he.next().unwrap_or_else(|| {
                he_end += 1;
                he_end - 1
            });
        }
        let left_he: Vec<u32> = free_he.collect();
        self.half_edges.resize(he_end as usize, HalfEdge { origin: 0, next: 0, twin: NONE, face: 0 });
        for (h, e) in r.half_edges.iter().enumerate() {
            let (a, b) = ends(h as u32);
            let twin = if e.twin != NONE {
                he[e.twin as usize]
            } else if let Some(o) = across.remove(&(b, a)) {
                self.half_edges[o as usize].twin = he[h];
                o
            } else {
                NONE
            };
            self.half_edges[he[h] as usize] = HalfEdge { origin: a, next: he[e.next as usize], twin, face: slot[e.face as usize] as u32 };
        }
        // a face outside whose neighbour in the part is gone is open there
        for o in across.into_values() {
            self.half_edges[o as usize].twin = NONE;
        }
        self.faces.resize(end, 0);
        self.holes.resize(end, Vec::new());
        self.face_ids.resize(end, 0);
        for (k, &s) in slot.iter().enumerate() {
            self.faces[s] = he[r.faces[k] as usize];
            self.holes[s] = r.holes[k].iter().map(|&h| he[h as usize]).collect();
            self.face_ids[s] = r.face_ids[k];
            set_item(&mut self.colors, s, item(&r.colors, k, None), None);
            set_item(&mut self.hidden, s, item(&r.hidden, k, false), false);
            set_item(&mut self.face_layers, s, item(&r.face_layers, k, 0), 0);
        }
        // a place left over takes the last face
        let mut owner: HashMap<usize, usize> = slot.iter().enumerate().map(|(k, &s)| (s, k)).collect();
        for &s in left.iter().rev() {
            let last = self.faces.len() - 1;
            if s != last {
                self.faces[s] = self.faces[last];
                self.holes.swap(s, last);
                self.face_ids[s] = self.face_ids[last];
                let (c, hid, l) = (item(&self.colors, last, None), item(&self.hidden, last, false), item(&self.face_layers, last, 0));
                set_item(&mut self.colors, s, c, None);
                set_item(&mut self.hidden, s, hid, false);
                set_item(&mut self.face_layers, s, l, 0);
                for start in std::iter::once(self.faces[s]).chain(self.holes[s].clone()) {
                    for h in self.walk(start) {
                        self.half_edges[h as usize].face = s as u32;
                    }
                }
                if let Some(k) = owner.remove(&last) {
                    slot[k] = s;
                    owner.insert(s, k);
                }
            }
            self.faces.pop();
            self.holes.pop();
            self.face_ids.pop();
        }
        let count = self.faces.len();
        trim(&mut self.colors, count, None);
        trim(&mut self.hidden, count, false);
        trim(&mut self.face_layers, count, 0);
        // and a half-edge place left over the last half-edge
        for &s in left_he.iter().rev() {
            let last = self.half_edges.len() as u32 - 1;
            if s != last {
                let e = self.half_edges[last as usize];
                self.half_edges[s as usize] = e;
                let mut before = e.next;
                while self.half_edges[before as usize].next != last {
                    before = self.half_edges[before as usize].next;
                }
                self.half_edges[before as usize].next = s;
                if e.twin != NONE {
                    self.half_edges[e.twin as usize].twin = s;
                }
                let f = e.face as usize;
                if self.faces[f] == last {
                    self.faces[f] = s;
                }
                for start in &mut self.holes[f] {
                    if *start == last {
                        *start = s;
                    }
                }
            }
            self.half_edges.pop();
        }

        // loose lines: the part's in the places of those handed to it, then after the last; places left over go
        let lines: Vec<[u32; 2]> = r.lines.iter().map(|l| l.map(|v| at[v as usize])).collect();
        for (&i, &l) in taken.lines.iter().zip(&lines) {
            self.lines[i] = l;
        }
        if lines.len() > taken.lines.len() {
            self.lines.extend_from_slice(&lines[taken.lines.len()..]);
        } else {
            for &i in taken.lines[lines.len()..].iter().rev() {
                self.lines.remove(i);
            }
        }
        // edge marks: those handed to the part are what it has now
        let to = |e: [u32; 2]| e.map(|v| at[v as usize]);
        swap_in(&mut self.seams, &taken.seams, r.seams.iter().map(|&e| to(e)));
        swap_in(&mut self.hidden_edges, &taken.hidden_edges, r.hidden_edges.iter().map(|&e| to(e)));
        swap_in(&mut self.edge_layers, &taken.edge_layers, r.edge_layers.iter().map(|&(e, l)| (to(e), l)));
        swap_in(&mut self.edge_colors, &taken.edge_colors, r.edge_colors.iter().map(|&(e, c)| (to(e), c)));

        // corners of the part the edit no longer uses, and nothing outside it either, go
        let gone: Vec<u32> = taken.verts.iter().zip(&kept).filter(|(_, k)| !**k).map(|(&v, _)| v).collect();
        let mut corners = at;
        let mut stayed = Vec::new();
        if !gone.is_empty() {
            // a flag per corner: the whole mesh is read once, with no lookup slower than an index
            let mut unused = vec![false; self.positions.len()];
            for &v in &gone {
                unused[v as usize] = true;
            }
            for v in self.half_edges.iter().map(|h| h.origin).chain(
                self.lines
                    .iter()
                    .chain(&self.seams)
                    .chain(&self.hidden_edges)
                    .chain(self.edge_layers.iter().map(|(e, _)| e))
                    .flatten()
                    .copied(),
            ) {
                unused[v as usize] = false;
            }
            stayed = gone
                .iter()
                .filter(|&&v| !unused[v as usize] && self.vertex_id(v) != 0)
                .map(|&v| (self.vertex_id(v), self.positions[v as usize]))
                .collect();
            for &v in gone.iter().rev().filter(|&&v| unused[v as usize]) {
                // the last corner takes its place
                let last = self.positions.len() as u32 - 1;
                self.drop_vertex(v);
                corners.iter_mut().filter(|c| **c == last).for_each(|c| *c = v);
            }
        }
        info.placed = slot;
        info.corners = corners;
        info.shared = shared;
        info.stayed = stayed;
        Some(())
    }

    /// Takes out vertex `v`, used by nothing, the last vertex taking its place.
    fn drop_vertex(&mut self, v: u32) {
        self.edge_colors.retain(|(e, _)| !e.contains(&v));
        let last = self.positions.len() as u32 - 1;
        if v != last {
            self.positions[v as usize] = self.positions[last as usize];
            let id = self.vertex_id(last);
            if (v as usize) < self.vertex_ids.len() {
                self.vertex_ids[v as usize] = id;
            }
            let renumber = |x: &mut u32| {
                if *x == last {
                    *x = v;
                }
            };
            self.half_edges.iter_mut().for_each(|h| renumber(&mut h.origin));
            for e in self.lines.iter_mut().chain(&mut self.seams).chain(&mut self.hidden_edges) {
                e.iter_mut().for_each(renumber);
            }
            for (e, _) in &mut self.edge_layers {
                e.iter_mut().for_each(renumber);
            }
            for (e, _) in &mut self.edge_colors {
                e.iter_mut().for_each(renumber);
            }
        }
        self.positions.pop();
        self.vertex_ids.truncate(self.positions.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{push_near, pushed_whole};

    /// Numbers drawn the same way every run.
    struct Draw(u64);

    impl Draw {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) % n as u64) as usize
        }

        /// A number between `lo` and `hi`, clear of both.
        fn within(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * (0.1 + 0.8 * self.next(1000) as f64 / 1000.0)
        }
    }

    const N: u32 = 34;

    /// A mesh of over a thousand faces: a sheet of 34 x 34 cells 1 apart (one with an opening and a face filling it), some
    /// faces painted, hidden or on a layer, edges with marks of their own, loose lines, and a box floating over the sheet.
    fn sheet() -> HalfEdgeMesh {
        let mut m = Mesh::new();
        for j in 0..=N {
            for i in 0..=N {
                m.add_vertex([i as f64, j as f64, 0.0]);
            }
        }
        let at = |i: u32, j: u32| j * (N + 1) + i;
        for j in 0..N {
            for i in 0..N {
                m.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        // the cell at (10, 10) with an opening, filled
        let o = m.positions.len() as u32;
        for [x, y] in [[10.3, 10.3], [10.7, 10.3], [10.7, 10.7], [10.3, 10.7]] {
            m.add_vertex([x, y, 0.0]);
        }
        let cell = (10 * N + 10) as usize;
        m.set_holes(cell, vec![vec![o, o + 3, o + 2, o + 1]]);
        m.add_face(vec![o, o + 1, o + 2, o + 3]);
        // a box over the sheet
        let b = m.positions.len() as u32;
        for z in [3.0, 5.0] {
            for [x, y] in [[20.0, 20.0], [22.0, 20.0], [22.0, 22.0], [20.0, 22.0]] {
                m.add_vertex([x, y, z]);
            }
        }
        for f in [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]] {
            m.add_face(f.iter().map(|&k| b + k).collect());
        }
        for f in (0..m.faces.len()).step_by(7) {
            m.set_color(f, Some([200, (f % 250) as u8, 40].into()));
        }
        for f in (3..m.faces.len()).step_by(11) {
            m.set_layer(f, 2);
        }
        m.set_hidden((12 * N + 14) as usize, true);
        for i in 5..25 {
            m.set_edge_layer(at(i, 12), at(i + 1, 12), 3);
            m.set_edge_color(at(12, i), at(12, i + 1), Some([10, 20, 30]));
        }
        m.set_edge_hidden(at(14, 14), at(15, 14), true);
        m.seams.push([at(16, 15), at(16, 16)]);
        // loose lines: one standing on the sheet, one over it
        let l = m.positions.len() as u32;
        m.add_vertex([5.5, 5.5, 2.0]);
        m.lines.push([at(5, 5), l]);
        m.add_vertex([7.0, 7.0, 1.0]);
        m.add_vertex([9.0, 7.0, 1.0]);
        m.lines.push([l + 1, l + 2]);
        m.set_edge_layer(l + 1, l + 2, 1);
        HalfEdgeMesh::from_mesh(&m).unwrap()
    }

    type Bits = [u64; 3];

    fn bits(p: [f64; 3]) -> Bits {
        p.map(f64::to_bits)
    }

    /// A loop as its corners' points, from the least one on, the way it runs.
    fn ring(m: &HalfEdgeMesh, vs: &[u32]) -> Vec<Bits> {
        let ps: Vec<Bits> = vs.iter().map(|&v| bits(m.positions[v as usize])).collect();
        let k = (0..ps.len()).min_by_key(|&i| ps[i]).unwrap_or(0);
        ps[k..].iter().chain(&ps[..k]).copied().collect()
    }

    /// A face as what it is: its identity (see [`Ids`]), loops, paint (colour and texture), Hide flag and layer.
    type Face = (u64, Vec<Bits>, Vec<Vec<Bits>>, Option<([u8; 3], Option<u16>)>, bool, u16);

    type Canon = (Vec<Face>, Vec<(u64, Bits)>, Vec<Vec<([Bits; 2], u32)>>);

    /// The identities the mesh had before an edit, made on a part of it and on the whole of a copy. New faces and corners get
    /// identities of their own in each, so an identity is told as itself when it was there before, else as "new" (0).
    struct Ids(HashSet<u64>);

    impl Ids {
        fn of(ids: &[u64]) -> Self {
            Ids(ids.iter().copied().collect())
        }

        fn told(&self, id: u64) -> u64 {
            if self.0.contains(&id) {
                id
            } else {
                0
            }
        }
    }

    /// A face as what it is, whatever its number: its identity (see [`Ids`]), its loops, paint, Hide flag and layer.
    fn face_of(m: &HalfEdgeMesh, f: usize, ids: &Ids) -> Face {
        let id = ids.told(m.face_id(f));
        let mut holes: Vec<Vec<Bits>> = m.face_holes(f).iter().map(|h| ring(m, h)).collect();
        holes.sort();
        let paint = m.colors.get(f).copied().flatten().map(|p| (p.rgb, p.texture));
        (id, ring(m, &m.face_vertices(f)), holes, paint, m.hide_flag(f), m.layer_of(f))
    }

    /// The mesh as what it is, whatever the numbers of its faces and corners: its faces, the corners in use (identities from
    /// before an edit, points), and the loose lines and edge marks by their ends' points.
    fn canon(m: &HalfEdgeMesh, ids: &Ids, vertex_ids: &Ids) -> Canon {
        let mut faces: Vec<_> = (0..m.face_count()).map(|f| face_of(m, f, ids)).collect();
        faces.sort();
        let mut used: Vec<u32> = (0..m.face_count())
            .flat_map(|f| std::iter::once(m.face_vertices(f)).chain(m.face_holes(f)))
            .flatten()
            .chain(m.lines.iter().flatten().copied())
            .collect();
        used.sort_unstable();
        used.dedup();
        let mut corners: Vec<(u64, Bits)> =
            used.iter().map(|&v| (vertex_ids.told(m.vertex_id(v)), bits(m.positions[v as usize]))).collect();
        corners.sort();
        let edge = |[a, b]: [u32; 2]| {
            let mut e = [bits(m.positions[a as usize]), bits(m.positions[b as usize])];
            e.sort();
            e
        };
        let lists = [
            m.lines.iter().map(|&e| (edge(e), 0)).collect::<Vec<_>>(),
            m.seams.iter().map(|&e| (edge(e), 0)).collect(),
            m.hidden_edges.iter().map(|&e| (edge(e), 0)).collect(),
            m.edge_layers.iter().map(|&(e, l)| (edge(e), l as u32)).collect(),
            m.edge_colors.iter().map(|&(e, [r, g, b])| (edge(e), u32::from_be_bytes([0, r, g, b]))).collect(),
        ];
        let lists = lists
            .into_iter()
            .map(|mut l| {
                l.sort();
                l
            })
            .collect();
        (faces, corners, lists)
    }

    /// Fails, naming the first thing that differs, unless `a` and `b` are the same.
    fn same(a: &Canon, b: &Canon, what: &str) {
        if a == b {
            return;
        }
        let first = |x: &[Face], y: &[Face]| x.iter().zip(y).position(|(p, q)| p != q).map(|i| (x[i].clone(), y[i].clone()));
        let corner = a.1.iter().zip(&b.1).position(|(p, q)| p != q).map(|i| (a.1[i], b.1[i]));
        panic!(
            "{what}: {} and {} faces, first differing {:?}; corners {} and {} (first differing {corner:?}); lists the same: {:?}",
            a.0.len(),
            b.0.len(),
            first(&a.0, &b.0),
            a.1.len(),
            b.1.len(),
            a.2.iter().zip(&b.2).map(|(x, y)| x == y).collect::<Vec<_>>()
        );
    }

    /// Every half-edge is in one loop of the face it names, twins are each other's and run the other way, and building the
    /// mesh again from its faces gives the same edges.
    fn check(m: &HalfEdgeMesh) {
        let mut seen = vec![false; m.half_edges.len()];
        assert_eq!(m.holes.len(), m.faces.len());
        for f in 0..m.faces.len() {
            for &start in std::iter::once(&m.faces[f]).chain(&m.holes[f]) {
                for h in m.walk(start) {
                    assert!(!std::mem::replace(&mut seen[h as usize], true), "half-edge {h} in two loops");
                    assert_eq!(m.half_edges[h as usize].face as usize, f);
                }
            }
        }
        assert!(seen.iter().all(|&s| s), "a half-edge in no loop");
        let to = |h: u32| m.half_edges[m.half_edges[h as usize].next as usize].origin;
        for (h, e) in m.half_edges.iter().enumerate() {
            if e.twin != NONE {
                assert_eq!(m.half_edges[e.twin as usize].twin, h as u32);
                assert_eq!((m.half_edges[e.twin as usize].origin, to(e.twin)), (to(h as u32), e.origin));
            }
        }
        let again = HalfEdgeMesh::from_mesh(&m.to_mesh()).expect("a valid mesh");
        assert_eq!((again.edge_count(), again.boundary_edge_count()), (m.edge_count(), m.boundary_edge_count()));
        let mut ids = m.face_ids.clone();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), m.faces.len(), "an identity each");
        assert!(m.colors.len() <= m.faces.len() && m.colors.last() != Some(&None));
        assert!(m.face_layers.len() <= m.faces.len() && m.face_layers.last() != Some(&0));
        assert!(m.hidden.len() <= m.faces.len() && m.hidden.last() != Some(&false));
    }

    /// The face a ray straight down at (`x`, `y`) meets first.
    fn below(m: &HalfEdgeMesh, x: f64, y: f64) -> Option<usize> {
        m.pick_face([x, y, 50.0], [0.0, 0.0, -1.0]).map(|(f, _)| f)
    }

    /// An edit made on a part and on the whole mesh.
    #[derive(Debug)]
    enum Edit {
        /// Push/Pull by a distance of the face a ray (from, along) meets first.
        Push([f64; 3], [f64; 3], f64),
        /// The face pushed last pushed back by as much.
        Back,
        Line([f64; 3], [f64; 3]),
        /// Lines round a shape, as the Rectangle tool draws them.
        Outline(Vec<[f64; 3]>),
        /// Erase of the face a ray meets first.
        Erase([f64; 3], [f64; 3]),
        Polygon(Vec<[f64; 3]>),
        /// A line across the face a ray meets first, from the middle of its `k`th edge to the middle of the next.
        Cut([f64; 3], [f64; 3], usize),
        /// Erase of the `k`th edge of the face a ray meets first, and of the edge after it too (`two`).
        EraseEdges([f64; 3], [f64; 3], usize, bool),
        /// Merge Coplanar Faces.
        Merge,
    }

    /// The corners a push welded, in order.
    fn sorted(mut welded: crate::collapse::Welded) -> crate::collapse::Welded {
        welded.sort_unstable();
        welded
    }

    /// What an edit made put on `layer` as [`crate::model::Model`] puts it on the current layer: found on the part the edit
    /// was made on (`part`), else on the whole mesh (`before` it and now `m`). Nothing is found on the whole mesh when the
    /// chunks of it that changed show nothing was made.
    fn settle(before: &HalfEdgeMesh, m: &mut HalfEdgeMesh, part: Option<&Part>, layer: u16) {
        let tol = crate::mesh::tolerance_within(crate::mesh::bounds_of(m.positions.iter())) * 10.0;
        let (faces, edges) = match part {
            Some(part) => part.made_on_layer0(tol),
            None => {
                let made = crate::settle::made(&before.to_mesh(), &m.to_mesh(), crate::settle::Outside::default(), tol);
                let nothing = made.0.is_empty() && made.1.is_empty();
                assert!(nothing || crate::halfedge::KeptMesh::keep(before, None).may_have_made(m), "the chunks that changed show it");
                made
            }
        };
        for f in faces {
            crate::mesh::set_face_layer(&mut m.face_layers, f, layer);
        }
        for [a, b] in edges {
            crate::mesh::set_edge_layer_in(&mut m.edge_layers, a, b, layer);
        }
    }

    /// Makes `steps` edits drawn by `next` on `start`, one after the other, each on a part of the mesh and on the whole of a
    /// copy, and puts what each made on a layer (see [`settle`]). After each made on a part, that mesh is valid, the same as
    /// the copy and the edit returned the same face (a push the same corners welded, by identity; an erase of edges as many
    /// kept); one not made on a part left the mesh as it was, and goes on from the copy. A merge changes the mesh just when it
    /// says it does. Most are made on a part. Returns how many pushes made on a part welded.
    fn same_on_a_part_as_whole(start: HalfEdgeMesh, seed: u64, steps: usize, mut next: impl FnMut(&mut Draw) -> Edit) -> usize {
        let mut near = start;
        let mut draw = Draw(seed);
        // the face pushed last, by its identity, and how far
        let mut last: Option<(FaceId, f64)> = None;
        let (mut on_part, mut made, mut welding) = (0, 0, 0);
        for step in 0..steps {
            let before = near.clone();
            let mut whole = before.clone();
            let (ids, vids) = (Ids::of(&before.face_ids), Ids::of(&before.vertex_ids));
            let edit = next(&mut draw);
            let what = format!("step {step}: {edit:?}");
            // the edit on a part, then on the whole copy; the face each returns
            let (part, done): (Option<(Option<usize>, Part)>, Option<usize>) = match edit {
                Edit::Push(..) | Edit::Back | Edit::Erase(..) => {
                    let face = match edit {
                        Edit::Push(from, along, _) | Edit::Erase(from, along) => before.pick_face(from, along).map(|(f, _)| f),
                        _ => last.and_then(|(id, _)| before.face_index(id)),
                    };
                    let Some(face) = face else { continue };
                    match edit {
                        Edit::Erase(..) => {
                            let part = near.erase_near(face);
                            whole.erase_face_whole(face).unwrap();
                            (part.map(|p| (None, p)), None)
                        }
                        _ => {
                            let d = match edit {
                                Edit::Push(_, _, d) => d,
                                _ => -last.expect("a face pushed").1,
                            };
                            let part = push_near(&mut near, face, d);
                            let done = pushed_whole(&mut whole, face, d);
                            assert!(part.is_none() || done.is_ok(), "{what}: a push on a part that fails on the whole mesh");
                            let (done, welded) = done.unwrap_or_default();
                            let part = part.map(|(f, got, p)| {
                                assert_eq!(sorted(got.clone()), sorted(welded.clone()), "{what}: the corners welded");
                                welding += !got.is_empty() as usize;
                                (f, p)
                            });
                            last = done.map(|w| (part.as_ref().and_then(|p| p.0).map_or(whole.face_id(w), |f| near.face_id(f)), d));
                            (part, done)
                        }
                    }
                }
                Edit::Line(a, b) => (near.lines_near(&[a, b], false), lines_whole(&mut whole, &[a, b], false)),
                Edit::Outline(pts) => (near.lines_near(&pts, true), lines_whole(&mut whole, &pts, true)),
                Edit::Polygon(pts) => {
                    let part = near.polygon_near(&pts);
                    (part.map(|(f, p)| (Some(f), p)), whole.add_polygon_whole(&pts).ok())
                }
                Edit::Cut(from, along, k) => {
                    let Some((face, _)) = before.pick_face(from, along) else { continue };
                    let vs = before.face_vertices(face);
                    let mid = |i: usize| {
                        let (a, b) = (before.positions[vs[i % vs.len()] as usize], before.positions[vs[(i + 1) % vs.len()] as usize]);
                        [0, 1, 2].map(|c| (a[c] + b[c]) / 2.0)
                    };
                    let line = [mid(k), mid(k + 1)];
                    (near.lines_near(&line, false), lines_whole(&mut whole, &line, false))
                }
                Edit::EraseEdges(from, along, k, two) => {
                    let Some((face, _)) = before.pick_face(from, along) else { continue };
                    let vs = before.face_vertices(face);
                    let edges: Vec<[u32; 2]> = (k..=k + two as usize).map(|i| [vs[i % vs.len()], vs[(i + 1) % vs.len()]]).collect();
                    let part = near.erase_edges_near(&edges);
                    let done = whole.erase_edges_whole(&edges);
                    assert!(part.is_none() || done.is_ok(), "{what}: an erase on a part that fails on the whole mesh");
                    if done.is_err() {
                        whole = before.clone();
                    }
                    let part = part.map(|(kept, p)| {
                        assert_eq!(done.as_ref().ok(), Some(&kept), "{what}: the edges kept");
                        (None, p)
                    });
                    (part, None)
                }
                Edit::Merge => {
                    let mesh = whole.to_mesh();
                    whole = HalfEdgeMesh::from_mesh(&crate::merge::merge_coplanar(&mesh, mesh.tolerance()).0).unwrap();
                    let changed = canon(&whole, &ids, &vids) != canon(&before, &ids, &vids);
                    let Some(merging) = before.merge_changes() else {
                        assert!(!changed, "{what}: a merge said to change nothing changed the mesh");
                        continue;
                    };
                    assert!(changed, "{what}: a merge said to change the mesh changed nothing");
                    (near.merge_near(&merging).map(|p| (None, p)), None)
                }
            };
            made += 1;
            // what it made goes on a layer: Layer0 (so what it cut may merge back), or one of two others
            let layer = [0, 4, 5][step % 3];
            settle(&before, &mut whole, None, layer);
            match part {
                Some((got, p)) => {
                    on_part += 1;
                    settle(&before, &mut near, Some(&p), layer);
                    check(&near);
                    same(&canon(&near, &ids, &vids), &canon(&whole, &ids, &vids), &what);
                    assert_eq!(got.map(|f| face_of(&near, f, &ids)), done.map(|f| face_of(&whole, f, &ids)), "{what}: the face made");
                }
                None => {
                    assert!(near == before, "{what}: a part that was not made left the mesh as it was");
                    near = whole;
                }
            }
        }
        assert!(on_part * 3 > made * 2, "most edits were made on a part: {on_part} of {made}");
        welding
    }

    /// The lines from each of `points` to the next (and from the last to the first when `closed`) drawn on the whole mesh, as
    /// [`HalfEdgeMesh::add_line`] draws them there: the face made last.
    fn lines_whole(m: &mut HalfEdgeMesh, points: &[[f64; 3]], closed: bool) -> Option<usize> {
        let ends = if closed { points.len() } else { points.len() - 1 };
        let mut made = None;
        for i in 0..ends {
            let drawn = m.draw_line(points[i], points[(i + 1) % points.len()]).ok()?;
            made = m.close_loops(drawn, None).unwrap_or(None).or(made);
        }
        made
    }

    /// A rectangle `w` x `h` from `corner` along `u` and `v`, facing their way round (`out`) or the other.
    fn rectangle(corner: [f64; 3], u: [f64; 3], v: [f64; 3], (w, h): (f64, f64), out: bool) -> Vec<[f64; 3]> {
        let at = |s: f64, t: f64| [0, 1, 2].map(|k| corner[k] + s * u[k] + t * v[k]);
        let mut pts = vec![at(0.0, 0.0), at(w, 0.0), at(w, h), at(0.0, h)];
        if !out {
            pts.reverse();
        }
        pts
    }

    /// A line on a grid of cells 1 apart from cell (`i`, `j`) along `u` and `v`, `x` and `y` within it: across the cell from
    /// edge to edge, corner to corner, over three cells, or into it (a loose line).
    fn grid_line(draw: &mut Draw, at: impl Fn(f64, f64) -> [f64; 3], (x, y): (f64, f64)) -> Edit {
        let (i, j) = (x.floor(), y.floor());
        let (a, b) = match draw.next(4) {
            0 => (at(i + 0.5, j), at(i + 0.5, j + 1.0)),
            1 => (at(i, j), at(i + 1.0, j + 1.0)),
            2 => (at(i, j + 0.5), at(i + 3.0, j + 0.5)),
            _ => (at(i + 0.5, j), at(x, y)),
        };
        Edit::Line(a, b)
    }

    const DISTANCES: [f64; 10] = [-3.0, -1.5, -1.0, -0.6, -0.3, 0.3, 0.6, 1.0, 2.0, 3.0];

    /// An edit somewhere on [`sheet`].
    fn on_the_sheet(draw: &mut Draw) -> Edit {
        let (x, y) = ((draw.next(N as usize) as f64) + draw.within(0.0, 1.0), (draw.next(N as usize) as f64) + draw.within(0.0, 1.0));
        let down = ([x, y, 50.0], [0.0, 0.0, -1.0]);
        match draw.next(6) {
            0 => Edit::Push(down.0, down.1, DISTANCES[draw.next(10)]),
            1 => Edit::Back,
            2 => {
                let z = [0.0, 0.3, 0.6, 1.0, 2.0][draw.next(5)];
                grid_line(draw, |s, t| [s, t, z], (x, y))
            }
            3 => Edit::Erase(down.0, down.1),
            // facing up, or down: back to back on what is there
            4 => {
                let z = [0.0, 1.0, 4.0][draw.next(3)];
                Edit::Polygon(rectangle([x, y, z], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], (0.4, 0.3), draw.next(2) == 0))
            }
            // in a cell, or across several
            _ => {
                let z = [0.0, 1.0][draw.next(2)];
                let size = [(0.4, 0.3), (2.5, 1.5)][draw.next(2)];
                Edit::Outline(rectangle([x, y, z], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], size, true))
            }
        }
    }

    #[test]
    fn an_edit_made_on_the_faces_near_it_leaves_what_the_same_edit_on_the_whole_mesh_leaves() {
        assert!(same_on_a_part_as_whole(sheet(), 7, 120, on_the_sheet) > 0, "a push made on a part welded corners");
    }

    /// An erase of edges somewhere on [`sheet`] (two cells joined, a face gone, a loose line erased), else another edit.
    fn edges_on_the_sheet(draw: &mut Draw) -> Edit {
        if draw.next(2) == 0 {
            return on_the_sheet(draw);
        }
        let (x, y) = ((draw.next(N as usize) as f64) + draw.within(0.0, 1.0), (draw.next(N as usize) as f64) + draw.within(0.0, 1.0));
        let z = [50.0, 50.0, 4.0][draw.next(3)];
        Edit::EraseEdges([x, y, z], [0.0, 0.0, -1.0], draw.next(4), draw.next(3) == 0)
    }

    #[test]
    fn an_erase_of_edges_made_on_the_faces_near_them_leaves_what_it_leaves_on_the_whole_mesh() {
        same_on_a_part_as_whole(sheet(), 11, 100, edges_on_the_sheet);
    }

    /// How many cells along each side of [`terrain`].
    const T: u32 = 24;

    /// A mesh of over a thousand faces no two of which lie in one plane: a sheet of [`T`] x [`T`] cells 1 apart, each cut
    /// corner to corner into two triangles, its corners at heights drawn by `draw`.
    fn terrain(draw: &mut Draw) -> HalfEdgeMesh {
        let mut m = Mesh::new();
        for j in 0..=T {
            for i in 0..=T {
                m.add_vertex([i as f64, j as f64, draw.within(0.0, 0.5)]);
            }
        }
        let at = |i: u32, j: u32| j * (T + 1) + i;
        for j in 0..T {
            for i in 0..T {
                m.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                m.add_face(vec![at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        for f in (0..m.faces.len()).step_by(9) {
            m.set_color(f, Some([90, (f % 250) as u8, 40].into()));
        }
        HalfEdgeMesh::from_mesh(&m).unwrap()
    }

    /// An edit somewhere on [`terrain`], or on flat faces floating over it: a face cut in two and merged back, edges erased,
    /// faces drawn, pushed and erased.
    fn on_the_terrain(draw: &mut Draw) -> Edit {
        let (x, y) = ((draw.next(T as usize) as f64) + draw.within(0.0, 1.0), (draw.next(T as usize) as f64) + draw.within(0.0, 1.0));
        let down = ([x, y, 50.0], [0.0, 0.0, -1.0]);
        match draw.next(8) {
            0 | 1 => Edit::Cut(down.0, down.1, draw.next(4)),
            2 => Edit::Merge,
            3 => Edit::EraseEdges(down.0, down.1, draw.next(4), draw.next(3) == 0),
            4 => Edit::Polygon(rectangle([x, y, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], (0.6, 0.5), true)),
            5 => grid_line(draw, |s, t| [s, t, 3.0], (x, y)),
            6 => Edit::Push(down.0, down.1, [0.5, 1.0, -0.4][draw.next(3)]),
            _ => Edit::Erase(down.0, down.1),
        }
    }

    #[test]
    fn a_merge_and_cuts_made_on_the_faces_near_them_leave_what_they_leave_on_the_whole_mesh() {
        // a merge often comes right after a cut, so it is made near it
        let mut cut = false;
        same_on_a_part_as_whole(terrain(&mut Draw(5)), 13, 160, |draw| {
            let edit = if std::mem::take(&mut cut) && draw.next(3) > 0 { Edit::Merge } else { on_the_terrain(draw) };
            cut = matches!(edit, Edit::Cut(..));
            edit
        });
    }

    #[test]
    fn an_erase_taking_away_faces_seamed_past_the_part_is_made_on_the_whole_mesh() {
        // the cells of the sheet's first row seamed together: erasing the edge under the first takes them all away, those
        // past the part too, which the part cannot do
        let mut m = sheet();
        let at = |m: &HalfEdgeMesh, x: u32, y: u32| m.positions.iter().position(|&p| p == [x as f64, y as f64, 0.0]).unwrap() as u32;
        for i in 1..N {
            let seam = [at(&m, i, 0), at(&m, i, 1)];
            m.seams.push(seam);
        }
        let (ids, vids) = (Ids::of(&m.face_ids), Ids::of(&m.vertex_ids));
        let (mut whole, faces) = (m.clone(), m.face_count());
        let edge = [at(&m, 0, 0), at(&m, 1, 0)];
        let (kept, part) = m.erase_edges_with_part(&[edge]).unwrap();
        assert_eq!(whole.erase_edges_whole(&[edge]).ok(), Some(kept));
        check(&m);
        same(&canon(&m, &ids, &vids), &canon(&whole, &ids, &vids), "the erase");
        assert_eq!(m.face_count(), faces - N as usize, "the whole row gone");
        assert!(part.is_none(), "made on the whole mesh");
    }

    /// Unit cells 40 along in rows below and above two strips across them, every face painted apart (so none join): the strip
    /// below has a corner at each cell's along its bottom edge, the strip above at each cell's along its top edge alone, where
    /// the cells above are the corners' third neighbours. Just over the cells below, a rectangle cut in two, which joins.
    fn strips() -> Mesh {
        let mut m = Mesh::new();
        let mut at = HashMap::new();
        let mut v = |m: &mut Mesh, x: i32, y: i32| *at.entry((x, y)).or_insert_with(|| m.add_vertex([x as f64, y as f64, 0.0]));
        for y in (-5..-1).chain(2..30) {
            for x in 0..40 {
                let cell = vec![v(&mut m, x, y), v(&mut m, x + 1, y), v(&mut m, x + 1, y + 1), v(&mut m, x, y + 1)];
                m.add_face(cell);
            }
        }
        let mut below: Vec<u32> = (0..=40).map(|x| v(&mut m, x, -1)).collect();
        below.extend([v(&mut m, 40, 1), v(&mut m, 0, 1)]);
        m.add_face(below);
        let mut above = vec![v(&mut m, 0, 1), v(&mut m, 40, 1)];
        above.extend((0..=40).rev().map(|x| v(&mut m, x, 2)));
        m.add_face(above);
        for f in 0..m.faces.len() {
            m.set_color(f, Some([(f % 256) as u8, (f / 256) as u8, 60].into()));
        }
        let r = m.positions.len() as u32;
        for [x, y] in [[20.2, -1.8], [20.5, -1.8], [20.8, -1.8], [20.8, -1.2], [20.5, -1.2], [20.2, -1.2]] {
            m.add_vertex([x, y, 0.003]);
        }
        m.add_face(vec![r, r + 1, r + 4, r + 5]);
        m.add_face(vec![r + 1, r + 2, r + 3, r + 4]);
        m
    }

    /// Merges the coplanar faces of `m` on a part and of a copy on the whole: made on a part, the same, and one face fewer.
    fn merged_on_a_part_as_on_the_whole_mesh(m: Mesh, what: &str) {
        let mut near = HalfEdgeMesh::from_mesh(&m).unwrap();
        let (ids, vids) = (Ids::of(&near.face_ids), Ids::of(&near.vertex_ids));
        let mesh = near.to_mesh();
        let whole = HalfEdgeMesh::from_mesh(&crate::merge::merge_coplanar(&mesh, mesh.tolerance()).0).unwrap();
        let merging = near.merge_changes().expect("two faces join");
        near.merge_near(&merging).expect("made on a part");
        check(&near);
        same(&canon(&near, &ids, &vids), &canon(&whole, &ids, &vids), what);
        assert_eq!(near.face_count(), m.faces.len() - 1, "{what}: the halves joined");
    }

    #[test]
    fn a_merge_on_a_part_keeps_the_corners_of_a_face_beside_it_that_faces_past_the_part_share() {
        // the strip above lies across an edge of the strip below, so it is in the part, but the cells over its top edge are
        // not: there its corners look straight, yet on the whole mesh they stay
        merged_on_a_part_as_on_the_whole_mesh(strips(), "the merge");
    }

    #[test]
    fn two_loose_lines_meeting_in_line_far_off_leave_a_merge_on_a_part() {
        // only faces' loops lose points, so where the lines meet is nothing the merge changes, and the part stays small
        let mut m = strips();
        let ends: Vec<u32> = [35.2, 35.5, 35.8].iter().map(|&x| m.add_vertex([x, 25.5, 0.0])).collect();
        m.lines.extend([[ends[0], ends[1]], [ends[1], ends[2]]]);
        merged_on_a_part_as_on_the_whole_mesh(m, "the merge beside the lines");
    }

    /// How many cells along each side of [`cube`].
    const S: i64 = 16;

    /// The sides of [`cube`]: a corner and the two ways along the side, the second a quarter turn counter-clockwise from the
    /// first seen from outside.
    const SIDES: [([i64; 3], [i64; 3], [i64; 3]); 6] = [
        ([0, 0, 0], [0, 1, 0], [1, 0, 0]),
        ([0, 0, S], [1, 0, 0], [0, 1, 0]),
        ([0, 0, 0], [1, 0, 0], [0, 0, 1]),
        ([0, S, 0], [0, 0, 1], [1, 0, 0]),
        ([0, 0, 0], [0, 0, 1], [0, 1, 0]),
        ([S, 0, 0], [0, 1, 0], [0, 0, 1]),
    ];

    /// The way out of a side of [`cube`].
    fn out_of((_, u, v): ([i64; 3], [i64; 3], [i64; 3])) -> [i64; 3] {
        [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    }

    /// A closed cube, each side [`S`] x [`S`] square faces 1 apart, facing out.
    fn cube() -> HalfEdgeMesh {
        let mut m = Mesh::new();
        let mut corners: HashMap<[i64; 3], u32> = HashMap::new();
        for (o, u, v) in SIDES {
            let mut at = |i: i64, j: i64| {
                let p = [0, 1, 2].map(|k| o[k] + i * u[k] + j * v[k]);
                *corners.entry(p).or_insert_with(|| m.add_vertex(p.map(|c| c as f64)))
            };
            let mut cells = Vec::new();
            for j in 0..S {
                for i in 0..S {
                    cells.push(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
                }
            }
            for cell in cells {
                m.add_face(cell);
            }
        }
        HalfEdgeMesh::from_mesh(&m).unwrap()
    }

    /// An edit somewhere on [`cube`].
    fn on_the_cube(draw: &mut Draw) -> Edit {
        let side = SIDES[draw.next(6)];
        let real = |a: [i64; 3]| a.map(|c| c as f64);
        let (o, u, v, n) = (real(side.0), real(side.1), real(side.2), real(out_of(side)));
        let (x, y) = ((draw.next(S as usize) as f64) + draw.within(0.0, 1.0), (draw.next(S as usize) as f64) + draw.within(0.0, 1.0));
        let at = move |s: f64, t: f64, out: f64| [0, 1, 2].map(|k| o[k] + s * u[k] + t * v[k] + out * n[k]);
        let ray = (at(x, y, 50.0), n.map(|c| -c));
        match draw.next(7) {
            0 | 1 => Edit::Push(ray.0, ray.1, DISTANCES[draw.next(10)]),
            2 => Edit::Back,
            3 => {
                let out = [0.0, 1.0][draw.next(2)];
                grid_line(draw, |s, t| at(s, t, out), (x, y))
            }
            // facing out, or into the solid: back to back on its side
            4 => Edit::Polygon(rectangle(at(x, y, [0.0, 1.0][draw.next(2)]), u, v, (0.4, 0.3), draw.next(2) == 0)),
            5 => {
                let size = [(0.4, 0.3), (2.5, 1.5)][draw.next(2)];
                Edit::Outline(rectangle(at(x, y, [0.0, 1.0][draw.next(2)]), u, v, size, true))
            }
            _ if draw.next(3) == 0 => Edit::Erase(ray.0, ray.1),
            _ => Edit::Back,
        }
    }

    #[test]
    fn an_edit_made_on_the_faces_of_a_closed_solid_near_it_leaves_what_the_same_edit_on_the_whole_solid_leaves() {
        let solid = cube();
        assert!(solid.is_closed() && (solid.signed_volume() - (S * S * S) as f64).abs() < 1e-6);
        assert!(same_on_a_part_as_whole(solid, 3, 100, on_the_cube) > 0, "a push made on a part welded corners");
    }

    #[test]
    fn a_rectangle_drawn_across_cells_is_drawn_on_a_part_wide_enough_for_its_loops_as_on_the_whole_mesh() {
        // the search for a loop its second line closes goes along the cells' edges past the cells it crosses, and up the
        // line standing on the sheet, out of the sheet's plane
        let mut m = sheet();
        let (ids, vids) = (Ids::of(&m.face_ids), Ids::of(&m.vertex_ids));
        let mut whole = m.clone();
        let pts = rectangle([3.3, 3.3, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], (2.5, 1.5), true);
        let (got, _) = m.lines_near(&pts, true).expect("drawn on a part");
        let made = lines_whole(&mut whole, &pts, true);
        check(&m);
        same(&canon(&m, &ids, &vids), &canon(&whole, &ids, &vids), "the rectangle");
        assert_eq!(got.map(|f| face_of(&m, f, &ids)), made.map(|f| face_of(&whole, f, &ids)), "the face made");
    }

    /// [`sheet`] with a block standing on it, its bottom lying back to back on two cells, and the cell two cells along pulled
    /// up: the face pulled up, which pushed back flush lands its corners on the corners of the cells round it.
    fn block_and_cell_pulled_up() -> (HalfEdgeMesh, usize) {
        let mut m = sheet();
        let foot = m.add_polygon_whole(&[[9.5, 11.25, 0.0], [10.5, 11.25, 0.0], [10.5, 11.75, 0.0], [9.5, 11.75, 0.0]]).unwrap();
        pushed_whole(&mut m, foot, 1.0).unwrap();
        let cell = below(&m, 8.5, 11.5).unwrap();
        let up = pushed_whole(&mut m, cell, 0.5).unwrap().0.expect("the cell pulled up");
        (m, up)
    }

    #[test]
    fn a_push_landing_beside_faces_lying_back_to_back_takes_them_apart_as_on_the_whole_mesh() {
        // the cell pulled up pushed back flush, and the cell between it and the block lies under the block
        let (mut m, up) = block_and_cell_pulled_up();
        let (ids, vids) = (Ids::of(&m.face_ids), Ids::of(&m.vertex_ids));
        let mut whole = m.clone();
        let (got, welded, _) = push_near(&mut m, up, -0.5).expect("made on a part");
        let (made, welded_whole) = pushed_whole(&mut whole, up, -0.5).unwrap();
        check(&m);
        same(&canon(&m, &ids, &vids), &canon(&whole, &ids, &vids), "the push back");
        assert_eq!(got.map(|f| face_of(&m, f, &ids)), made.map(|f| face_of(&whole, f, &ids)), "the face pushed");
        assert_eq!(welded.len(), 4, "its corners welded onto the corners round it");
        assert_eq!(sorted(welded), sorted(welded_whole), "the same, by identity");
        // where the block's bottom lay on the cell both are gone: looking up from under the sheet, the block's top is first
        let up_from_under = |m: &HalfEdgeMesh| m.pick_face([9.75, 11.5, -50.0], [0.0, 0.0, 1.0]).map(|(_, t)| t);
        assert_eq!(up_from_under(&m), Some(51.0));
    }

    #[test]
    fn a_corner_with_no_identity_a_push_on_a_part_welds_onto_is_left_out_of_the_welds_as_on_the_whole_mesh() {
        // a corner the cell lands on known by none: the part gives it an identity, which it keeps, but the whole mesh
        // records no weld onto it, and nor does the part
        let (mut m, up) = block_and_cell_pulled_up();
        let corner = m.positions.iter().position(|&p| p == [8.0, 11.0, 0.0]).expect("a corner of the cell's");
        m.vertex_ids[corner] = 0;
        let mut whole = m.clone();
        let (_, welded, _) = push_near(&mut m, up, -0.5).expect("made on a part");
        let (_, welded_whole) = pushed_whole(&mut whole, up, -0.5).unwrap();
        assert_ne!(m.vertex_id(corner as u32), 0, "the corner has the identity the part gave it");
        assert_eq!(welded.len(), 3, "the other three corners welded");
        assert_eq!(sorted(welded), sorted(welded_whole), "as on the whole mesh");
    }
}
