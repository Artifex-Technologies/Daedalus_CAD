//! Merging coplanar faces, as SketchUp does: neighbouring faces that lie in one plane become one face, and a point left in the
//! middle of a straight edge (used by no other edge, the edges either side of the same colour, layer, Hide flag and softness,
//! which the edge they become keeps) is removed. Pushing a face of a box again then leaves no seam around the
//! sides, and an STL's triangle pairs become the quads they were drawn as.
//!
//! A group of faces is merged when its border is one outline, round any number of openings (a ring of faces round an opening
//! becomes one face with that opening, as do faces that together hold another face's foot). A group whose border is pinched
//! (a corner it passes twice) or in two pieces is left as it is.

use crate::Mesh;
use std::collections::{BTreeMap, HashMap, HashSet};

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn p(m: &Mesh, i: u32) -> V3 {
    let q = m.positions[i as usize];
    [q[0], q[1], q[2]]
}

/// A face's plane: unit normal (Newell) and offset, or None for a face with no area.
fn plane(m: &Mesh, f: &[u32]) -> Option<(V3, f64)> {
    plane_of(&m.positions, f)
}

/// The plane of the loop `f` of corners among `positions` (see [`plane`]).
pub(crate) fn plane_of(positions: &[[f64; 3]], f: &[u32]) -> Option<(V3, f64)> {
    let p = |i: u32| positions[i as usize];
    let mut n = [0.0; 3];
    for i in 0..f.len() {
        let (a, b) = (p(f[i]), p(f[(i + 1) % f.len()]));
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let l = len(n);
    if l < 1e-12 {
        return None;
    }
    let n = [n[0] / l, n[1] / l, n[2] / l];
    Some((n, dot(n, p(f[0]))))
}

/// Whether the corners `b` of a face lie in the plane `(na, da)` of another, `(nb, db)` its own, and both face the same way:
/// the test two faces sharing an edge are merged by (`tol` a distance, so it means the same at any size).
pub(crate) fn same_plane((na, da): (V3, f64), (nb, db): (V3, f64), mut b: impl Iterator<Item = V3>, tol: f64) -> bool {
    dot(na, nb) > 1.0 - 1e-6 && b.all(|q| (dot(na, q) - da).abs() <= tol) && (da - db).abs() <= tol * 4.0
}

/// Whether `v` lies in the middle of a straight run from `a` to `b` (within `tol`, a distance): the test a point between two
/// edges goes by.
pub(crate) fn in_line(a: V3, v: V3, b: V3, tol: f64) -> bool {
    let (d1, d2) = (sub(v, a), sub(b, v));
    let (l1, l2) = (len(d1), len(d2));
    l1 > 0.0 && l2 > 0.0 && len(cross(d1, d2)) <= tol * (l1 + l2) && dot(d1, d2) > 0.0
}

/// What edges carry of their own (their colour, layer, Hide flag and whether they are soft), by their ends.
pub(crate) struct Marks {
    colours: HashMap<(u32, u32), [u8; 3]>,
    layers: HashMap<(u32, u32), u16>,
    hidden: HashSet<(u32, u32)>,
    soft: HashSet<(u32, u32)>,
}

impl Marks {
    /// The marks of a mesh's lists of edge colours, edge layers, hidden edges and seams.
    pub(crate) fn of(colours: &[([u32; 2], [u8; 3])], layers: &[([u32; 2], u16)], hidden: &[[u32; 2]], seams: &[[u32; 2]]) -> Self {
        let key = |[a, b]: [u32; 2]| (a.min(b), a.max(b));
        Marks {
            colours: colours.iter().map(|&(e, c)| (key(e), c)).collect(),
            layers: layers.iter().map(|&(e, l)| (key(e), l)).collect(),
            hidden: hidden.iter().map(|&e| key(e)).collect(),
            soft: seams.iter().map(|&e| key(e)).collect(),
        }
    }

    /// What the edge between `a` and `b` carries: its colour, layer, Hide flag and whether it is soft.
    pub(crate) fn at(&self, a: u32, b: u32) -> (Option<[u8; 3]>, u16, bool, bool) {
        let k = (a.min(b), a.max(b));
        (self.colours.get(&k).copied(), self.layers.get(&k).copied().unwrap_or(0), self.hidden.contains(&k), self.soft.contains(&k))
    }
}

/// The set `x` is in, by its root (union-find, halving the path on the way).
pub(crate) fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// The border of a group of faces lying in one plane and facing `n` (the edges of their outlines whose reverse is not in the
/// group) as one outline and the openings it goes round, or None when it is not that: the group is not cleanly oriented, its
/// border is pinched (a corner it passes twice) or in two pieces, or a loop has no area. The faces' own openings are not
/// among those returned.
pub(crate) fn outline(m: &Mesh, group: &[usize], n: V3, tol: f64) -> Option<(Vec<u32>, Vec<Vec<u32>>)> {
    let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
    for &f in group {
        let r = &m.faces[f];
        for i in 0..r.len() {
            *directed.entry((r[i], r[(i + 1) % r.len()])).or_default() += 1;
        }
    }
    let mut next: HashMap<u32, u32> = HashMap::new();
    for (&(a, b), &k) in &directed {
        if k != 1 {
            return None; // the group is not cleanly oriented
        }
        if !directed.contains_key(&(b, a)) && next.insert(a, b).is_some() {
            return None; // a corner the border passes twice: a pinch
        }
    }
    // its loops, each from its lowest corner
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    let mut loops: Vec<Vec<u32>> = Vec::new();
    for start in starts {
        let Some(mut at) = next.remove(&start) else { continue }; // on a loop already
        let mut ring = vec![start];
        while at != start {
            ring.push(at);
            at = next.remove(&at)?;
        }
        loops.push(ring);
    }
    if loops.len() == 1 {
        return loops.pop().map(|l| (l, Vec::new()));
    }
    // the outline runs round `n`, the openings the other way, each inside the outline (they share no corner with it)
    let areas: Vec<f64> = loops.iter().map(|l| crate::collapse::area_about(m, l, n)).collect();
    if areas.iter().any(|a| a.abs() <= tol * tol) || areas.iter().filter(|&&a| a > 0.0).count() != 1 {
        return None;
    }
    let outer = loops.remove(areas.iter().position(|&a| a > 0.0)?);
    let ring: Vec<V3> = outer.iter().map(|&v| p(m, v)).collect();
    loops.iter().all(|h| crate::halfedge::point_in_ring(&ring, p(m, h[0]), n)).then_some((outer, loops))
}

/// Faces `a` and `b` as one face, its outline and its openings (theirs, and any the two make together), if they lie in one
/// plane, face the same way and together make one outline (the Eraser on the edge between them, as in SketchUp). None
/// otherwise.
pub(crate) fn join_pair(mesh: &Mesh, a: usize, b: usize, tol: f64) -> Option<(Vec<u32>, Vec<Vec<u32>>)> {
    if !coplanar(mesh, a, b, tol) {
        return None;
    }
    let (n, _) = plane(mesh, &mesh.faces[a])?;
    let (ring, made) = outline(mesh, &[a, b], n, tol)?;
    Some((ring, mesh.holes_of(a).iter().chain(mesh.holes_of(b)).cloned().chain(made).collect()))
}

/// Whether faces `a` and `b` lie in one plane (within `tol`) and face the same way.
pub(crate) fn coplanar(mesh: &Mesh, a: usize, b: usize, tol: f64) -> bool {
    let (Some(pa), Some(pb)) = (plane(mesh, &mesh.faces[a]), plane(mesh, &mesh.faces[b])) else { return false };
    same_plane(pa, pb, mesh.faces[b].iter().map(|&v| p(mesh, v)), tol)
}

/// Merges coplanar neighbours. A merged face keeps the identity ([`crate::FaceId`]) of the first face joined into it (the one
/// with the lowest index). `tol` is the distance (model units) within which two planes count as one. Returns the merged mesh
/// and, for every face of `mesh`, the index of the face it became part of.
pub fn merge_coplanar(mesh: &Mesh, tol: f64) -> (Mesh, Vec<usize>) {
    merge_coplanar_touching(mesh, tol, &vec![true; mesh.faces.len()])
}

/// [`merge_coplanar`] for the faces an edit touched (`touched`, one flag per face): two faces join only when one of them was
/// touched, and only a touched face's corners go as points in the middle of a straight edge. Lines drawn elsewhere (a face
/// split in two away from a Push/Pull) stay.
pub fn merge_coplanar_touching(mesh: &Mesh, tol: f64, touched: &[bool]) -> (Mesh, Vec<usize>) {
    let mut on_touched = vec![false; mesh.positions.len()];
    for (fi, f) in mesh.faces.iter().enumerate() {
        if touched.get(fi).copied().unwrap_or(true) {
            for &v in f.iter().chain(mesh.holes_of(fi).iter().flatten()) {
                on_touched[v as usize] = true;
            }
        }
    }
    merge_marked(mesh, tol, touched, &|v| on_touched[v as usize])
}

/// [`merge_coplanar`] where two faces join only when one of them is marked in `joins` (one flag per face), and a point in
/// the middle of a straight edge goes only when `may_go` holds for it.
pub(crate) fn merge_marked(mesh: &Mesh, tol: f64, joins: &[bool], may_go: &dyn Fn(u32) -> bool) -> (Mesh, Vec<usize>) {
    let touched = |f: usize| joins.get(f).copied().unwrap_or(true);
    let planes: Vec<Option<(V3, f64)>> = mesh.faces.iter().map(|f| plane(mesh, f)).collect();
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    // faces on each undirected edge
    let mut on_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            on_edge.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    for faces in on_edge.values() {
        let [a, b] = faces[..] else { continue }; // only an edge between exactly two faces
        if !touched(a) && !touched(b) {
            continue;
        }
        let (Some(pa), Some(pb)) = (planes[a], planes[b]) else { continue };
        if same_plane(pa, pb, mesh.faces[b].iter().map(|&v| p(mesh, v)), tol) {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb {
                parent[ra] = rb;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for fi in 0..mesh.faces.len() {
        let r = find(&mut parent, fi);
        groups.entry(r).or_default().push(fi);
    }
    let mut faces: Vec<Vec<u32>> = vec![];
    let mut holes: Vec<Vec<Vec<u32>>> = vec![];
    let mut colors: Vec<Option<crate::Paint>> = vec![];
    let mut hidden: Vec<bool> = vec![];
    let mut layers: Vec<u16> = vec![];
    let mut ids: Vec<crate::FaceId> = vec![];
    let mut map = vec![0usize; mesh.faces.len()];
    for members in groups.values() {
        // faces of different colours, or of which one is hidden and one not, stay apart
        let same_color = members.iter().all(|&i| {
            mesh.color_of(i) == mesh.color_of(members[0])
                && mesh.hide_flag(i) == mesh.hide_flag(members[0])
                && mesh.layer_of(i) == mesh.layer_of(members[0])
        });
        let merged = match planes[members[0]] {
            Some((n, _)) if members.len() > 1 && same_color => outline(mesh, members, n, tol),
            _ => None,
        };
        match merged {
            Some((loop_, made)) => {
                for &i in members {
                    map[i] = faces.len();
                }
                faces.push(loop_);
                // the openings of the faces joined and those they make together, all in the one face now
                holes.push(members.iter().flat_map(|&i| mesh.holes_of(i).iter().cloned()).chain(made).collect());
                colors.push(mesh.color_of(members[0]));
                hidden.push(mesh.hide_flag(members[0]));
                layers.push(mesh.layer_of(members[0]));
                // the joined face is the first of the faces joined (the lowest index), and keeps its identity
                ids.push(mesh.face_id(members[0]));
            }
            None => {
                for &i in members {
                    map[i] = faces.len();
                    faces.push(mesh.faces[i].clone());
                    holes.push(mesh.holes_of(i).to_vec());
                    colors.push(mesh.color_of(i));
                    hidden.push(mesh.hide_flag(i));
                    layers.push(mesh.layer_of(i));
                    ids.push(mesh.face_id(i));
                }
            }
        }
    }
    // a point in the middle of a straight edge, used by no other edge, goes (one that may)
    let mut neighbours: HashMap<u32, Vec<u32>> = HashMap::new();
    for f in faces.iter().chain(holes.iter().flatten()) {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            neighbours.entry(a).or_default().push(b);
            neighbours.entry(b).or_default().push(a);
        }
    }
    // a loose line at a corner keeps it
    for &[a, b] in &mesh.lines {
        neighbours.entry(a).or_default().push(b);
        neighbours.entry(b).or_default().push(a);
    }
    // what an edge carries of its own, looked up once a point may go: the two edges through a point that goes agree on it,
    // and the edge they become keeps it
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let lookup: std::cell::OnceCell<Marks> = std::cell::OnceCell::new();
    let marks =
        |a: u32, b: u32| lookup.get_or_init(|| Marks::of(&mesh.edge_colors, &mesh.edge_layers, &mesh.hidden_edges, &mesh.seams)).at(a, b);
    let straight = |v: u32| -> bool {
        if !may_go(v) {
            return false;
        }
        let mut n = neighbours[&v].clone();
        n.sort_unstable();
        n.dedup();
        let [a, b] = n[..] else { return false };
        in_line(p(mesh, a), p(mesh, v), p(mesh, b), tol) && marks(a, v) == marks(v, b)
    };
    // each edge joined through points that go, (low end, high end), and one of its pieces
    let mut joined: Vec<((u32, u32), (u32, u32))> = Vec::new();
    for f in faces.iter_mut().chain(holes.iter_mut().flatten()) {
        if f.len() > 3 {
            let goes: Vec<bool> = f.iter().map(|&v| straight(v)).collect();
            let kept = goes.iter().filter(|&&g| !g).count();
            if kept >= 3 && kept < f.len() {
                let k = f.len();
                for i in (0..k).filter(|&i| goes[i] && !goes[(i + k - 1) % k]) {
                    let from = f[(i + k - 1) % k];
                    let to = (i..i + k).find(|&j| !goes[j % k]).map(|j| f[j % k]).expect("a corner kept");
                    joined.push((key(from, to), (from, f[i])));
                }
                *f = f.iter().zip(&goes).filter(|(_, &g)| !g).map(|(&v, _)| v).collect();
            }
        }
    }
    joined.sort_unstable();
    joined.dedup_by_key(|j| j.0);
    // only the vertices still used, numbered in their old order
    let mut used = vec![false; mesh.positions.len()];
    for f in faces.iter().chain(holes.iter().flatten()) {
        for &v in f {
            used[v as usize] = true;
        }
    }
    for l in &mesh.lines {
        for &v in l {
            used[v as usize] = true;
        }
    }
    let mut renumber = vec![u32::MAX; mesh.positions.len()];
    let mut out = Mesh::new();
    for (i, &u) in used.iter().enumerate() {
        if u {
            renumber[i] = out.add_vertex(mesh.positions[i]);
            out.set_vertex_id(renumber[i], mesh.vertex_id(i as u32));
        }
    }
    for f in faces {
        out.add_face(f.iter().map(|&v| renumber[v as usize]).collect());
    }
    out.lines = mesh.lines.iter().map(|l| l.map(|v| renumber[v as usize])).collect();
    out.colors = colors;
    out.hidden = hidden;
    while out.hidden.last() == Some(&false) {
        out.hidden.pop();
    }
    out.face_layers = layers;
    while out.face_layers.last() == Some(&0) {
        out.face_layers.pop();
    }
    out.face_ids = ids;
    while out.face_ids.last() == Some(&0) {
        out.face_ids.pop();
    }
    out.layers_off = mesh.layers_off.clone();
    out.edge_layers = mesh
        .edge_layers
        .iter()
        .map(|&(l, n)| (l.map(|v| renumber[v as usize]), n))
        .filter(|(l, _)| l[0] != u32::MAX && l[1] != u32::MAX)
        .collect();
    out.edge_colors = mesh
        .edge_colors
        .iter()
        .map(|&(l, c)| (l.map(|v| renumber[v as usize]), c))
        .filter(|(l, _)| l[0] != u32::MAX && l[1] != u32::MAX)
        .collect();
    out.holes = holes.into_iter().map(|hs| hs.into_iter().map(|h| h.iter().map(|&v| renumber[v as usize]).collect()).collect()).collect();
    out.seams = mesh.seams.iter().map(|l| l.map(|v| renumber[v as usize])).filter(|l| l[0] != u32::MAX && l[1] != u32::MAX).collect();
    out.hidden_edges =
        mesh.hidden_edges.iter().map(|l| l.map(|v| renumber[v as usize])).filter(|l| l[0] != u32::MAX && l[1] != u32::MAX).collect();
    for ((a, b), (x, y)) in joined {
        let (colour, layer, hidden, seam) = marks(x, y);
        let [a, b] = [a, b].map(|v| renumber[v as usize]);
        out.set_edge_color(a, b, colour);
        out.set_edge_layer(a, b, layer);
        out.set_edge_hidden(a, b, hidden);
        if seam {
            out.seams.push([a, b]);
        }
    }
    (out, map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HalfEdgeMesh;

    fn quad_box() -> Mesh {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 2.0, 0.0], [0.0, 2.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m
    }

    #[test]
    fn a_box_pushed_twice_has_no_seam() {
        let mut h = HalfEdgeMesh::from_mesh(&quad_box()).unwrap();
        let top = h.push_pull(0, 1.0).unwrap();
        let top = h.push_pull(top, 0.5).unwrap();
        let before = h.to_mesh();
        // the side walls stretched with the push: no band of faces stacked on the old walls
        assert_eq!(before.faces.len(), 6, "a box again");
        let (after, map) = merge_coplanar(&before, 1e-5);
        assert_eq!(after.faces.len(), 6, "a box again");
        assert_eq!(after.positions.len(), 8, "the seam's corners are gone");
        assert!(after.faces.iter().all(|f| f.len() == 4));
        let h2 = HalfEdgeMesh::from_mesh(&after).unwrap();
        assert!(h2.is_closed());
        assert_eq!(h2.euler_characteristic(), 2);
        assert!((h2.signed_volume() - h.signed_volume()).abs() < 1e-4 && (h2.signed_volume() - 9.0).abs() < 1e-4, "{}", h2.signed_volume());
        assert!(map[top] < after.faces.len());
        assert_eq!(after.faces[map[top]].len(), 4, "the pushed face is still the top");
    }

    #[test]
    fn triangle_pairs_become_quads() {
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ] {
            m.add_vertex(p);
        }
        for q in [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]] {
            m.add_face(vec![q[0], q[1], q[2]]);
            m.add_face(vec![q[0], q[2], q[3]]);
        }
        let (after, _) = merge_coplanar(&m, 1e-5);
        assert_eq!(after.faces.len(), 6);
        assert!(HalfEdgeMesh::from_mesh(&after).unwrap().is_closed());
    }

    #[test]
    fn a_ring_of_faces_round_an_opening_becomes_one_face_with_that_opening() {
        // DAE-97: four quads round a square opening, the first with a small opening of its own: one face, its outline the
        // ring's outside, round both openings
        let mut m = Mesh::new();
        let pts = [[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [0.0, 3.0], [1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]];
        for [x, y] in pts.into_iter().chain([[1.4, 0.2], [1.6, 0.2], [1.6, 0.4], [1.4, 0.4]]) {
            m.add_vertex([x, y, 0.0]);
        }
        for f in [[0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]] {
            m.add_face(f.to_vec());
        }
        m.set_holes(0, vec![vec![8, 11, 10, 9]]);
        for f in 0..4 {
            m.set_face_id(f, 40 + f as u64);
        }
        let (after, map) = merge_coplanar(&m, 1e-5);
        assert_eq!(after.faces, vec![vec![0, 1, 2, 3]], "one face, the ring's outside its outline");
        assert_eq!(after.holes_of(0), &[vec![8, 11, 10, 9], vec![4, 7, 6, 5]], "its own opening, and the one the ring made");
        assert_eq!(map, vec![0; 4]);
        assert_eq!(after.face_ids, vec![40], "the first face's identity");
        let h = HalfEdgeMesh::from_mesh(&after).unwrap();
        assert_eq!(h.face_holes(0).len(), 2);
        // 9, less the opening 1 and the small one 0.04
        let area: f64 = after.triangulate_face(0).iter().map(|t| crate::inspect::area(&after.positions, t)).sum();
        assert!((area - 7.96).abs() < 1e-9, "{area}");
    }

    #[test]
    fn a_ring_pinched_at_a_corner_is_left_as_it_is() {
        // two faces round a diamond whose bottom corner lies on the outline: their border passes that corner twice
        let mut m = Mesh::new();
        for [x, y] in [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0], [1.0, 1.5], [1.0, 2.0], [0.0, 2.0], [2.0, 0.0], [2.0, 2.0], [1.5, 1.0]] {
            m.add_vertex([x, y, 0.0]);
        }
        m.add_face(vec![0, 1, 2, 3, 4, 5]);
        m.add_face(vec![1, 6, 7, 4, 3, 8]);
        let (after, _) = merge_coplanar(&m, 1e-5);
        assert_eq!(after.faces.len(), 2);
        assert!(after.holes.iter().all(Vec::is_empty));
    }

    #[test]
    fn a_point_on_a_straight_edge_goes_only_when_the_edges_either_side_carry_the_same_marks() {
        // two squares side by side, joined: the corners in the middle of the long sides lie on straight edges. The bottom's
        // halves are of different colours, so its middle stays; the top's are both green, on layer 2 and hidden, so its
        // middle goes and the long edge they become is all three
        let mut w = Mesh::new();
        for [x, y] in [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [0.0, 1.0], [1.0, 1.0], [2.0, 1.0]] {
            w.add_vertex([x, y, 0.0]);
        }
        w.add_face(vec![0, 1, 4, 3]);
        w.add_face(vec![1, 2, 5, 4]);
        let (red, blue, green) = ([200, 0, 0], [0, 0, 200], [0, 200, 0]);
        w.set_edge_color(0, 1, Some(red));
        w.set_edge_color(1, 2, Some(blue));
        for (a, b) in [(3, 4), (4, 5)] {
            w.set_edge_color(a, b, Some(green));
            w.set_edge_layer(a, b, 2);
            w.set_edge_hidden(a, b, true);
        }
        let (m, _) = merge_coplanar(&w, 1e-9);
        // the top's middle gone, the corners after it one down
        assert_eq!(m.faces, vec![vec![0, 1, 2, 4, 3]]);
        assert_eq!((m.edge_color(0, 1), m.edge_color(1, 2)), (Some(red), Some(blue)));
        assert_eq!((m.edge_color(3, 4), m.edge_layer(3, 4), m.edge_hide_flag(3, 4)), (Some(green), 2, true));
        assert_eq!((m.edge_colors.len(), m.edge_layers.len(), m.hidden_edges.len()), (3, 1, 1), "nothing left of the pieces");
    }

    #[test]
    fn faces_at_an_angle_stay_apart() {
        // two quads at an angle (a fold) stay two
        let mut fold = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]] {
            fold.add_vertex(p);
        }
        fold.add_face(vec![0, 1, 2, 3]);
        fold.add_face(vec![3, 2, 4, 5]);
        assert_eq!(merge_coplanar(&fold, 1e-5).0.faces.len(), 2);
    }

    #[test]
    fn a_merged_face_keeps_the_identity_of_the_first_face_joined() {
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        h.add_polygon(&[[1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0]]).unwrap();
        h.add_polygon(&[[5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [6.0, 1.0, 0.0], [5.0, 1.0, 0.0]]).unwrap();
        let (a, b, c) = (h.face_id(0), h.face_id(1), h.face_id(2));
        let (m, map) = merge_coplanar(&h.to_mesh(), 1e-9);
        // the two touching squares were separate faces with their own corners: weld them first
        assert_eq!(m.faces.len(), 3, "unwelded squares do not merge");
        assert_eq!(m.face_ids, vec![a, b, c], "and each keeps its own identity");
        assert_eq!(map.len(), 3);
        // a welded pair
        let mut w = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], [2.0, 1.0, 0.0]] {
            w.add_vertex(p);
        }
        w.add_face(vec![0, 1, 4, 3]);
        w.add_face(vec![1, 2, 5, 4]);
        w.set_face_id(0, 70);
        w.set_face_id(1, 71);
        let (m, map) = merge_coplanar(&w, 1e-9);
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.face_ids, vec![70], "the first one's");
        assert_eq!(map, vec![0, 0]);
        // the same with the order the other way round: the lower index still wins
        w.set_face_id(0, 71);
        w.set_face_id(1, 70);
        assert_eq!(merge_coplanar(&w, 1e-9).0.face_ids, vec![71]);
        // faces after a merged pair keep theirs
        w.add_vertex([5.0, 0.0, 1.0]);
        w.add_vertex([6.0, 0.0, 1.0]);
        w.add_vertex([5.0, 1.0, 1.0]);
        w.add_face(vec![6, 7, 8]);
        w.set_face_id(2, 99);
        assert_eq!(merge_coplanar(&w, 1e-9).0.face_ids, vec![71, 99]);
    }
}
