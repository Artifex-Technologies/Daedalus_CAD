//! What an edit made, found by identity, for [`crate::Model`] to put on the current layer (see `Model::settle_layers`): the
//! faces with identities the geometry before it lacks and the loose lines and edges of theirs that were not there, less the
//! pieces of what it cut. Worked out on the whole geometry before and after the edit, or on the part of it the edit was made
//! on ([`crate::halfedge::Part`]): what lies outside a part is as it was.

use crate::mesh::edge_layer_of;
use crate::{FaceId, Mesh, VertexId};
use std::collections::{HashMap, HashSet};

/// What lies outside the geometry compared when that is a part of a mesh: the edges of the part as it was that faces outside
/// it still have, and the corners the edited part lacks that the mesh keeps (by identity, where they are).
#[derive(Default)]
pub(crate) struct Outside<'a> {
    pub(crate) kept: &'a [[VertexId; 2]],
    pub(crate) at: &'a [(VertexId, [f64; 3])],
}

/// An edge by its ends' identities, the lower first; None when an end has none (it is known by none).
fn edge_key(m: &Mesh, (a, b): (u32, u32)) -> Option<[VertexId; 2]> {
    let (x, y) = (m.vertex_id(a), m.vertex_id(b));
    (x != 0 && y != 0).then_some([x.min(y), x.max(y)])
}

/// The faces of `now` an edit made from `was` that are still on Layer0, and the loose lines and edges of those faces it made
/// still on Layer0, by their numbers in `now` (see `Model::settle_layers`). A face is made when its identity is new, and an
/// edge when no edge of `was` joined its ends' identities; but a piece of an edge or line the edit cut is not (both its ends
/// lie on one that is gone, where it was or between where its ends are now when a push moved them), nor a piece of a face
/// the edit cut along edges that were there (each edge of it was there, whole or in pieces, and it lies in a face that was
/// there, facing its way). `tol` is the tolerance of the whole mesh `now` lies in, ten times over.
pub(crate) fn made(was: &Mesh, now: &Mesh, outside: Outside, tol: f64) -> (Vec<usize>, Vec<[u32; 2]>) {
    let old: HashSet<FaceId> = (0..was.faces.len()).map(|f| was.face_id(f)).collect();
    let mut new: Vec<usize> = (0..now.faces.len()).filter(|&f| !old.contains(&now.face_id(f)) && now.layer_of(f) == 0).collect();
    let there: HashSet<[VertexId; 2]> = was.all_edges().into_iter().filter_map(|e| edge_key(was, e)).collect();
    let not_there = |&[a, b]: &[u32; 2]| {
        let (x, y) = (now.vertex_id(a), now.vertex_id(b));
        !there.contains(&[x.min(y), x.max(y)])
    };
    // edges: the loose lines that are new, and the edges of the new faces, still on Layer0
    let on_layer0 = |&[a, b]: &[u32; 2]| edge_layer_of(&now.edge_layers, a, b) == 0;
    let mut edges: Vec<[u32; 2]> = now.lines.iter().copied().filter(|e| not_there(e) && on_layer0(e)).collect();
    if new.is_empty() && edges.is_empty() {
        return (new, edges);
    }
    // the pieces of the edges and lines the edit cut (by a line drawn across one or from its middle, or where a push
    // stretched one across another, as a block's foot pushed past the slab's edge): each piece lies on the edge where it
    // was, or where its ends are now when both are still there (a push moved one)
    let kept: HashSet<[VertexId; 2]> =
        now.all_edges().into_iter().filter_map(|e| edge_key(now, e)).chain(outside.kept.iter().copied()).collect();
    let at: HashMap<VertexId, [f64; 3]> =
        (0..now.positions.len()).map(|v| (now.vertex_id(v as u32), now.positions[v])).chain(outside.at.iter().copied()).collect();
    let gone: Vec<[[f64; 3]; 2]> = was
        .all_edges()
        .into_iter()
        .filter_map(|e| Some((e, edge_key(was, e).filter(|k| !kept.contains(k))?)))
        .flat_map(|((a, b), [x, y])| {
            let then = [was.positions[a as usize], was.positions[b as usize]];
            let moved = at.get(&x).zip(at.get(&y)).map(|(&p, &q)| [p, q]).filter(|&ends| ends != then);
            std::iter::once(then).chain(moved)
        })
        .collect();
    let on = |v: u32, [p, q]: [[f64; 3]; 2]| crate::imprint::on_segment(now.positions[v as usize], p, q, tol).is_some();
    let piece = |&[a, b]: &[u32; 2]| gone.iter().any(|&g| on(a, g) && on(b, g));
    // the pieces of the faces the edit cut along edges that were there (the slab's top a block's foot pushed right across it
    // cuts in two): each edge of one was there, whole or in pieces, and it lies in a face that was there, facing its way. A
    // piece cut off by a new edge (a line drawn across a face, the foot of the walls a push builds) is made by it
    let cut_only = |f: usize| {
        now.loops(f).all(|r| {
            (0..r.len()).all(|i| {
                let e = [r[i], r[(i + 1) % r.len()]];
                !not_there(&e) || piece(&e)
            })
        })
    };
    let in_a_face_there = |f: usize| {
        let Some((n, _)) = crate::imprint::face_plane(now, &now.faces[f]) else { return false };
        // a point inside it: the middle of its largest triangle
        let p = |v: u32| now.positions[v as usize];
        let size = |t: &[u32; 3]| {
            let c = crate::inspect::cross(crate::imprint::sub(p(t[1]), p(t[0])), crate::imprint::sub(p(t[2]), p(t[0])));
            crate::inspect::dot(c, c)
        };
        let Some(t) = now.triangulate_face(f).into_iter().max_by(|s, t| size(s).total_cmp(&size(t))) else { return false };
        let mid = [0, 1, 2].map(|k| (p(t[0])[k] + p(t[1])[k] + p(t[2])[k]) / 3.0);
        (0..was.faces.len()).any(|g| {
            let facing = crate::imprint::face_plane(was, &was.faces[g]).is_some_and(|(m, _)| crate::inspect::dot(n, m) > 1.0 - 1e-6);
            facing && crate::imprint::on_face(was, g, mid, tol)
        })
    };
    new.retain(|&f| !(cut_only(f) && in_a_face_there(f)));
    let rings = new.iter().flat_map(|&f| {
        let ring = &now.faces[f];
        (0..ring.len()).map(move |i| [ring[i], ring[(i + 1) % ring.len()]])
    });
    edges.extend(rings.filter(|e| not_there(e) && on_layer0(e)));
    edges.retain(|e| !piece(e));
    (new, edges)
}
