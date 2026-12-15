//! What Push/Pull leaves behind when a face is moved onto other geometry, tidied the way SketchUp does: the walls that shrink
//! to nothing go, a face that lands on the opposite face of the solid takes it away, a face that lands in the opening it came
//! out of fills that opening, an edge that lands along another edge joins it, and where faces land on each other back to back
//! the part they share goes from both. Works on an interchange [`Mesh`] whose face was just moved by translating its vertices.

use crate::{Mesh, TopologyError};
use std::collections::{HashMap, HashSet};

type V3 = [f64; 3];

/// A face's loops: its outline, then its holes.
type Piece = (Vec<u32>, Vec<Vec<u32>>);

fn dist(a: V3, b: V3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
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
/// openings that were closed, puts the corners that came to lie along edges into them, takes apart faces that came to lie on
/// each other back to back, traces again the faces whose own loops came to share an edge, and removes the vertices no longer
/// used. Returns where `face` went (None when it vanished); [`TopologyError::NoValidSolid`] when faces that landed on each
/// other cannot be taken apart into faces.
pub(crate) fn settle(m: &mut Mesh, moved: &[u32], face: usize) -> Result<Option<usize>, TopologyError> {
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
    let mut track = Some(face);
    if !weld.is_empty() {
        collapse_welded(m, &weld, &mut track);
    }
    // the moved corners where they are now
    let landed: HashSet<u32> = moved.iter().map(|v| weld.get(v).copied().unwrap_or(*v)).collect();
    split_at_corners(m, &landed, tol);
    take_apart(m, &landed, &mut track, tol)?;
    retrace(m, &landed);
    compact(m);
    Ok(track)
}

/// Welds the vertices as `weld` says and drops what collapsed: walls that shrank to a line, faces left back to back on the same
/// corners, and openings exactly filled by a face.
fn collapse_welded(m: &mut Mesh, weld: &HashMap<u32, u32>, track: &mut Option<usize>) {
    let map = |v: u32| weld.get(&v).copied().unwrap_or(v);
    for ring in m.faces.iter_mut().chain(m.holes.iter_mut().flatten()) {
        ring.iter_mut().for_each(|v| *v = map(*v));
        dedupe(ring);
    }
    m.lines = m.lines.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.seams = m.seams.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.hidden_edges = m.hidden_edges.iter().map(|l| l.map(map)).filter(|l| l[0] != l[1]).collect();
    m.edge_layers = m.edge_layers.iter().map(|&(l, n)| (l.map(map), n)).filter(|(l, _)| l[0] != l[1]).collect();
    m.edge_colors = m.edge_colors.iter().map(|&(l, c)| (l.map(map), c)).filter(|(l, _)| l[0] != l[1]).collect();
    for hs in m.holes.iter_mut() {
        hs.retain(|h| h.len() >= 3);
    }

    // the walls that shrank to a line or a point
    let mut f = 0;
    while f < m.faces.len() {
        if m.faces[f].len() < 3 {
            remove(m, f, track);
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
                    remove(m, b, track);
                    remove(m, a, track);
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
                let was_tracked = *track == Some(g);
                remove(m, g, track);
                if was_tracked {
                    *track = Some(if g < x { x - 1 } else { x });
                }
                // the opening may have been the last: look at this face again
                if g < x {
                    x -= 1;
                }
            }
            None => x += 1,
        }
    }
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

/// Twice the area of `ring`, signed by the way round it runs about `n`.
fn area_about(m: &Mesh, ring: &[u32], n: V3) -> f64 {
    let mut s = [0.0f64; 3];
    for i in 0..ring.len() {
        let (p, q) = (m.positions[ring[i] as usize], m.positions[ring[(i + 1) % ring.len()] as usize]);
        s[0] += (p[1] - q[1]) * (p[2] + q[2]);
        s[1] += (p[2] - q[2]) * (p[0] + q[0]);
        s[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    s[0] * n[0] + s[1] * n[1] + s[2] * n[2]
}

/// Each loop's directed edges, outline and holes, of face `f`.
fn directed_edges(m: &Mesh, f: usize) -> Vec<(u32, u32)> {
    m.loops(f).flat_map(|r| (0..r.len()).map(move |i| (r[i], r[(i + 1) % r.len()]))).collect()
}

/// Puts each corner of `along` that lies on the edge `a`-`b` between its ends into the cuts for that edge (where along it).
fn corners_on(m: &Mesh, (a, b): (u32, u32), along: impl Iterator<Item = u32>, tol: f64, cuts: &mut HashMap<(u32, u32), Vec<(f64, u32)>>) {
    let (pa, pb) = (m.positions[a as usize], m.positions[b as usize]);
    let lo = [0, 1, 2].map(|i| pa[i].min(pb[i]) - tol);
    let hi = [0, 1, 2].map(|i| pa[i].max(pb[i]) + tol);
    for w in along {
        let p = m.positions[w as usize];
        if w == a || w == b || (0..3).any(|i| p[i] < lo[i] || p[i] > hi[i]) || dist(p, pa) <= tol || dist(p, pb) <= tol {
            continue;
        }
        if let Some(t) = crate::imprint::on_segment(p, pa, pb, tol) {
            cuts.entry((a, b)).or_default().push((t, w));
        }
    }
}

/// Puts the corners in `cuts` into their edges (in every ring that has the edge), in their order along it.
fn cut(m: &mut Mesh, cuts: HashMap<(u32, u32), Vec<(f64, u32)>>) {
    for ((a, b), mut on) in cuts {
        on.sort_by(|x, y| x.0.total_cmp(&y.0));
        on.dedup_by_key(|c| c.1);
        let mut from = a;
        for (_, w) in on {
            crate::imprint::insert_on_edge(m, from, b, w);
            from = w;
        }
    }
}

/// Puts each corner that lies along a face's edge, between its ends, into that edge where the corner or the edge moved
/// (`landed`: the moved corners): a block's wall pushed flush with the edge of the slab it stands on has its foot along the
/// slab's edge, which then runs through the wall's corners.
fn split_at_corners(m: &mut Mesh, landed: &HashSet<u32>, tol: f64) {
    let mut used = vec![false; m.positions.len()];
    for &v in m.faces.iter().chain(m.holes.iter().flatten()).flatten() {
        used[v as usize] = true;
    }
    let corners: Vec<u32> = (0..m.positions.len() as u32).filter(|&v| used[v as usize]).collect();
    let moved: Vec<u32> = corners.iter().copied().filter(|v| landed.contains(v)).collect();
    let mut cuts = HashMap::new();
    for (a, b) in m.edges() {
        // an edge that moved may have any corner on it, one that stayed only a corner that moved
        let along = if landed.contains(&a) || landed.contains(&b) { &corners } else { &moved };
        corners_on(m, (a, b), along.iter().copied(), tol, &mut cuts);
    }
    cut(m, cuts);
}

/// Splits the edges of faces `p` and `q` (lying in one plane) where a corner of the other lies along them or an edge of the
/// other crosses them: every edge of either then lies wholly inside the other, wholly outside it, or along an edge of it.
fn cut_each_other(m: &mut Mesh, p: usize, q: usize, tol: f64) {
    let undirected = |f: usize| crate::mesh::sorted_pairs(directed_edges(m, f).into_iter().map(|(a, b)| [a, b]));
    let (ep, eq) = (undirected(p), undirected(q));
    let corners = |f: usize| -> Vec<u32> { m.loops(f).flatten().copied().collect() };
    let (cp, cq) = (corners(p), corners(q));
    let mut cuts = HashMap::new();
    for &e in &ep {
        corners_on(m, e, cq.iter().copied(), tol, &mut cuts);
    }
    for &e in &eq {
        corners_on(m, e, cp.iter().copied(), tol, &mut cuts);
    }
    for &(a, b) in &ep {
        for &(c, d) in &eq {
            if a == c || a == d || b == c || b == d {
                continue;
            }
            let at = |v: u32| m.positions[v as usize];
            if let Some((t, x)) = crate::imprint::crossing(at(a), at(b), at(c), at(d), tol) {
                let along = sub(at(d), at(c));
                let s = dot(sub(x, at(c)), along) / dot(along, along);
                let w = m.add_vertex(x);
                cuts.entry((a, b)).or_default().push((t, w));
                cuts.entry((c, d)).or_default().push((s, w));
            }
        }
    }
    cut(m, cuts);
}

/// The faces the directed edges `border` bound, about the normal `n`: each outline (round counter-clockwise about `n`) with
/// the holes that lie in it, the largest first. None when the edges do not close into loops, a loop has no area, or a hole
/// lies in no outline.
fn regions(m: &Mesh, border: &[(u32, u32)], n: V3) -> Option<Vec<Piece>> {
    let loops = crate::mesh::border_loops(&m.positions, border, n)?;
    let tol = m.tolerance();
    let areas: Vec<f64> = loops.iter().map(|l| area_about(m, l, n)).collect();
    if areas.iter().any(|a| a.abs() <= tol * tol) {
        return None;
    }
    let mut outlines: Vec<(f64, Vec<u32>)> = Vec::new();
    let mut holes: Vec<Vec<u32>> = Vec::new();
    for (l, a) in loops.into_iter().zip(areas) {
        if a > 0.0 {
            outlines.push((a, l));
        } else {
            holes.push(l);
        }
    }
    outlines.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut out: Vec<Piece> = outlines.into_iter().map(|(_, l)| (l, Vec::new())).collect();
    for h in holes {
        // the smallest outline round it (they run largest first), tried at a corner of the hole that is not on that outline,
        // else at the hole's middle
        let inside = |o: &[u32]| {
            let ring: Vec<V3> = o.iter().map(|&v| m.positions[v as usize]).collect();
            let probe = h.iter().find(|v| !o.contains(v)).map(|&v| m.positions[v as usize]).unwrap_or_else(|| {
                let k = h.len() as f64;
                [0, 1, 2].map(|i| h.iter().map(|&v| m.positions[v as usize][i]).sum::<f64>() / k)
            });
            crate::halfedge::point_in_ring(&ring, probe, n)
        };
        let at = (0..out.len()).rev().find(|&i| inside(&out[i].0))?;
        out[at].1.push(h);
    }
    Some(out)
}

/// Gives face `f` the loops of `pieces`: the first in its place (it keeps its identity), the others as new faces painted, on
/// the layer and hidden as it is.
fn put_pieces(m: &mut Mesh, f: usize, pieces: &[Piece]) {
    let Some((outline, holes)) = pieces.first() else { return };
    m.faces[f] = outline.clone();
    m.set_holes(f, holes.clone());
    let (color, layer, hidden) = (m.color_of(f), m.layer_of(f), m.hide_flag(f));
    for (outline, holes) in &pieces[1..] {
        m.faces.push(outline.clone());
        let g = m.faces.len() - 1;
        m.set_holes(g, holes.clone());
        m.set_color(g, color);
        m.set_layer(g, layer);
        m.set_hidden(g, hidden);
    }
}

/// Pairs of faces (p, q) that may lie on each other back to back: p has a moved corner (of `landed`), q lies in p's plane
/// facing the other way, and their boxes meet.
fn back_to_back(m: &Mesh, landed: &HashSet<u32>, tol: f64) -> Vec<(usize, usize)> {
    let boxes: Vec<(V3, V3)> = m
        .faces
        .iter()
        .map(|r| {
            r.iter().fold(([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]), |(lo, hi), &v| {
                let p = m.positions[v as usize];
                ([0, 1, 2].map(|i| lo[i].min(p[i])), [0, 1, 2].map(|i| hi[i].max(p[i])))
            })
        })
        .collect();
    let meet = |a: usize, b: usize| (0..3).all(|i| boxes[a].0[i] <= boxes[b].1[i] + tol && boxes[b].0[i] <= boxes[a].1[i] + tol);
    let planes: Vec<Option<(V3, f64)>> = m.faces.iter().map(|r| plane(m, r)).collect();
    let mut pairs = Vec::new();
    for p in (0..m.faces.len()).filter(|&f| m.loops(f).flatten().any(|v| landed.contains(v))) {
        let Some((np, dp)) = planes[p] else { continue };
        for q in 0..m.faces.len() {
            let Some((nq, _)) = planes[q] else { continue };
            let in_plane = || m.faces[q].iter().all(|&v| (dot(np, m.positions[v as usize]) - dp).abs() <= tol * 10.0);
            if q != p && dot(np, nq) < -(1.0 - 1e-6) && meet(p, q) && in_plane() {
                pairs.push((p, q));
            }
        }
    }
    pairs
}

/// Faces `p` and `q`, lying on each other back to back, taken apart: the part they share goes from both and what is left of
/// each stays, in as many pieces and with as many holes as it comes out (none left: the face goes). Returns whether they
/// shared any part (else nothing changed but the cuts in their edges).
fn apart(m: &mut Mesh, p: usize, q: usize, track: &mut Option<usize>, tol: f64) -> Result<bool, TopologyError> {
    let Some((n, _)) = plane(m, &m.faces[p]) else { return Ok(false) };
    cut_each_other(m, p, q, tol);
    let (ep, eq) = (directed_edges(m, p), directed_edges(m, q));
    let sp: HashSet<(u32, u32)> = ep.iter().copied().collect();
    let sq: HashSet<(u32, u32)> = eq.iter().copied().collect();
    let mid = |(a, b): (u32, u32)| {
        let (pa, pb) = (m.positions[a as usize], m.positions[b as usize]);
        [0, 1, 2].map(|i| (pa[i] + pb[i]) / 2.0)
    };
    // what is left of p (facing as p does) is bounded by its edges outside q and q's edges inside p, and the other way round.
    // An edge both have, run opposite ways, has both faces on one side: they share the part beside it and it goes. Run the
    // same way, they only touch there, from either side, and each keeps its own
    // (whether any part is shared, the edges kept by their own face, the edges that bound what is left of the other)
    let sort = |own: &[(u32, u32)], theirs: &HashSet<(u32, u32)>, other: usize| {
        let (mut shared, mut kept, mut given) = (false, Vec::new(), Vec::new());
        for &(a, b) in own {
            if theirs.contains(&(b, a)) {
                shared = true;
            } else if !theirs.contains(&(a, b)) && crate::imprint::on_face(m, other, mid((a, b)), tol * 10.0) {
                shared = true;
                given.push((a, b));
            } else {
                kept.push((a, b));
            }
        }
        (shared, kept, given)
    };
    let (shared_p, mut left_p, mut left_q) = sort(&ep, &sq, q);
    let (shared_q, kept_q, given_p) = sort(&eq, &sp, p);
    if !shared_p && !shared_q {
        return Ok(false);
    }
    left_p.extend(given_p);
    left_q.extend(kept_q);
    let pieces_p = regions(m, &left_p, n).ok_or(TopologyError::NoValidSolid)?;
    let pieces_q = regions(m, &left_q, n.map(|c| -c)).ok_or(TopologyError::NoValidSolid)?;
    put_pieces(m, p, &pieces_p);
    put_pieces(m, q, &pieces_q);
    // a face with nothing left goes; the pushed face, gone into the other, is followed to what is left of that
    if pieces_p.is_empty() && *track == Some(p) {
        *track = Some(q);
    } else if pieces_q.is_empty() && *track == Some(q) {
        *track = Some(p);
    }
    let mut gone: Vec<usize> = [(p, pieces_p.is_empty()), (q, pieces_q.is_empty())].into_iter().filter(|g| g.1).map(|g| g.0).collect();
    gone.sort_unstable_by(|a, b| b.cmp(a));
    for f in gone {
        remove(m, f, track);
    }
    Ok(true)
}

/// Faces that came to lie on each other back to back where their outlines differ (a block's wall pushed onto part of another
/// block's wall), taken apart ([`apart`]) as SketchUp joins the solids there; a face wholly inside the one it landed on leaves
/// an opening in it (a pocket pushed through to the far face). `track` follows the pushed face to what is left of it, else
/// to what is left of the face it landed on.
fn take_apart(m: &mut Mesh, landed: &HashSet<u32>, track: &mut Option<usize>, tol: f64) -> Result<(), TopologyError> {
    // each round takes one pair apart for good, and the pieces never lie on each other again; the bound only keeps a case
    // that would go round for ever (never expected) from hanging the drag
    for _ in 0..=4 * m.faces.len() + 16 {
        let mut changed = false;
        for (p, q) in back_to_back(m, landed, tol) {
            if apart(m, p, q, track, tol)? {
                changed = true;
                break;
            }
        }
        if !changed {
            return Ok(());
        }
    }
    Err(TopologyError::NoValidSolid)
}

/// A face whose own loops came to share an edge, run both ways (the edge of a hole landed on the face's outline: a block's
/// wall pushed flush with the slab's edge opens the slab's top into a U), loses that edge and is traced again from the rest,
/// in as many pieces as that makes. Only faces with a moved corner (of `landed`) are looked at.
fn retrace(m: &mut Mesh, landed: &HashSet<u32>) {
    for f in 0..m.faces.len() {
        if !m.loops(f).flatten().any(|v| landed.contains(v)) {
            continue;
        }
        let edges = directed_edges(m, f);
        let set: HashSet<(u32, u32)> = edges.iter().copied().collect();
        if !edges.iter().any(|&(a, b)| set.contains(&(b, a))) {
            continue;
        }
        let Some((n, _)) = plane(m, &m.faces[f]) else { continue };
        let border: Vec<(u32, u32)> = edges.iter().copied().filter(|&(a, b)| !set.contains(&(b, a))).collect();
        if let Some(pieces) = regions(m, &border, n).filter(|p| !p.is_empty()) {
            put_pieces(m, f, &pieces);
        }
    }
}

/// Drops the vertices no face, hole or line uses, numbering the rest in their old order; an edge's colour goes with its ends.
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
    m.edge_colors.retain(|&([a, b], _)| used[a as usize] && used[b as usize]);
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
    for (l, _) in &mut m.edge_colors {
        *l = l.map(|v| renumber[v as usize]);
    }
}
