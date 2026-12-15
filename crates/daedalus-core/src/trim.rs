//! Trim and Extend for lines and edges, as CAD sketching has them: Trim takes the part of a line or edge between the
//! crossings on either side of where it is clicked away, as the Eraser takes it (an edge takes the faces it bounds with it,
//! or joins the two either side when they lie in one plane); Extend lengthens the end of a line or edge nearest the click to
//! the first line or edge it would meet, drawn as the Line tool draws it (across a face, it splits the face). Both work on
//! lines that lie in one plane with what they meet (a crossing is where two edges touch).
//!
//! A run of loose lines, or of face edges, that continue straight on through corners nothing else touches (a line drawn in
//! two goes) counts as one line. Where a line ends on a corner other edges meet, that end is a crossing too.

use crate::imprint::{crossing, insert_on_edge, on_segment};
use crate::{HalfEdgeMesh, Mesh};
use std::collections::{HashMap, HashSet};

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, s: f64) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V) -> f64 {
    dot(a, a).sqrt()
}
fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// The line or edge clicked, and the straight run of its kind (loose lines, or face edges) it is part of.
struct Run {
    /// Corners from one end to the other.
    chain: Vec<u32>,
    /// How far along the run (0 at its first corner, 1 at its last) the click was.
    at: f64,
}

impl Run {
    fn ends(&self, m: &Mesh) -> (V, V) {
        (m.positions[self.chain[0] as usize], m.positions[*self.chain.last().expect("two at least") as usize])
    }
    fn keys(&self) -> HashSet<(u32, u32)> {
        self.chain.windows(2).map(|w| key(w[0], w[1])).collect()
    }
}

/// The run through the line or edge `a`-`b`, with `t` (0 at `a`, 1 at `b`) the click along it.
fn run_of(m: &Mesh, a: u32, b: u32, t: f64) -> Result<Run, String> {
    let loose: HashSet<(u32, u32)> = m.lines.iter().map(|&[x, y]| key(x, y)).collect();
    let mut at: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for (x, y) in m.all_edges() {
        at.entry(x).or_default().push((x, y));
        at.entry(y).or_default().push((x, y));
    }
    if !at.get(&a).is_some_and(|es| es.contains(&key(a, b))) {
        return Err("Trim and Extend work on lines and edges: there is none between those two points.".into());
    }
    let line = loose.contains(&key(a, b));
    let p = |v: u32| m.positions[v as usize];
    let straight_on = |from: u32, via: u32| -> Option<u32> {
        let es = at.get(&via)?;
        if es.len() != 2 {
            return None;
        }
        let &(x, y) = es.iter().find(|&&e| e != key(from, via))?;
        let next = if x == via { y } else { x };
        let (d1, d2) = (sub(p(via), p(from)), sub(p(next), p(via)));
        (loose.contains(&key(via, next)) == line && dot(d1, d2) > 0.0 && len(cross(d1, d2)) <= 1e-6 * len(d1) * len(d2)).then_some(next)
    };
    let mut chain = vec![a, b];
    while let Some(next) = straight_on(chain[chain.len() - 2], chain[chain.len() - 1]) {
        if chain.contains(&next) {
            break;
        }
        chain.push(next);
    }
    while let Some(next) = straight_on(chain[1], chain[0]) {
        if chain.contains(&next) {
            break;
        }
        chain.insert(0, next);
    }
    let run = Run { chain, at: 0.0 };
    let (p0, p1) = run.ends(m);
    let click = add(p(a), scale(sub(p(b), p(a)), t.clamp(0.0, 1.0)));
    let d = sub(p1, p0);
    Ok(Run { at: dot(sub(click, p0), d) / dot(d, d), ..run })
}

/// Where a cut along the run is: at a corner that is there, or where another edge crosses it.
enum Cut {
    Corner(u32),
    Cross(u32, u32, V),
}

/// Trim: of the line or edge `a`-`b` (the click `t` along it, 0 at `a`), takes the stretch between the nearest crossings
/// either side of the click away (to the line's end where there is no crossing that side) as the Eraser takes it: a line
/// goes; an edge takes the faces it bounds with it, or joins the two either side into one when they lie in one plane. The
/// edges crossed stay, joined to what is left of the line, which keeps its colour, layer and Hide flag. Fails when nothing
/// crosses the line, or when the faces either side of an edge lie in one plane but cannot become one face (the rest of a
/// line that splits a face would be left inside it).
pub fn trim_line(m: &mut Mesh, a: u32, b: u32, t: f64) -> Result<(), String> {
    let run = run_of(m, a, b, t)?;
    let tol = m.tolerance() * 10.0;
    let (p0, p1) = run.ends(m);
    let (first, last) = (run.chain[0], *run.chain.last().expect("two at least"));
    let own = run.keys();
    let others: Vec<(u32, u32)> = m.all_edges().into_iter().filter(|&(x, y)| !own.contains(&(x, y))).collect();
    let span = len(sub(p1, p0));
    let eps = tol / span;
    let mut cuts: Vec<(f64, Cut)> = Vec::new();
    // an end other edges meet is itself a crossing
    for (u, v) in [(0.0, first), (1.0, last)] {
        if others.iter().any(|&(x, y)| x == v || y == v) {
            cuts.push((u, Cut::Corner(v)));
        }
    }
    for &(c, d) in &others {
        let (pc, pd) = (m.positions[c as usize], m.positions[d as usize]);
        // an edge that ends on the run
        for x in [c, d] {
            if run.chain.contains(&x) {
                continue;
            }
            if let Some(s) = on_segment(m.positions[x as usize], p0, p1, tol).filter(|s| *s > eps && *s < 1.0 - eps) {
                if !cuts.iter().any(|(_, k)| matches!(k, Cut::Corner(v) if *v == x)) {
                    cuts.push((s, Cut::Corner(x)));
                }
            }
        }
        // or crosses it between its corners
        if let Some((s, p)) = crossing(p0, p1, pc, pd, tol) {
            cuts.push((s, Cut::Cross(c, d, p)));
        }
    }
    if cuts.is_empty() {
        return Err("Trim: no line or edge crosses this line, so there is nothing to trim back to.".into());
    }
    let at = run.at;
    let lo = cuts.iter().filter(|(s, _)| *s <= at).max_by(|x, y| x.0.total_cmp(&y.0));
    let hi = cuts.iter().filter(|(s, _)| *s > at).min_by(|x, y| x.0.total_cmp(&y.0));
    // the stretch runs from the cut before the click (or the run's first corner) to the cut after it (or its last); a cut
    // inside the run becomes a corner of it, and of the edge that crosses it there
    let mut chain = run.chain.clone();
    let mut ends = [first, last];
    let along = |m: &Mesh, v: u32| dot(sub(m.positions[v as usize], p0), sub(p1, p0)) / (span * span);
    for (end, cut) in ends.iter_mut().zip([lo.filter(|(s, _)| *s > eps), hi.filter(|(s, _)| *s < 1.0 - eps)]) {
        let Some((s, cut)) = cut else { continue };
        // a cut where the run has a corner of its own (a line not joined to it there, as an imported drawing can have) is
        // that corner, so no line of no length is left between the two
        let corner_at = |m: &Mesh, p: V| chain.iter().copied().find(|&v| len(sub(m.positions[v as usize], p)) <= tol);
        let w = match *cut {
            Cut::Corner(v) => corner_at(m, m.positions[v as usize]).unwrap_or(v),
            Cut::Cross(c, d, p) => {
                let w = corner_at(m, p).unwrap_or_else(|| m.add_vertex(p));
                insert_on_edge(m, c, d, w);
                w
            }
        };
        if !chain.contains(&w) {
            let i = chain.windows(2).position(|pair| along(m, pair[1]) > *s).expect("a cut inside the run");
            insert_on_edge(m, chain[i], chain[i + 1], w);
            chain.insert(i + 1, w);
        }
        *end = w;
    }
    let (i, j) = (position(&chain, ends[0]), position(&chain, ends[1]));
    let stretch: Vec<[u32; 2]> = chain[i..=j].windows(2).map(|w| [w[0], w[1]]).collect();
    // the pieces left keep what the line had (see `insert_on_edge`); the stretch goes as the Eraser takes it
    let mut h = HalfEdgeMesh::from_mesh(m).map_err(|e| e.to_string())?;
    if h.erase_edges(&stretch).map_err(|e| e.to_string())? > 0 {
        return Err("Trim: the faces either side of that stretch lie in one plane but cannot become one face, so it stays.".into());
    }
    let mut out = h.to_mesh();
    // two faces joined across the stretch lose the rest of the border they shared (the rest of a line that split a face):
    // it stays, as a line on the joined face, as in SketchUp; soft edges go as the Eraser takes them
    let gone: HashSet<(u32, u32)> = stretch.iter().map(|&[x, y]| key(x, y)).collect();
    let soft: HashSet<(u32, u32)> = m.seams.iter().map(|&[x, y]| key(x, y)).collect();
    let now: HashSet<(u32, u32)> = out.all_edges().into_iter().collect();
    for (x, y) in m.all_edges() {
        if !gone.contains(&(x, y)) && !soft.contains(&(x, y)) && !now.contains(&(x, y)) {
            out.lines.push([x, y]);
            out.set_edge_color(x, y, m.edge_color(x, y));
            out.set_edge_layer(x, y, m.edge_layer(x, y));
            out.set_edge_hidden(x, y, m.edge_hide_flag(x, y));
        }
    }
    *m = out;
    Ok(())
}

fn position(chain: &[u32], v: u32) -> usize {
    chain.iter().position(|&x| x == v).expect("a corner of the run")
}

/// Extend: where the line or edge `a`-`b`, lengthened at its end nearest the click (`t` along it, 0 at `a`), first meets
/// another line or edge: the segment to add, from that end to the meeting point. Fails when nothing is in the way.
pub fn extend_target(m: &Mesh, a: u32, b: u32, t: f64) -> Result<(V, V), String> {
    let run = run_of(m, a, b, t)?;
    let tol = m.tolerance() * 10.0;
    let (p0, p1) = run.ends(m);
    let (first, last) = (run.chain[0], *run.chain.last().expect("two at least"));
    let (end, origin, dir) = if run.at < 0.5 { (first, p0, sub(p0, p1)) } else { (last, p1, sub(p1, p0)) };
    let dir = scale(dir, 1.0 / len(dir));
    let own = run.keys();
    let mut best: Option<(f64, V)> = None;
    for (c, d) in m.all_edges() {
        if own.contains(&(c, d)) || c == end || d == end {
            continue;
        }
        let (pc, pd) = (m.positions[c as usize], m.positions[d as usize]);
        // the ray origin + s dir against the segment pc + r (pd - pc): closest approach of the two lines
        let (e, w) = (sub(pd, pc), sub(origin, pc));
        let (aa, bb, cc, dd, ee) = (dot(dir, dir), dot(dir, e), dot(e, e), dot(dir, w), dot(e, w));
        let denom = aa * cc - bb * bb;
        if denom.abs() <= 1e-12 * aa * cc {
            continue; // parallel
        }
        let s = (bb * ee - cc * dd) / denom;
        let r = (aa * ee - bb * dd) / denom;
        let eps_r = tol / cc.sqrt();
        if s <= tol || r < -eps_r || r > 1.0 + eps_r {
            continue;
        }
        let (on_ray, on_edge) = (add(origin, scale(dir, s)), add(pc, scale(e, r.clamp(0.0, 1.0))));
        if len(sub(on_ray, on_edge)) <= tol && best.is_none_or(|(bs, _)| s < bs) {
            best = Some((s, on_edge));
        }
    }
    let (_, to) = best.ok_or("Extend: there is no line or edge ahead of this end for the line to meet.")?;
    Ok((origin, to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HalfEdgeMesh, Model};

    fn mesh_of(lines: &[(V, V)]) -> Mesh {
        let mut m = Mesh::new();
        for &(a, b) in lines {
            let (i, j) = (m.add_vertex(a), m.add_vertex(b));
            m.lines.push([i, j]);
        }
        m
    }

    /// The loose lines as sorted point pairs (each pair low to high), to compare what is left.
    fn segments(m: &Mesh) -> Vec<(V, V)> {
        let mut v: Vec<(V, V)> = m
            .lines
            .iter()
            .map(|&[a, b]| {
                let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
                if p.partial_cmp(&q).unwrap().is_le() {
                    (p, q)
                } else {
                    (q, p)
                }
            })
            .collect();
        v.sort_by(|x, y| x.partial_cmp(y).unwrap());
        v
    }

    fn near(a: &[(V, V)], b: &[(V, V)]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| len(sub(x.0, y.0)) < 1e-9 && len(sub(x.1, y.1)) < 1e-9)
    }

    #[test]
    fn trim_takes_the_stretch_between_two_crossings() {
        // a line crossed by two others (not split where they cross)
        let mut m =
            mesh_of(&[([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([1.0, -1.0, 0.0], [1.0, 1.0, 0.0]), ([3.0, -1.0, 0.0], [3.0, 1.0, 0.0])]);
        trim_line(&mut m, 0, 1, 0.5).unwrap();
        let want = [
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([1.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
            ([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            ([3.0, -1.0, 0.0], [3.0, 0.0, 0.0]),
            ([3.0, 0.0, 0.0], [3.0, 1.0, 0.0]),
            ([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
        ];
        let mut want = want.to_vec();
        want.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
    }

    #[test]
    fn trim_back_from_a_free_end_to_the_nearest_crossing() {
        let mut m =
            mesh_of(&[([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([1.0, -1.0, 0.0], [1.0, 1.0, 0.0]), ([3.0, -1.0, 0.0], [3.0, 1.0, 0.0])]);
        // the click near the right end: the tail past the crossing at 3 goes
        trim_line(&mut m, 0, 1, 0.9).unwrap();
        let s = segments(&m);
        assert!(s.iter().all(|(p, q)| !(p[1] == 0.0 && q[1] == 0.0 && q[0] > 3.0 + 1e-9)), "{s:?}");
        assert!(
            s.iter().any(|&(p, q)| p == [1.0, 0.0, 0.0] && q == [3.0, 0.0, 0.0])
                || s.iter().any(|&(p, q)| p == [0.0, 0.0, 0.0] && q == [3.0, 0.0, 0.0]),
            "{s:?}"
        );
    }

    #[test]
    fn a_line_drawn_in_two_goes_is_one_line_and_pieces_split_at_crossings_are_trimmed_whole() {
        let mut h = HalfEdgeMesh::default();
        h.add_line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        h.add_line([1.0, 0.0, 0.0], [3.0, 0.0, 0.0]).unwrap();
        // the crossing line breaks the second piece in two as it is drawn
        h.add_line([2.0, -1.0, 0.0], [2.0, 1.0, 0.0]).unwrap();
        let mut m = h.to_mesh();
        let first =
            m.lines.iter().position(|&[a, b]| m.positions[a as usize] == [0.0; 3] && m.positions[b as usize] == [1.0, 0.0, 0.0]).unwrap();
        let [a, b] = m.lines[first];
        trim_line(&mut m, a, b, 0.5).unwrap();
        // everything from the left end to the crossing at x = 2 is gone, the right piece and the crossing line stay
        let s = segments(&m);
        assert!(s.iter().all(|&(p, q)| p[1] != 0.0 || q[1] != 0.0 || p[0] >= 2.0 - 1e-9), "{s:?}");
        assert_eq!(s.len(), 3, "{s:?}");
    }

    #[test]
    fn trim_meets_an_edge_that_ends_on_the_line_and_a_face_edge() {
        // a T: the stem ends on the bar; and a square's edge across a line
        let mut m = mesh_of(&[([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([2.0, 0.0, 0.0], [2.0, 2.0, 0.0])]);
        trim_line(&mut m, 0, 1, 0.9).unwrap();
        assert!(segments(&m).iter().any(|&(p, q)| p == [0.0; 3] && q == [2.0, 0.0, 0.0]));
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        let mut m = h.to_mesh();
        let (i, j) = (m.add_vertex([0.5, 0.5, 0.0]), m.add_vertex([3.0, 0.5, 0.0]));
        m.lines.push([i, j]);
        // the part inside the square, from the free end to the face edge it crosses, is trimmed away
        trim_line(&mut m, i, j, 0.01).unwrap();
        let s = segments(&m);
        assert!(near(&s, &[([1.0, 0.5, 0.0], [3.0, 0.5, 0.0])]), "{s:?}");
    }

    #[test]
    fn trim_is_refused_with_a_reason() {
        let mut m = mesh_of(&[([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([0.0, 1.0, 0.0], [4.0, 1.0, 0.0])]);
        assert!(trim_line(&mut m, 0, 1, 0.5).unwrap_err().contains("nothing to trim back to"));
        // lines that do not meet in space (one above the other) are not crossings
        let mut m = mesh_of(&[([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([2.0, -1.0, 1.0], [2.0, 1.0, 1.0])]);
        assert!(trim_line(&mut m, 0, 1, 0.5).is_err());
    }

    /// The edge (or line) of `m` from `p` to `q`, as its two ends.
    fn edge_at(m: &Mesh, p: V, q: V) -> (u32, u32) {
        let at = |v: u32, x: V| len(sub(m.positions[v as usize], x)) < 1e-9;
        let (a, b) = m.all_edges().into_iter().find(|&(a, b)| (at(a, p) && at(b, q)) || (at(a, q) && at(b, p))).expect("that edge");
        if at(a, p) {
            (a, b)
        } else {
            (b, a)
        }
    }

    /// The area of each face of `m` (all in the ground plane), smallest first.
    fn areas(m: &Mesh) -> Vec<f64> {
        let mut v: Vec<f64> = m
            .faces
            .iter()
            .map(|r| {
                let p = |i: usize| m.positions[r[i % r.len()] as usize];
                0.5 * (0..r.len()).map(|i| p(i)[0] * p(i + 1)[1] - p(i + 1)[0] * p(i)[1]).sum::<f64>().abs()
            })
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }

    #[test]
    fn trim_on_a_face_edge_takes_the_faces_it_bounded_as_the_eraser_does() {
        // a rectangle, and a line that ends on its bottom edge (which it splits there)
        let mut model = Model::new();
        model.add_rectangle([0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        model.add_line([1.0, -1.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        // the bottom edge has a colour, a layer and the Hide flag of its own
        let mut before = model.mesh().to_mesh();
        let red = Some([200, 30, 30]);
        let (c, d) = edge_at(&before, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let (a, b) = edge_at(&before, [1.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        for (x, y) in [(c, d), (a, b)] {
            before.set_edge_color(x, y, red);
            before.set_edge_layer(x, y, 1);
            before.set_edge_hidden(x, y, true);
        }
        let mut model = Model::from_mesh(HalfEdgeMesh::from_mesh(&before).unwrap());
        model.trim_line(a, b, 0.5).unwrap();
        // the stretch of the bottom edge past the line goes, and the face with it; its other edges stay as lines, the rest
        // of the bottom edge with what it had
        let m = model.mesh().to_mesh();
        assert_eq!(m.faces.len(), 0);
        assert_eq!((m.edge_color(c, d), m.edge_layer(c, d), m.edge_hide_flag(c, d)), (red, 1, true));
        let mut want = vec![
            ([0.0, 0.0, 0.0], [0.0, 2.0, 0.0]),
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0]),
            ([1.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
            ([4.0, 0.0, 0.0], [4.0, 2.0, 0.0]),
        ];
        want.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
        assert!(model.undo());
        assert_eq!(model.mesh().to_mesh(), before);
        // an edge of a block takes both faces on it, and nothing else: their other edges still bound faces
        let mut h = HalfEdgeMesh::default();
        let f = h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        h.push_pull(f, 1.0).unwrap();
        let mut model = Model::from_mesh(h);
        let (a, b) = edge_at(&model.mesh().to_mesh(), [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]);
        model.trim_line(a, b, 0.5).unwrap();
        let m = model.mesh().to_mesh();
        assert_eq!((m.faces.len(), m.lines.len(), m.all_edges().len()), (4, 0, 11));
        assert!(model.undo());
        assert_eq!(model.mesh().face_count(), 6);
    }

    #[test]
    fn the_piece_of_a_face_edge_left_past_a_cut_keeps_its_colour_layer_and_hide_flag() {
        // a face on the ground whose bottom edge has a colour, a layer and the Hide flag of its own, crossed at (2, 0, 0) by
        // an upright line that is not joined to it
        let mut m = Mesh::new();
        let ring = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]].map(|p| m.add_vertex(p));
        m.add_face(ring.to_vec());
        let (i, j) = (m.add_vertex([2.0, 0.0, -1.0]), m.add_vertex([2.0, 0.0, 1.0]));
        m.lines.push([i, j]);
        let red = Some([200, 30, 30]);
        m.set_edge_color(ring[0], ring[1], red);
        m.set_edge_layer(ring[0], ring[1], 1);
        m.set_edge_hidden(ring[0], ring[1], true);
        // the click is left of the crossing: the stretch back to the corner goes, and the face with it
        trim_line(&mut m, ring[0], ring[1], 0.25).unwrap();
        assert!(m.faces.is_empty());
        let (a, b) = edge_at(&m, [2.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        assert_eq!((m.edge_color(a, b), m.edge_layer(a, b), m.edge_hide_flag(a, b)), (red, 1, true));
        // the upright line is split where it crossed, and the rest of the face's outline is lines
        let mut want = vec![
            ([0.0, 0.0, 0.0], [0.0, 2.0, 0.0]),
            ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0]),
            ([2.0, 0.0, -1.0], [2.0, 0.0, 0.0]),
            ([2.0, 0.0, 0.0], [2.0, 0.0, 1.0]),
            ([2.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
            ([4.0, 0.0, 0.0], [4.0, 2.0, 0.0]),
        ];
        want.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
    }

    #[test]
    fn a_crossing_at_a_corner_of_the_run_cuts_there_and_leaves_no_line_of_no_length() {
        // a line drawn in two goes, its pieces joined at (2, 0, 0), crossed there and at (3, 0, 0) by lines not joined to it
        // (as an imported drawing can have them)
        let mut m = Mesh::new();
        let [p, q, r] = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [4.0, 0.0, 0.0]].map(|x| m.add_vertex(x));
        m.lines.extend([[p, q], [q, r]]);
        for x in [2.0, 3.0] {
            let (i, j) = (m.add_vertex([x, -1.0, 0.0]), m.add_vertex([x, 1.0, 0.0]));
            m.lines.push([i, j]);
        }
        // the click between the crossings: the stretch from 2 to 3 goes, and the crossing at 2 is joined to the corner there
        trim_line(&mut m, q, r, 0.2).unwrap();
        let mut want = vec![
            ([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            ([2.0, -1.0, 0.0], [2.0, 0.0, 0.0]),
            ([2.0, 0.0, 0.0], [2.0, 1.0, 0.0]),
            ([3.0, -1.0, 0.0], [3.0, 0.0, 0.0]),
            ([3.0, 0.0, 0.0], [3.0, 1.0, 0.0]),
            ([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
        ];
        want.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
        assert!(m.lines.iter().all(|&[a, b]| len(sub(m.positions[a as usize], m.positions[b as usize])) > 1e-9));
        assert!(m.lines.iter().filter(|l| l.contains(&q)).count() == 3, "the crossing joined at the corner");
        // a line not joined to the run that ends at that corner: the stretch from it to the click's far end goes, and the
        // two stay as they were, not joined
        let mut m = Mesh::new();
        let [p, q, r] = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [4.0, 0.0, 0.0]].map(|x| m.add_vertex(x));
        m.lines.extend([[p, q], [q, r]]);
        let (i, j) = (m.add_vertex([2.0, 0.0, 0.0]), m.add_vertex([2.0, 1.0, 0.0]));
        m.lines.push([i, j]);
        trim_line(&mut m, q, r, 0.5).unwrap();
        let want = [([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]), ([2.0, 0.0, 0.0], [2.0, 1.0, 0.0])];
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
        assert!(m.lines.iter().all(|&[a, b]| len(sub(m.positions[a as usize], m.positions[b as usize])) > 1e-9));
    }

    #[test]
    fn trim_on_the_line_that_splits_a_face_joins_the_halves_as_the_eraser_does() {
        let mut model = Model::new();
        model.add_rectangle([0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        model.add_line([2.0, 0.0, 0.0], [2.0, 2.0, 0.0]).unwrap();
        assert_eq!(areas(&model.mesh().to_mesh()), [4.0, 4.0]);
        let (a, b) = edge_at(&model.mesh().to_mesh(), [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]);
        // the line between the halves goes whole (other edges meet both its ends), and they are one face again
        model.trim_line(a, b, 0.3).unwrap();
        assert_eq!(areas(&model.mesh().to_mesh()), [8.0]);
        assert!(model.mesh().lines.is_empty());
        assert!(model.undo());
        // with a line across its middle, only the stretch from the bottom edge to that line goes: the halves join, and the
        // rest of the line stays on the joined face as a line
        model.add_line([1.0, 1.0, 0.0], [3.0, 1.0, 0.0]).unwrap();
        let (a, b) = edge_at(&model.mesh().to_mesh(), [2.0, 0.0, 0.0], [2.0, 1.0, 0.0]);
        model.trim_line(a, b, 0.5).unwrap();
        let m = model.mesh().to_mesh();
        assert_eq!(areas(&m), [8.0]);
        let want = [([1.0, 1.0, 0.0], [2.0, 1.0, 0.0]), ([2.0, 1.0, 0.0], [2.0, 2.0, 0.0]), ([2.0, 1.0, 0.0], [3.0, 1.0, 0.0])];
        assert!(near(&segments(&m), &want), "{:?}", segments(&m));
        assert!(model.undo());
        assert_eq!(areas(&model.mesh().to_mesh()), [4.0, 4.0]);
    }

    #[test]
    fn a_trim_the_eraser_cannot_make_is_refused_and_changes_nothing() {
        // two faces in one plane that share an edge and touch at a corner as well: without that edge their border would
        // pass the corner twice, which no face has, so the Eraser keeps the edge and Trim is refused
        let mut m = Mesh::new();
        let at = |m: &mut Mesh, p: V| m.positions.iter().position(|&q| q == p).map_or_else(|| m.add_vertex(p), |i| i as u32);
        for ring in [
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]],
            vec![
                [2.0, 0.0, 0.0],
                [3.0, 0.0, 0.0],
                [3.0, 3.0, 0.0],
                [-1.0, 3.0, 0.0],
                [-1.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
                [1.0, 2.5, 0.0],
                [2.0, 2.0, 0.0],
            ],
        ] {
            let ids = ring.into_iter().map(|p| at(&mut m, p)).collect();
            m.add_face(ids);
        }
        let mut model = Model::from_mesh(HalfEdgeMesh::from_mesh(&m).unwrap());
        let before = model.mesh().to_mesh();
        let (a, b) = edge_at(&before, [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]);
        let err = model.trim_line(a, b, 0.5).unwrap_err();
        assert!(err.contains("cannot become one face"), "{err}");
        assert_eq!(model.mesh().to_mesh(), before);
        assert!(!model.can_undo());
        // and a line with nothing across it, as before
        let mut model = Model::new();
        model.add_line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        let before = model.mesh().to_mesh();
        assert!(model.trim_line(0, 1, 0.5).is_err());
        assert_eq!(model.mesh().to_mesh(), before);
        assert!(model.undo() && !model.can_undo(), "the line is the one step");
    }

    #[test]
    fn extend_on_a_face_edge_splits_the_face_it_runs_across_in_one_undo_step() {
        // an L: its inside edges, lengthened, run across the face to its far side
        let l = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let mut model = Model::new();
        model.add_polygon(&l).unwrap();
        let before = model.mesh().to_mesh();
        let (a, b) = edge_at(&before, [2.0, 1.0, 0.0], [1.0, 1.0, 0.0]);
        model.extend_line(a, b, 0.9).unwrap();
        // split as a line drawn from (1, 1) to (0, 1) splits it: a 2 x 1 and a 1 x 1
        let m = model.mesh().to_mesh();
        assert_eq!(areas(&m), [1.0, 2.0]);
        edge_at(&m, [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(model.undo());
        assert_eq!(model.mesh().to_mesh(), before);
        // the other inside edge runs down to the bottom edge
        let (a, b) = edge_at(&before, [1.0, 2.0, 0.0], [1.0, 1.0, 0.0]);
        model.extend_line(a, b, 0.9).unwrap();
        assert_eq!(areas(&model.mesh().to_mesh()), [1.0, 2.0]);
        assert!(model.undo());
        // an outside edge has nothing ahead: refused, and nothing changes
        let (a, b) = edge_at(&before, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        let err = model.extend_line(a, b, 0.9).unwrap_err();
        assert!(err.contains("no line or edge ahead"), "{err}");
        assert_eq!(model.mesh().to_mesh(), before);
        // with a line ahead of it, it runs out across the empty ground as a line
        model.add_line([4.0, -1.0, 0.0], [4.0, 1.0, 0.0]).unwrap();
        let (a, b) = edge_at(&model.mesh().to_mesh(), [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        model.extend_line(a, b, 0.9).unwrap();
        let m = model.mesh().to_mesh();
        assert_eq!(m.faces.len(), 1);
        edge_at(&m, [2.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    }

    #[test]
    fn extend_runs_to_the_next_line_either_end() {
        let m = mesh_of(&[
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([3.0, -1.0, 0.0], [3.0, 1.0, 0.0]),
            ([-2.0, -1.0, 0.0], [-2.0, 2.0, 0.0]),
            ([6.0, -1.0, 0.0], [6.0, 1.0, 0.0]),
        ]);
        let (from, to) = extend_target(&m, 0, 1, 0.9).unwrap();
        assert!(len(sub(from, [1.0, 0.0, 0.0])) < 1e-9 && len(sub(to, [3.0, 0.0, 0.0])) < 1e-9, "{from:?} {to:?}");
        let (from, to) = extend_target(&m, 0, 1, 0.1).unwrap();
        assert!(len(sub(from, [0.0; 3])) < 1e-9 && len(sub(to, [-2.0, 0.0, 0.0])) < 1e-9, "{from:?} {to:?}");
        // a line that would pass a segment's end without touching it, or meet nothing
        let m = mesh_of(&[([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), ([3.0, 0.5, 0.0], [3.0, 1.0, 0.0]), ([3.0, -1.0, 1.0], [3.0, 1.0, 1.0])]);
        assert!(extend_target(&m, 0, 1, 0.9).unwrap_err().contains("no line or edge ahead"));
    }

    #[test]
    fn extend_to_a_face_edge_and_to_close_a_shape() {
        let mut model = Model::new();
        model.add_rectangle([2.0, -1.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        model.add_line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        let mesh = model.mesh().to_mesh();
        let (a, b) = {
            let [a, b] = mesh.lines[0];
            (a, b)
        };
        model.extend_line(a, b, 0.9).unwrap();
        // it ends on the rectangle's near edge (x = 2), which is now split there
        let mesh = model.mesh().to_mesh();
        let tip = mesh.positions.iter().position(|&p| len(sub(p, [2.0, 0.0, 0.0])) < 1e-9).expect("a corner at the meeting point") as u32;
        assert!(mesh.faces[0].contains(&tip));
        assert!(model.undo());
        assert_eq!(model.mesh().to_mesh().positions.iter().filter(|&&p| len(sub(p, [2.0, 0.0, 0.0])) < 1e-9).count(), 0);
        // three sides of a box and a fourth that stops short: extended, it closes the face
        let mut model = Model::new();
        for (p, q) in [
            ([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            ([2.0, 0.0, 0.0], [2.0, 2.0, 0.0]),
            ([2.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
            ([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ] {
            model.add_line(p, q).unwrap();
        }
        assert_eq!(model.mesh().face_count(), 0);
        let mesh = model.mesh().to_mesh();
        let [a, b] = *mesh
            .lines
            .iter()
            .find(|&&[a, b]| mesh.positions[a as usize] == [0.0; 3] && mesh.positions[b as usize] == [0.0, 1.0, 0.0])
            .unwrap();
        model.extend_line(a, b, 0.9).unwrap();
        assert_eq!(model.mesh().face_count(), 1);
    }

    #[test]
    fn trim_through_the_model_is_one_undo_step() {
        let mut model = Model::new();
        model.add_line([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]).unwrap();
        model.add_line([2.0, -1.0, 0.0], [2.0, 1.0, 0.0]).unwrap();
        let before = model.mesh().to_mesh().lines.len();
        let mesh = model.mesh().to_mesh();
        let [a, b] = *mesh
            .lines
            .iter()
            .find(|&&[a, b]| mesh.positions[a as usize] == [2.0, 0.0, 0.0] && mesh.positions[b as usize] == [4.0, 0.0, 0.0])
            .unwrap();
        model.trim_line(a, b, 0.5).unwrap();
        assert_eq!(model.mesh().to_mesh().lines.len(), before - 1);
        assert!(model.trim_line(a, b, 0.5).is_err(), "that piece is gone");
        assert!(model.undo());
        assert_eq!(model.mesh().to_mesh().lines.len(), before);
    }

    /// DAE-90 with DAE-50: what Trim leaves of a line is that line, cut back: both pieces keep its colour, layer and Hide
    /// flag, and stay on its layer (Layer0 too) with another layer current. The lines crossing it are not split where they
    /// cross, as in a drawing read from a file.
    #[test]
    fn trim_leaves_both_pieces_of_a_line_its_colour_layer_and_hide_flag() {
        use crate::scene::{Layer, Scene};
        let red = [200, 30, 30];
        for layer in [0, 1] {
            let mut scene = Scene::default();
            scene.layers.extend([Layer::new("A", true, 1), Layer::new("C", true, 2)]);
            let lines = [([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]), ([1.0, -1.0, 0.0], [1.0, 1.0, 0.0]), ([3.0, -1.0, 0.0], [3.0, 1.0, 0.0])];
            scene.root.mesh = mesh_of(&lines);
            scene.root.mesh.set_edge_color(0, 1, Some(red));
            scene.root.mesh.set_edge_layer(0, 1, layer);
            scene.root.mesh.set_edge_hidden(0, 1, true);
            let mut model = Model::from_scene(scene).unwrap();
            model.set_current_layer(2);
            model.trim_line(0, 1, 0.5).unwrap();
            let m = model.mesh().to_mesh();
            let left: Vec<[u32; 2]> =
                m.lines.iter().copied().filter(|&[a, b]| m.positions[a as usize][1] == 0.0 && m.positions[b as usize][1] == 0.0).collect();
            assert_eq!(left.len(), 2, "what is left of the line: {:?}", segments(&m));
            for [a, b] in left {
                let ends = [m.positions[a as usize], m.positions[b as usize]];
                let what = (m.edge_color(a, b), m.edge_layer(a, b), m.edge_hide_flag(a, b));
                assert_eq!(what, (Some(red), layer, true), "{ends:?} (the line on layer {layer})");
            }
        }
    }
}
