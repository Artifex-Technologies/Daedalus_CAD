//! What Push/Pull leaves behind when a face is moved onto other geometry, tidied the way SketchUp does: the walls that shrink
//! to nothing go, a face that lands on the opposite face of the solid takes it away, and a face that lands in the opening it
//! came out of fills that opening. Works on an interchange [`Mesh`] whose face was just moved by translating its vertices.

use crate::Mesh;
use std::collections::{HashMap, HashSet};

type V3 = [f64; 3];

fn dist(a: V3, b: V3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Whether `a` and `b` are the same loop run in opposite directions, from any starting corner.
fn reverse_of(a: &[u32], b: &[u32]) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let Some(at) = b.iter().position(|&v| v == a[0]) else { return false };
    let n = a.len();
    (0..n).all(|i| a[i] == b[(at + n - i) % n])
}

/// A ring without the corners that repeat the one before (after two vertices were welded into one).
fn dedupe(ring: &mut Vec<u32>) {
    ring.dedup();
    while ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
}

/// Takes face `f` out; `track` follows the face it points at (None once that face is gone).
fn remove(m: &mut Mesh, f: usize, track: &mut Option<usize>) {
    m.remove_face_loops(f);
    *track = match *track {
        Some(t) if t == f => None,
        Some(t) if t > f => Some(t - 1),
        other => other,
    };
}

/// Welds each of `moved` onto the vertex it now coincides with, drops what collapsed, cancels back-to-back faces, fills the
/// openings that were closed and removes the vertices no longer used. Returns where `face` went (None when it vanished).
/// `moved` is left alone when nothing coincides.
pub(crate) fn settle(m: &mut Mesh, moved: &[u32], face: usize) -> Option<usize> {
    let tol = m.tolerance();
    let is_moved: HashSet<u32> = moved.iter().copied().collect();
    let mut weld: HashMap<u32, u32> = HashMap::new();
    for &v in moved {
        let at = m.positions[v as usize];
        // the lowest numbered vertex that is not itself moved, so repeated welds agree
        if let Some(w) = (0..m.positions.len() as u32).find(|w| !is_moved.contains(w) && dist(m.positions[*w as usize], at) <= tol) {
            weld.insert(v, w);
        }
    }
    if weld.is_empty() {
        let mut track = Some(face);
        punch(m, &mut track);
        compact(m);
        return track;
    }
    let map = |v: u32| weld.get(&v).copied().unwrap_or(v);
    for ring in m.faces.iter_mut().chain(m.holes.iter_mut().flatten()) {
        ring.iter_mut().for_each(|v| *v = map(*v));
        dedupe(ring);
    }
    m.lines = m.lines.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.seams = m.seams.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.hidden_edges = m.hidden_edges.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.edge_layers = m.edge_layers.iter().map(|&(l, n)| (l.map(map), n)).filter(|(l, _)| l[0] != l[1]).collect();
    for hs in m.holes.iter_mut() {
        hs.retain(|h| h.len() >= 3);
    }

    let mut track = Some(face);
    // the walls that shrank to a line or a point
    let mut f = 0;
    while f < m.faces.len() {
        if m.faces[f].len() < 3 {
            remove(m, f, &mut track);
        } else {
            f += 1;
        }
    }
    // two faces on the same corners, back to back: the solid is gone between them
    let mut a = 0;
    'next: while a < m.faces.len() {
        if m.holes_of(a).is_empty() {
            for b in a + 1..m.faces.len() {
                if m.holes_of(b).is_empty() && reverse_of(&m.faces[a], &m.faces[b]) {
                    remove(m, b, &mut track);
                    remove(m, a, &mut track);
                    continue 'next;
                }
            }
        }
        a += 1;
    }
    // a face that exactly fills an opening of another face closes it
    let mut x = 0;
    while x < m.faces.len() {
        let filler = (0..m.holes_of(x).len()).find_map(|h| {
            let hole = &m.holes_of(x)[h];
            (0..m.faces.len()).find(|&g| g != x && m.holes_of(g).is_empty() && reverse_of(hole, &m.faces[g])).map(|g| (h, g))
        });
        match filler {
            Some((h, g)) => {
                m.holes[x].remove(h);
                let was_tracked = track == Some(g);
                remove(m, g, &mut track);
                if was_tracked {
                    track = Some(if g < x { x - 1 } else { x });
                }
                // the opening may have been the last: look at this face again
                if g < x {
                    x -= 1;
                }
            }
            None => x += 1,
        }
    }
    punch(m, &mut track);
    compact(m);
    track
}

/// A unit normal (Newell) and the plane's offset for a ring, None for a ring with no area.
fn plane(m: &Mesh, ring: &[u32]) -> Option<(V3, f64)> {
    let mut n = [0.0; 3];
    for i in 0..ring.len() {
        let (a, b) = (m.positions[ring[i] as usize], m.positions[ring[(i + 1) % ring.len()] as usize]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l < 1e-12 {
        return None;
    }
    let n = n.map(|c| c / l);
    let p = m.positions[ring[0] as usize];
    Some((n, n[0] * p[0] + n[1] * p[1] + n[2] * p[2]))
}

/// A pushed face that now lies on the back of the face opposite it, inside that face's outline (a pocket pushed all the way
/// through): both go and the other face gets the opening, so the walls end on its edge and the solid has a hole through it.
fn punch(m: &mut Mesh, track: &mut Option<usize>) {
    let Some(f) = *track else { return };
    if f >= m.faces.len() || !m.holes_of(f).is_empty() {
        return;
    }
    let Some((nf, _)) = plane(m, &m.faces[f]) else { return };
    let tol = m.tolerance() * 10.0;
    let ring = m.faces[f].clone();
    let found = (0..m.faces.len()).find(|&g| {
        if g == f {
            return false;
        }
        let Some((ng, dg)) = plane(m, &m.faces[g]) else { return false };
        let at = |v: u32| m.positions[v as usize];
        let outline: Vec<V3> = m.faces[g].iter().map(|&v| at(v)).collect();
        let inside = |p: V3| {
            crate::halfedge::point_in_ring(&outline, p, ng)
                && !m.holes_of(g).iter().any(|h| crate::halfedge::point_in_ring(&h.iter().map(|&v| at(v)).collect::<Vec<_>>(), p, ng))
        };
        ng[0] * nf[0] + ng[1] * nf[1] + ng[2] * nf[2] < -(1.0 - 1e-6)
            && ring.iter().all(|&v| (ng[0] * at(v)[0] + ng[1] * at(v)[1] + ng[2] * at(v)[2] - dg).abs() <= tol && inside(at(v)))
    });
    if let Some(g) = found {
        let mut holes = m.holes_of(g).to_vec();
        holes.push(ring);
        m.set_holes(g, holes);
        remove(m, f, track);
        *track = Some(if g > f { g - 1 } else { g });
    }
}

/// Drops the vertices no face, hole or line uses, numbering the rest in their old order.
pub(crate) fn compact(m: &mut Mesh) {
    let mut used = vec![false; m.positions.len()];
    for &v in m
        .faces
        .iter()
        .chain(m.holes.iter().flatten())
        .flatten()
        .chain(m.lines.iter().flatten())
        .chain(m.seams.iter().flatten())
        .chain(m.hidden_edges.iter().flatten())
        .chain(m.edge_layers.iter().flat_map(|(e, _)| e))
    {
        used[v as usize] = true;
    }
    let mut renumber = vec![u32::MAX; m.positions.len()];
    let mut kept = Vec::new();
    for (i, &u) in used.iter().enumerate() {
        if u {
            renumber[i] = kept.len() as u32;
            kept.push(m.positions[i]);
        }
    }
    m.positions = kept;
    for v in m.faces.iter_mut().chain(m.holes.iter_mut().flatten()).flatten() {
        *v = renumber[*v as usize];
    }
    for l in m.lines.iter_mut().chain(m.seams.iter_mut()).chain(m.hidden_edges.iter_mut()) {
        *l = l.map(|v| renumber[v as usize]);
    }
    for (l, _) in &mut m.edge_layers {
        *l = l.map(|v| renumber[v as usize]);
    }
}
