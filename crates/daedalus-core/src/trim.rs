//! Trim and Extend for lines, as CAD sketching has them: Trim takes the part of a loose line between the crossings on
//! either side of where it is clicked; Extend lengthens the end of a loose line nearest the click to the first line or edge
//! it would meet. Both work on lines that lie in one plane with what they meet (a crossing is where two edges touch).
//!
//! A run of loose lines that continue straight on through corners nothing else touches (a line drawn in two goes) counts as
//! one line. Where a line ends on a corner other edges meet, that end is a crossing too.

use crate::imprint::{crossing, insert_on_edge, on_segment};
use crate::Mesh;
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

/// The loose line clicked, and the straight run of loose lines it is part of.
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

/// The run of loose lines through the loose line `a`-`b`, with `t` (0 at `a`, 1 at `b`) the click along it.
fn run_of(m: &Mesh, a: u32, b: u32, t: f64) -> Result<Run, String> {
    let loose: HashSet<(u32, u32)> = m.lines.iter().map(|&[x, y]| key(x, y)).collect();
    if !loose.contains(&key(a, b)) {
        return Err("Trim and Extend work on lines: that edge is part of a face.".into());
    }
    let mut at: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for (x, y) in m.all_edges() {
        at.entry(x).or_default().push((x, y));
        at.entry(y).or_default().push((x, y));
    }
    let p = |v: u32| m.positions[v as usize];
    let straight_on = |from: u32, via: u32| -> Option<u32> {
        let es = at.get(&via)?;
        if es.len() != 2 {
            return None;
        }
        let &(x, y) = es.iter().find(|&&e| e != key(from, via))?;
        let next = if x == via { y } else { x };
        let (d1, d2) = (sub(p(via), p(from)), sub(p(next), p(via)));
        (loose.contains(&key(via, next)) && dot(d1, d2) > 0.0 && len(cross(d1, d2)) <= 1e-6 * len(d1) * len(d2)).then_some(next)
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

/// Trim: of the loose line `a`-`b` (the click `t` along it, 0 at `a`), takes the stretch between the nearest crossings
/// either side of the click away (to the line's end where there is no crossing that side). The edges crossed stay, joined
/// to what is left of the line, which keeps the colour, layer and Hide flag of the line at its end. Fails when nothing
/// crosses the line.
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
    let (lo, hi) = (lo.map(|(s, c)| (*s, c)), hi.map(|(s, c)| (*s, c)));
    // what is left, each piece from its end of the run to the cut
    let keep: Vec<(u32, &Cut)> =
        [lo.filter(|(s, _)| *s > eps).map(|(_, c)| (first, c)), hi.filter(|(s, _)| *s < 1.0 - eps).map(|(_, c)| (last, c))]
            .into_iter()
            .flatten()
            .collect();
    // each piece is the line at its end of the run, cut back: (the piece, that line)
    let mut made: Vec<([u32; 2], [u32; 2])> = Vec::new();
    let n = run.chain.len();
    for (end, cut) in &keep {
        let to = match cut {
            Cut::Corner(v) => *v,
            Cut::Cross(c, d, p) => {
                let w = m.add_vertex(*p);
                insert_on_edge(m, *c, *d, w);
                w
            }
        };
        made.push(([*end, to], if *end == first { [first, run.chain[1]] } else { [run.chain[n - 2], last] }));
    }
    m.lines.retain(|&[x, y]| !own.contains(&key(x, y)));
    // and keeps its colour, layer and Hide flag
    for ([a, b], [x, y]) in made {
        m.set_edge_color(a, b, m.edge_color(x, y));
        m.set_edge_layer(a, b, m.edge_layer(x, y));
        m.set_edge_hidden(a, b, m.edge_hide_flag(x, y));
        m.lines.push([a, b]);
    }
    Ok(())
}

/// Extend: where the loose line `a`-`b`, lengthened at its end nearest the click (`t` along it, 0 at `a`), first meets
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
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]).unwrap();
        let mut m = h.to_mesh();
        assert!(trim_line(&mut m, 0, 1, 0.5).unwrap_err().contains("part of a face"));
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
