//! Chamfer and Fillet: the edges of a closed solid cut off flat or rounded.
//!
//! An edge between two planar faces is replaced by a strip. A chamfer is one flat quad between the two lines that lie
//! `distance` from the edge, measured across each face. A fillet is a rounded strip: the arc of a cylinder of the given
//! radius that touches both faces, drawn as equal straight segments (so the curve recogniser in [`crate::curve`] reads
//! the strip's outline on the end faces as one arc), with the edges across it soft so it shades smooth. It works on
//! convex edges (material comes off) and concave ones (material is added). The faces at the ends of the edge are cut
//! along the strip's outline; the end faces need not be square to the edge.
//!
//! Each edge must border exactly two planar faces, and three edges must meet at each of its corners. Selected edges may
//! share a corner. Two of them there meet in a mitre: each strip is cut by the plane that halves the angle between the two
//! edges, where the two strips' ends are the same line or arc; that needs the corner to look the same from both edges (a
//! block's corner, a prism's top corner, the inside corner of an L). All three edges at a corner, all convex or all
//! concave, end where their strips' sides meet on each face, and the corner is closed by a triangle (chamfers) or by the
//! part of a ball of the fillet's radius that touches the three faces, in as many segments a side as the strips. An edge
//! whose corner a strip rounded before ends on that strip in the same mitre, when its strip has the same size and segments
//! and the corner looks the same from both. Strips and corners are painted like one of the two faces along the edge (both,
//! where they agree): the same colour, layer and Hide flag. An edge running on from a rounded one, cut back to where the
//! strip begins, keeps its layer, colour, Hide flag and softness.

use crate::imprint::face_plane;
use crate::Mesh;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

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
fn unit(a: V) -> Option<V> {
    let l = len(a);
    (l > 1e-12).then(|| scale(a, 1.0 / l))
}

/// The point `s` (0 to 1) of the way round the arc from `w1` to `w2` (equal lengths from the arc's centre, `sweep` apart).
fn arc_point(w1: V, w2: V, sweep: f64, s: f64) -> V {
    scale(add(scale(w1, ((1.0 - s) * sweep).sin()), scale(w2, (s * sweep).sin())), 1.0 / sweep.sin())
}

/// Where the line through `p` along `d` meets the line through `q` along `e` (they lie in one plane), if they cross.
fn meet(p: V, d: V, q: V, e: V) -> Option<V> {
    let n = cross(d, e);
    let nn = dot(n, n);
    (nn > 1e-18).then(|| add(p, scale(d, dot(cross(sub(q, p), e), n) / nn)))
}

/// Segments in a fillet's arc unless asked otherwise.
pub const FILLET_SEGMENTS: usize = 8;
/// The most segments a fillet's arc may have.
pub const MAX_SEGMENTS: usize = 64;

/// What to cut the edges with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Round {
    /// A flat cut that meets each face `distance` from the edge.
    Chamfer,
    /// A rounded cut of the given radius, in this many segments (3 at least, so it reads as an arc).
    Fillet { segments: usize },
}

impl Round {
    fn name(self) -> &'static str {
        match self {
            Round::Chamfer => "chamfer distance",
            Round::Fillet { .. } => "fillet radius",
        }
    }
}

/// One selected edge, worked out from the mesh as it was.
struct Strip {
    /// The edge's ends, `a` to `b` as the first face runs it.
    a: u32,
    b: u32,
    /// The faces along it: the one that runs it a to b, and the one that runs it b to a.
    f1: usize,
    f2: usize,
    /// Along the edge from a to b, and across each face away from the edge (unit).
    e: V,
    u1: V,
    u2: V,
    /// The angle between `u1` and `u2`.
    phi: f64,
    /// The faces meet outward, so material comes off.
    convex: bool,
    /// At a, then at b.
    ends: [End; 2],
}

/// Where a strip ends: the face across the end, its normal, and the far ends of the two other edges there (the one along
/// the strip's first face, then the one along its second).
#[derive(Clone, Copy)]
struct End {
    face: usize,
    normal: V,
    along1: u32,
    along2: u32,
}

impl Strip {
    fn name(&self) -> String {
        format!("{}-{}", self.a.min(self.b), self.a.max(self.b))
    }

    /// Along the edge, away from its end `k` (0 at a, 1 at b).
    fn away(&self, k: usize) -> V {
        if k == 0 {
            self.e
        } else {
            scale(self.e, -1.0)
        }
    }

    /// Across face `f` (one of the two along the edge), away from the edge.
    fn across(&self, f: usize) -> V {
        if f == self.f1 {
            self.u1
        } else {
            self.u2
        }
    }

    /// How far from the edge the strip's sides lie, across each face.
    fn side(&self, size: f64, kind: Round) -> f64 {
        match kind {
            Round::Chamfer => size,
            Round::Fillet { .. } => size / (self.phi / 2.0).tan(),
        }
    }

    /// The profile in the plane square to the edge through `at`, from the first face to the second, and the centre of a
    /// fillet's arc.
    fn profile(&self, at: V, size: f64, kind: Round) -> (Vec<V>, V) {
        match kind {
            Round::Chamfer => (vec![add(at, scale(self.u1, size)), add(at, scale(self.u2, size))], at),
            Round::Fillet { segments } => {
                let half = self.phi / 2.0;
                let tangent = size / half.tan();
                let centre = add(at, scale(unit(add(self.u1, self.u2)).expect("not opposite"), size / half.sin()));
                let (w1, w2) = (sub(add(at, scale(self.u1, tangent)), centre), sub(add(at, scale(self.u2, tangent)), centre));
                let sweep = PI - self.phi;
                let points = (0..=segments).map(|k| add(centre, arc_point(w1, w2, sweep, k as f64 / segments as f64))).collect();
                (points, centre)
            }
        }
    }

    /// `points` slid along the edge into the plane through `at` with normal `normal`.
    fn slide(&self, points: Vec<V>, at: V, normal: V) -> Result<Vec<V>, String> {
        let along = dot(self.e, normal);
        if along.abs() < 1e-9 {
            return Err(format!("The edge {}: an end face lies along the edge.", self.name()));
        }
        Ok(points.into_iter().map(|p| add(p, scale(self.e, dot(sub(at, p), normal) / along))).collect())
    }
}

/// How the strips that end at one corner join.
enum Join {
    /// One strip ends here: its profile is laid into the face across.
    Alone,
    /// One strip ends here, on the end of a strip rounded before, which it meets in a mitre.
    Onto(Earlier),
    /// Two strips meet in a mitre; the face both run along.
    Mitre { common: usize },
    /// Three strips meet: where their sides meet on each face round the corner, and the centre of a fillet's ball.
    Three { points: [(usize, V); 3], centre: V },
}

fn position(ring: &[u32], v: u32) -> Option<usize> {
    ring.iter().position(|&x| x == v)
}
fn prev(ring: &[u32], v: u32) -> Option<u32> {
    let i = position(ring, v)?;
    Some(ring[(i + ring.len() - 1) % ring.len()])
}
fn next(ring: &[u32], v: u32) -> Option<u32> {
    let i = position(ring, v)?;
    Some(ring[(i + 1) % ring.len()])
}

/// `run` reversed when `back`.
fn turned<T: Clone>(run: &[T], back: bool) -> Vec<T> {
    if back {
        run.iter().rev().cloned().collect()
    } else {
        run.to_vec()
    }
}

/// Adds the face `ring`, painted like face `like`: its colour, its layer and whether it is hidden.
fn push_like(m: &mut Mesh, ring: Vec<u32>, like: usize) {
    m.faces.push(ring);
    let f = m.faces.len() - 1;
    m.set_color(f, m.color_of(like));
    m.set_layer(f, m.layer_of(like));
    m.set_hidden(f, m.hide_flag(like));
}

/// `mesh` with the `edges` (vertex pairs) chamfered or filleted by `size` (the distance across each face, or the radius).
/// Fails, naming the reason, when an edge cannot be cut: it is not between two planar faces of a solid, a corner joins more
/// than three edges, the strips at a corner cannot be joined, or the size is too large for the faces.
pub fn round_edges(mesh: &Mesh, edges: &[[u32; 2]], size: f64, kind: Round) -> Result<Mesh, String> {
    let what = kind.name();
    if !(size.is_finite() && size > 0.0) {
        return Err(format!("The {what} must be more than zero."));
    }
    let n = match kind {
        Round::Chamfer => 1,
        Round::Fillet { segments } => {
            if !(3..=MAX_SEGMENTS).contains(&segments) {
                return Err(format!("A fillet needs from 3 to {MAX_SEGMENTS} segments."));
            }
            segments
        }
    };
    let mut edges: Vec<[u32; 2]> = edges.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    edges.sort_unstable();
    edges.dedup();
    if edges.is_empty() {
        return Err("Select the edges to round first.".into());
    }
    let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
    for (f, ring) in mesh.faces.iter().enumerate() {
        for i in 0..ring.len() {
            directed.insert((ring[i], ring[(i + 1) % ring.len()]), f);
        }
    }
    let tol = mesh.tolerance() * 10.0;
    let planar = |f: usize| -> Result<V, String> {
        if !mesh.holes_of(f).is_empty() {
            return Err(format!("Face {f} has an opening: only faces without openings can be rounded."));
        }
        let ring = &mesh.faces[f];
        let (n, p) = face_plane(mesh, ring).ok_or_else(|| format!("Face {f} has no area."))?;
        if ring.iter().any(|&v| dot(sub(mesh.positions[v as usize], p), n).abs() > tol) {
            return Err(format!("Face {f} is not flat: only edges between flat faces can be rounded."));
        }
        Ok(n)
    };
    let not_solid = "that edge is not between two faces of a solid";
    let pos = |v: u32| mesh.positions[v as usize];
    let mut strips = Vec::new();
    for &[x, y] in &edges {
        let (a, b) = if directed.contains_key(&(x, y)) { (x, y) } else { (y, x) };
        let err = || format!("The edge {x}-{y}: {not_solid}.");
        let f1 = *directed.get(&(a, b)).ok_or_else(err)?;
        let f2 = *directed.get(&(b, a)).ok_or_else(err)?;
        let (n1, n2) = (planar(f1)?, planar(f2)?);
        let (r1, r2) = (&mesh.faces[f1], &mesh.faces[f2]);
        let (p1, q1) = (prev(r1, a).ok_or_else(err)?, next(r1, b).ok_or_else(err)?);
        let (q2, p2) = (prev(r2, b).ok_or_else(err)?, next(r2, a).ok_or_else(err)?);
        // the faces across the two ends: one each, or three edges do not meet there
        let ga = *directed.get(&(a, p1)).ok_or_else(err)?;
        let hb = *directed.get(&(q1, b)).ok_or_else(err)?;
        let corner = |v: u32| format!("The edge {x}-{y}: more than three edges meet at corner {v}, which cannot be rounded.");
        if prev(&mesh.faces[ga], a) != Some(p2) || ga == f1 || ga == f2 {
            return Err(corner(a));
        }
        if next(&mesh.faces[hb], b) != Some(q2) || hb == f1 || hb == f2 {
            return Err(corner(b));
        }
        let (ng, nh) = (planar(ga)?, planar(hb)?);
        // the edge's direction, and across each face away from it
        let e = unit(sub(pos(b), pos(a))).ok_or_else(|| format!("The edge {x}-{y} has no length."))?;
        let u1 = unit(cross(n1, e)).ok_or_else(err)?;
        let u2 = unit(cross(n2, scale(e, -1.0))).ok_or_else(err)?;
        let phi = dot(u1, u2).clamp(-1.0, 1.0).acos();
        let eps = 1f64.to_radians();
        if phi < eps || phi > PI - eps {
            return Err(format!("The edge {x}-{y} is between faces that lie (nearly) in one plane, so there is nothing to round."));
        }
        strips.push(Strip {
            a,
            b,
            f1,
            f2,
            e,
            u1,
            u2,
            phi,
            convex: dot(u2, n1) < 0.0,
            ends: [End { face: ga, normal: ng, along1: p1, along2: p2 }, End { face: hb, normal: nh, along1: q1, along2: q2 }],
        });
    }
    // the strips' ends, corner by corner (each strip once at a, once at b)
    let mut corners: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, s) in strips.iter().enumerate() {
        corners.entry(s.a).or_default().push((i, 0));
        corners.entry(s.b).or_default().push((i, 1));
    }
    // each strip's profile at a and at b, from its first face to its second
    let mut profiles: Vec<[Vec<V>; 2]> = vec![[Vec::new(), Vec::new()]; strips.len()];
    let mut joins = Vec::with_capacity(corners.len());
    // cuts along an existing edge: (from, to) -> how far along it (0..1)
    let mut cuts: HashMap<(u32, u32), f64> = HashMap::new();
    // how far along the edge `from`-`to` the point `p` lies; a cut must land inside it
    let along = |from: u32, to: u32, p: V| {
        let d = sub(pos(to), pos(from));
        dot(sub(p, pos(from)), d) / dot(d, d)
    };
    let inside = |t: f64| (1e-9..1.0 - 1e-6).contains(&t);
    let too_large = |s: &Strip, face: usize| {
        format!("The {what} is too large: the cut at the edge {} runs past the end of an edge of face {face}.", s.name())
    };
    for (&v, at) in &corners {
        let here = pos(v);
        let join = match at[..] {
            [(i, k)] => {
                let s = &strips[i];
                let end = s.ends[k];
                let p = s.slide(s.profile(here, size, kind).0, here, end.normal)?;
                let (t1, t2) = (along(v, end.along1, p[0]), along(v, end.along2, p[n]));
                if inside(t1) && inside(t2) {
                    cuts.insert((v, end.along1), t1);
                    cuts.insert((v, end.along2), t2);
                    profiles[i][k] = p;
                    Join::Alone
                } else {
                    let earlier = meet_earlier(mesh, &directed, s, k, size, kind, tol).ok_or_else(|| too_large(s, end.face))?;
                    // the earlier strip's corners this moves or ends on must not be where other selected edges end
                    if earlier.chain[1..].iter().any(|c| corners.contains_key(c)) {
                        return Err(format!(
                            "Round the edge {} on its own: at corner {v} it meets a strip rounded before, which other selected \
                             edges touch too.",
                            s.name()
                        ));
                    }
                    // the slides along the earlier strip's lines are cuts too, which one from a line's other end must not meet
                    for ((&c, &f), &p) in earlier.chain.iter().zip(&earlier.far).zip(&earlier.moved) {
                        cuts.insert((c, f), along(c, f, p));
                    }
                    profiles[i][k] = turned(&earlier.profile, s.f1 != earlier.common);
                    Join::Onto(earlier)
                }
            }
            [(i, k), (j, l)] => {
                // the cut is the plane through the corner that halves the angle between the two edges; each strip's profile
                // slid into it, from the face both run along to the edge left sharp, must be the other's
                let (si, sj) = (&strips[i], &strips[j]);
                let common = if si.f1 == sj.f1 || si.f1 == sj.f2 { si.f1 } else { si.f2 };
                let (third, other) = if common == si.f1 { (si.ends[k].along2, si.f2) } else { (si.ends[k].along1, si.f1) };
                let m = unit(sub(si.away(k), sj.away(l))).expect("two edges of a corner are not parallel");
                let pi = turned(&si.slide(si.profile(here, size, kind).0, here, m)?, si.f1 != common);
                let pj = turned(&sj.slide(sj.profile(here, size, kind).0, here, m)?, sj.f1 != common);
                let line = unit(sub(pos(third), here)).expect("an edge has length");
                let off = sub(pi[n], here);
                let apart = pi.iter().zip(&pj).any(|(p, q)| len(sub(*p, *q)) > tol);
                if apart || len(sub(off, scale(line, dot(off, line)))) > tol {
                    return Err(format!(
                        "The edges {} and {} meet at corner {v} at different angles, so their strips do not meet in one line \
                         there.",
                        si.name(),
                        sj.name()
                    ));
                }
                let t = along(v, third, pi[n]);
                if !inside(t) {
                    return Err(too_large(si, other));
                }
                cuts.insert((v, third), t);
                profiles[i][k] = turned(&pi, si.f1 != common);
                profiles[j][l] = turned(&pi, sj.f1 != common);
                Join::Mitre { common }
            }
            _ => {
                if at.iter().any(|&(s, _)| strips[s].convex != strips[at[0].0].convex) {
                    return Err(format!(
                        "The three edges at corner {v} do not all stick out or all go in, so they cannot be rounded together."
                    ));
                }
                let joined = || format!("The three edges at corner {v}: their strips do not meet there.");
                // on each face round the corner, where the sides of the two strips along it meet
                let mut points: Vec<(usize, V)> = Vec::new();
                for &(i, _) in at {
                    for f in [strips[i].f1, strips[i].f2] {
                        if points.iter().any(|&(g, _)| g == f) {
                            continue;
                        }
                        let &(j, _) = at.iter().find(|&&(j, _)| j != i && (strips[j].f1 == f || strips[j].f2 == f)).ok_or_else(joined)?;
                        let side = |s: &Strip| add(here, scale(s.across(f), s.side(size, kind)));
                        let p = meet(side(&strips[i]), strips[i].e, side(&strips[j]), strips[j].e).ok_or_else(joined)?;
                        points.push((f, p));
                    }
                }
                let &[p0, p1, p2] = &points[..] else { return Err(joined()) };
                let on = |f: usize| points.iter().find(|&&(g, _)| g == f).expect("each face round the corner").1;
                // a fillet's strips end square to their edges where their sides meet; the ball they end on is the same
                let mut centre = None;
                for &(i, k) in at {
                    let s = &strips[i];
                    let (c1, c2) = (on(s.f1), on(s.f2));
                    let mut p = vec![c1, c2];
                    if let Round::Fillet { .. } = kind {
                        let foot = add(here, scale(s.e, dot(sub(c1, here), s.e)));
                        let (arc, c) = s.profile(foot, size, kind);
                        if len(sub(arc[0], c1)) > tol || len(sub(arc[n], c2)) > tol || centre.is_some_and(|o| len(sub(o, c)) > tol) {
                            return Err(joined());
                        }
                        centre = Some(c);
                        p = arc;
                        (p[0], p[n]) = (c1, c2);
                    }
                    profiles[i][k] = p;
                }
                Join::Three { points: [p0, p1, p2], centre: centre.unwrap_or(here) }
            }
        };
        joins.push(join);
    }
    // a strip runs forward from one end to the other all across
    for (s, [pa, pb]) in strips.iter().zip(&profiles) {
        if pa.iter().zip(pb).any(|(p, q)| dot(sub(*q, *p), s.e) <= tol) {
            return Err(format!("The {what} is too large: the cuts at the two ends of the edge {} would cross.", s.name()));
        }
    }
    // the cuts from both ends of one edge must not meet
    if cuts.iter().any(|(&(from, to), &t)| cuts.get(&(to, from)).is_some_and(|&u| t + u > 1.0 - 1e-6)) {
        return Err(format!("The {what} is too large: cuts from the two ends of an edge would meet."));
    }
    let mut out = mesh.clone();
    // each strip's vertices at a and at b, from its first face to its second
    let mut ids: Vec<[Vec<u32>; 2]> = vec![[Vec::new(), Vec::new()]; strips.len()];
    // what a face round a corner has in place of the corner
    let mut swap: HashMap<(usize, u32), Vec<u32>> = HashMap::new();
    // the faces that close corners, each with the strip they are painted like
    let mut patches: Vec<(Vec<Vec<u32>>, usize)> = Vec::new();
    for ((&v, at), join) in corners.iter().zip(&joins) {
        match *join {
            Join::Onto(Earlier { common, ended_on, ref chain, ref moved, .. }) => {
                // the earlier strip's corners on the face it ended on move along its lines onto the mitre (all but the
                // last, which is on it already) and leave that face: this strip's side runs on it to the last one
                for (&c, &p) in chain.iter().zip(moved) {
                    out.positions[c as usize] = p;
                    swap.insert((ended_on, c), Vec::new());
                }
                let (i, k) = at[0];
                ids[i][k] = turned(chain, strips[i].f1 != common);
            }
            Join::Alone => {
                // the corner becomes the profile's first point; the first face keeps it, the second ends at the last
                // point, and the face across runs the profile from its second face back to its first
                let (i, k) = at[0];
                let s = &strips[i];
                let p = &profiles[i][k];
                out.positions[v as usize] = p[0];
                let run: Vec<u32> = std::iter::once(v).chain(p[1..].iter().map(|&q| out.add_vertex(q))).collect();
                swap.insert((s.f2, v), vec![run[n]]);
                swap.insert((s.ends[k].face, v), turned(&run, k == 0));
                ids[i][k] = run;
            }
            Join::Mitre { common } => {
                // from the face both strips run along to the edge left sharp: the corner moves to that edge's end of the
                // mitre, so the faces either side of that edge keep it; the face both run along takes the other end
                let (i, k) = at[0];
                let p = turned(&profiles[i][k], strips[i].f1 != common);
                let mut run: Vec<u32> = p[..n].iter().map(|&q| out.add_vertex(q)).collect();
                out.positions[v as usize] = p[n];
                run.push(v);
                swap.insert((common, v), vec![run[0]]);
                for &(j, l) in at {
                    ids[j][l] = turned(&run, strips[j].f1 != common);
                }
            }
            Join::Three { points, centre } => {
                // each face round the corner takes the point where the strips' sides meet on it; the corner becomes the
                // first face's
                out.positions[v as usize] = points[0].1;
                let mut point_ids = vec![(points[0].0, v)];
                point_ids.extend(points[1..].iter().map(|&(f, p)| (f, out.add_vertex(p))));
                let on = |f: usize| point_ids.iter().find(|&&(g, _)| g == f).expect("each face round the corner").1;
                for &(f, c) in &point_ids {
                    swap.insert((f, v), vec![c]);
                }
                for &(i, k) in at {
                    let s = &strips[i];
                    let mut run = vec![on(s.f1)];
                    run.extend(profiles[i][k][1..n].iter().map(|&q| out.add_vertex(q)));
                    run.push(on(s.f2));
                    ids[i][k] = run;
                }
                let faces = match kind {
                    Round::Chamfer => vec![point_ids.iter().map(|&(_, c)| c).collect()],
                    Round::Fillet { .. } => ball(&mut out, &strips, &ids, at, centre, size, n),
                };
                // the patch runs the strips' end edges the other way round from the strips
                let (i, k) = at[0];
                let run = &ids[i][k];
                let edge = if k == 0 { (run[0], run[1]) } else { (run[1], run[0]) };
                let same = faces.iter().any(|f| (0..f.len()).any(|x| (f[x], f[(x + 1) % f.len()]) == edge));
                patches.push((faces.iter().map(|f| turned(f, same)).collect(), i));
            }
        }
    }
    let touched: BTreeSet<usize> = swap.keys().map(|&(f, _)| f).collect();
    // an edge running on from a rounded one, cut back to where the strip begins, is the same edge: (old ends, new ends)
    let mut cut_back: BTreeSet<([u32; 2], [u32; 2])> = BTreeSet::new();
    for f in touched {
        let ring = &mesh.faces[f];
        let end = |v: u32, last: bool| match swap.get(&(f, v)) {
            Some(run) if last => run.last().copied(),
            Some(run) => run.first().copied(),
            None => Some(v),
        };
        for i in 0..ring.len() {
            let (x, y) = (ring[i], ring[(i + 1) % ring.len()]);
            if let (Some(a), Some(b)) = (end(x, true), end(y, false)) {
                // once for both faces along it
                if [a, b] != [x, y] && !edges.contains(&[x.min(y), x.max(y)]) {
                    cut_back.insert(if x < y { ([x, y], [a, b]) } else { ([y, x], [b, a]) });
                }
            }
        }
        out.faces[f] = ring.iter().flat_map(|&v| swap.get(&(f, v)).cloned().unwrap_or_else(|| vec![v])).collect();
    }
    for ([x, y], [a, b]) in cut_back {
        out.set_edge_layer(a, b, out.edge_layer(x, y));
        out.set_edge_color(a, b, out.edge_color(x, y));
        out.set_edge_hidden(a, b, out.edge_hide_flag(x, y));
        if out.seams.iter().any(|&[p, q]| (p, q) == (x, y) || (p, q) == (y, x)) {
            out.seams.push([a, b]);
        }
    }
    let fillet = matches!(kind, Round::Fillet { .. });
    // a fillet is smooth across its strips and over its corner patches
    let mut soft: BTreeSet<[u32; 2]> = BTreeSet::new();
    for (s, [ra, rb]) in strips.iter().zip(&ids) {
        for k in 0..n {
            push_like(&mut out, vec![rb[k], ra[k], ra[k + 1], rb[k + 1]], s.f1);
        }
        if fillet {
            soft.extend((0..=n).map(|k| [ra[k].min(rb[k]), ra[k].max(rb[k])]));
        }
    }
    for (faces, i) in patches {
        for f in faces {
            if fillet {
                soft.extend((0..f.len()).map(|x| [f[x].min(f[(x + 1) % f.len()]), f[x].max(f[(x + 1) % f.len()])]));
            }
            push_like(&mut out, f, strips[i].f1);
        }
    }
    let old: HashSet<[u32; 2]> = out.seams.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    out.seams.extend(soft.into_iter().filter(|e| !old.contains(e)));
    Ok(out)
}

/// The corner where three fillet strips end, closed by the part of the ball of `radius` about `centre` they all end on: rows
/// of triangles from the point on the third face to the first strip's end arc, as many segments a side as the strips,
/// every point on the ball. Wound one way round; the caller turns it to match the strips.
fn ball(out: &mut Mesh, strips: &[Strip], ids: &[[Vec<u32>; 2]], at: &[(usize, usize)], centre: V, radius: f64, n: usize) -> Vec<Vec<u32>> {
    let (i, k) = at[0];
    let (x, y) = (strips[i].f1, strips[i].f2);
    let z = [strips[at[1].0].f1, strips[at[1].0].f2].into_iter().find(|&f| f != x && f != y).expect("three faces round the corner");
    // the end arc of the strip between faces f and g, from f's side
    let arc = |f: usize, g: usize| -> Vec<u32> {
        let &(j, l) = at
            .iter()
            .find(|&&(j, _)| [strips[j].f1, strips[j].f2].contains(&f) && [strips[j].f1, strips[j].f2].contains(&g))
            .expect("a strip between each two faces");
        turned(&ids[j][l], strips[j].f1 != f)
    };
    let (left, right) = (arc(z, x), arc(z, y));
    let mut rows = vec![vec![left[0]]];
    for r in 1..n {
        let (w1, w2) = (sub(out.positions[left[r] as usize], centre), sub(out.positions[right[r] as usize], centre));
        let sweep = (dot(w1, w2) / (radius * radius)).clamp(-1.0, 1.0).acos();
        let mut row = vec![left[r]];
        for j in 1..r {
            row.push(out.add_vertex(add(centre, arc_point(w1, w2, sweep, j as f64 / r as f64))));
        }
        row.push(right[r]);
        rows.push(row);
    }
    rows.push(ids[i][k].clone());
    let mut faces = Vec::with_capacity(n * n);
    for r in 0..n {
        let (up, down) = (&rows[r], &rows[r + 1]);
        for j in 0..=r {
            faces.push(vec![up[j], down[j], down[j + 1]]);
        }
        for j in 0..r {
            faces.push(vec![up[j], down[j + 1], up[j + 1]]);
        }
    }
    faces
}

/// A strip rounded before that a new strip's end meets in a mitre (see [`meet_earlier`]).
struct Earlier {
    /// The face both strips run along, and the face the earlier strip ended on.
    common: usize,
    ended_on: usize,
    /// Where the earlier strip's straight lines meet the face it ended on (the new strip's corner first), where they end at
    /// the strip's other end, and where all but the last of the first move to along their lines: onto the mitre.
    chain: Vec<u32>,
    far: Vec<u32>,
    moved: Vec<V>,
    /// The new strip's profile on the mitre, from the face both run along out.
    profile: Vec<V>,
}

/// Whether strip `s` can end at its end `k` on a strip that Chamfer or Fillet made there before, as if the two had been
/// rounded together: the face across the end is the first of the earlier strip's facets, which run (as many as this
/// strip's segments) along one of this strip's faces from its corner, their straight lines all parallel; and this strip's
/// profile, cut by the plane that halves the angle between the earlier strip's lines and this edge, lands on those lines,
/// its last point on the earlier strip's last corner (which stays where it is).
fn meet_earlier(
    mesh: &Mesh,
    directed: &HashMap<(u32, u32), usize>,
    s: &Strip,
    k: usize,
    size: f64,
    kind: Round,
    tol: f64,
) -> Option<Earlier> {
    let pos = |v: u32| mesh.positions[v as usize];
    let w = [s.a, s.b][k];
    let end = s.ends[k];
    let (profile, _) = s.profile(pos(w), size, kind);
    let n = profile.len() - 1;
    // either of this strip's faces may be the one the earlier strip runs along (its first line is the edge between that face
    // and the face across), the other the one it ended on
    for (common, ended_on, first) in [(s.f1, s.f2, end.along1), (s.f2, s.f1, end.along2)] {
        let d1 = unit(sub(pos(first), pos(w)))?;
        let (mut chain, mut far) = (vec![w], vec![first]);
        let mut facet = end.face;
        for j in 0..n {
            let ring = &mesh.faces[facet];
            if ring.len() != 4 {
                break;
            }
            // the facet's other two corners: beside this line's end on the face it ended on, and beside its far end
            let beside = |v: u32, not: u32| {
                let i = position(ring, v)?;
                let (before, after) = (ring[(i + 3) % 4], ring[(i + 1) % 4]);
                (before == not).then_some(after).or((after == not).then_some(before))
            };
            let (Some(b), Some(a)) = (beside(chain[j], far[j]), beside(far[j], chain[j])) else { break };
            let on_end = directed.get(&(chain[j], b)) == Some(&ended_on) || directed.get(&(b, chain[j])) == Some(&ended_on);
            if !on_end || unit(sub(pos(a), pos(b))).is_none_or(|g| dot(g, d1) < 1.0 - 1e-9) {
                break;
            }
            chain.push(b);
            far.push(a);
            // the next facet, across that line
            let across = if directed.get(&(b, a)) == Some(&facet) { directed.get(&(a, b)) } else { directed.get(&(b, a)) };
            match across {
                Some(&f) if j + 1 < n => facet = f,
                _ => break,
            }
        }
        if chain.len() != n + 1 {
            continue;
        }
        // the mitre goes through where this strip's side on the common face meets the earlier strip's first line
        let from_common = turned(&profile, s.f1 != common);
        let start = meet(from_common[0], s.e, pos(w), d1)?;
        let m = unit(sub(d1, s.away(k)))?;
        let slid = s.slide(from_common, start, m).ok()?;
        let across = dot(d1, m);
        let mut moved = Vec::with_capacity(n);
        let mut fits = across.abs() > 1e-9;
        for j in 0..=n {
            let t = if fits { dot(sub(start, pos(chain[j])), m) / across } else { 0.0 };
            let p = add(pos(chain[j]), scale(d1, t));
            fits &= len(sub(p, slid[j])) <= tol;
            if j < n {
                // along its line, short of the line's far end
                fits &= t > tol && t < len(sub(pos(far[j]), pos(chain[j]))) - tol;
                moved.push(p);
            } else {
                fits &= t.abs() <= tol;
            }
        }
        if fits {
            return Some(Earlier { common, ended_on, chain, far, moved, profile: slid });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::curve_through;
    use crate::inspect::inspect;
    use crate::HalfEdgeMesh;

    /// A solid prism: `base` (counter-clockwise, in z = 0) pushed up by `height`.
    fn prism(base: &[V], height: f64) -> Mesh {
        let mut h = HalfEdgeMesh::default();
        let f = h.add_polygon(base).unwrap();
        h.push_pull(f, height).unwrap();
        h.to_mesh()
    }

    fn square() -> Vec<V> {
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]
    }

    fn cube() -> Mesh {
        prism(&square(), 1.0)
    }

    fn vertex_at(m: &Mesh, p: V) -> u32 {
        m.positions.iter().position(|&q| len(sub(q, p)) < 1e-9).expect("a corner there") as u32
    }

    fn volume(m: &Mesh) -> f64 {
        let h = HalfEdgeMesh::from_mesh(m).unwrap();
        assert!(h.is_closed(), "closed");
        h.signed_volume()
    }

    fn assert_solid(m: &Mesh) {
        let r = inspect(m, 1e-9);
        assert!(r.issues.is_empty(), "{}", r.summary());
        assert_eq!(HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic(), 2);
    }

    /// `a` and `b` are the same shape: the same volume, faces, points and seams.
    fn assert_same_shape(a: &Mesh, b: &Mesh) {
        assert!((volume(a) - volume(b)).abs() < 1e-12, "{} {}", volume(a), volume(b));
        assert_eq!(a.faces.len(), b.faces.len());
        assert_eq!(a.positions.len(), b.positions.len());
        let within = |m: &Mesh, n: &Mesh| m.positions.iter().all(|&p| n.positions.iter().any(|&q| len(sub(p, q)) < 1e-12));
        assert!(within(a, b) && within(b, a), "the same points");
        assert_eq!(a.seams.len(), b.seams.len());
    }

    /// The corner a fillet of radius `r` in `n` segments takes off a square edge, in the plane square to the edge (the edge
    /// at the origin, the faces along the axes): its area, and its first moment about one of the faces (the integral over
    /// it of the distance from that face). It is the square r x r less the fan from the arc's centre (r, r) to its chords.
    fn fillet_section(r: f64, n: usize) -> (f64, f64) {
        let arc = |k: usize| {
            let t = PI / 2.0 * k as f64 / n as f64;
            [r - r * t.sin(), r - r * t.cos()]
        };
        let (mut area, mut moment) = (r * r, r * r * r / 2.0);
        for k in 0..n {
            let (p, q) = (arc(k), arc(k + 1));
            let fan = 0.5 * ((p[0] - r) * (q[1] - r) - (q[0] - r) * (p[1] - r)).abs();
            area -= fan;
            moment -= fan * (r + p[0] + q[0]) / 3.0;
        }
        (area, moment)
    }

    /// The part of a square corner that the ball patch of a fillet of radius `r` in `n` segments keeps, worked out from the
    /// patch's layout and not from a mesh: the tetrahedra from the ball's centre to its triangles. On the eighth of the
    /// unit ball about the origin, the end arcs of the strips from the pole (0, 0, 1) toward (1, 0, 0) and toward (0, 1, 0)
    /// are cut in n equal angles; row i joins their i-th points along the great circle between them, cut in i equal
    /// angles, and the triangles join each row to the next.
    fn ball_piece(r: f64, n: usize) -> f64 {
        let row = |i: usize| -> Vec<V> {
            let t = PI / 2.0 * i as f64 / n as f64;
            let (a, b) = ([t.sin(), 0.0, t.cos()], [0.0, t.sin(), t.cos()]);
            let Some(axis) = unit(cross(a, b)) else { return vec![a] };
            // a turned toward b about the axis square to both
            let w = dot(a, b).acos();
            (0..=i).map(|j| w * j as f64 / i as f64).map(|s| add(scale(a, s.cos()), scale(cross(axis, a), s.sin()))).collect()
        };
        let tetrahedron = |p: V, q: V, s: V| dot(p, cross(q, s)).abs() / 6.0;
        let mut kept = 0.0;
        for i in 0..n {
            let (up, down) = (row(i), row(i + 1));
            kept += (0..=i).map(|j| tetrahedron(up[j], down[j], down[j + 1])).sum::<f64>();
            kept += (0..i).map(|j| tetrahedron(up[j], down[j + 1], up[j + 1])).sum::<f64>();
        }
        kept * r * r * r
    }

    /// The unit cube with the cube from (0.5, 0.5, 0.5) to (1, 1, 1) taken out: the notch's inner corner has three concave
    /// edges.
    fn notched_cube() -> Mesh {
        let mut m = Mesh::new();
        let faces: [&[V]; 9] = [
            &[[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
            &[[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0], [0.0, 1.0, 0.0]],
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
            &[[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.5, 1.0], [0.5, 0.5, 1.0], [0.5, 1.0, 1.0], [0.0, 1.0, 1.0]],
            &[[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 0.5], [1.0, 0.5, 0.5], [1.0, 0.5, 1.0], [1.0, 0.0, 1.0]],
            &[[0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [0.5, 1.0, 1.0], [0.5, 1.0, 0.5], [1.0, 1.0, 0.5], [1.0, 1.0, 0.0]],
            &[[0.5, 0.5, 0.5], [1.0, 0.5, 0.5], [1.0, 1.0, 0.5], [0.5, 1.0, 0.5]],
            &[[0.5, 0.5, 0.5], [0.5, 1.0, 0.5], [0.5, 1.0, 1.0], [0.5, 0.5, 1.0]],
            &[[0.5, 0.5, 0.5], [0.5, 0.5, 1.0], [1.0, 0.5, 1.0], [1.0, 0.5, 0.5]],
        ];
        for ring in faces {
            let ids =
                ring.iter().map(|&p| m.positions.iter().position(|&q| q == p).map_or_else(|| m.add_vertex(p), |i| i as u32)).collect();
            m.add_face(ids);
        }
        m
    }

    #[test]
    fn a_chamfered_cube_edge_loses_a_prism() {
        let m = cube();
        let e = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 1.0])];
        let c = round_edges(&m, &[e], 0.2, Round::Chamfer).unwrap();
        assert!((volume(&c) - (1.0 - 0.5 * 0.04)).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        let h = HalfEdgeMesh::from_mesh(&c).unwrap();
        assert_eq!((h.vertex_count(), h.edge_count(), h.face_count()), (10, 15, 7));
        assert_eq!(h.euler_characteristic(), 2);
        assert!(c.seams.is_empty(), "a chamfer's edges stay hard");
    }

    #[test]
    fn a_filleted_cube_edge_loses_one_minus_pi_over_four_r_squared_l() {
        let m = cube();
        let e = [vertex_at(&m, [1.0, 1.0, 0.0]), vertex_at(&m, [1.0, 1.0, 1.0])];
        let (r, n) = (0.3, 32);
        let c = round_edges(&m, &[e], r, Round::Fillet { segments: n }).unwrap();
        // the strip is chords of the arc: what is left of the corner square is the polygon of its centre and the chords
        let exact = r * r - 0.5 * r * r * n as f64 * (PI / 2.0 / n as f64).sin();
        assert!((volume(&c) - (1.0 - exact)).abs() < 1e-12, "{}", volume(&c));
        // and that is within a hair of the true (1 - pi/4) r^2 L
        assert!((1.0 - volume(&c) - (1.0 - PI / 4.0) * r * r).abs() < 5e-4 * r * r);
        assert_solid(&c);
        assert_eq!(HalfEdgeMesh::from_mesh(&c).unwrap().euler_characteristic(), 2);
    }

    #[test]
    fn a_fillet_is_an_arc_the_recogniser_knows_with_soft_edges_across() {
        let m = cube();
        let e = [vertex_at(&m, [1.0, 1.0, 0.0]), vertex_at(&m, [1.0, 1.0, 1.0])];
        let c = round_edges(&m, &[e], 0.25, Round::Fillet { segments: 8 }).unwrap();
        // the top face's outline now has the arc in it
        let top =
            c.faces.iter().find(|r| r.len() == 4 + 8 && r.iter().all(|&v| (c.positions[v as usize][2] - 1.0).abs() < 1e-9)).expect("top");
        let arc = (0..top.len()).find_map(|i| curve_through(&c, top[i], top[(i + 1) % top.len()])).expect("an arc");
        assert_eq!(arc.segments(), 8);
        assert!(!arc.closed);
        assert!((arc.radius - 0.25).abs() < 1e-9, "{}", arc.radius);
        assert!((arc.sweep - PI / 2.0).abs() < 1e-9);
        assert!((arc.center[0] - 0.75).abs() < 1e-9 && (arc.center[1] - 0.75).abs() < 1e-9);
        // 9 edges across the strip are soft, so they are not drawn
        assert_eq!(c.seams.len(), 9);
        let visible: HashSet<(u32, u32)> = c.visible_edges().into_iter().collect();
        assert!(c.seams.iter().all(|&[a, b]| !visible.contains(&(a.min(b), a.max(b)))));
        // the bottom has its arc too
        assert_eq!(c.faces.iter().filter(|r| r.len() == 4 + 8).count(), 2);
    }

    #[test]
    fn a_concave_edge_gains_material() {
        // an L: the corner at (1,1) is concave
        let l = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let m = prism(&l, 1.5);
        assert!((volume(&m) - 4.5).abs() < 1e-12);
        let e = [vertex_at(&m, [1.0, 1.0, 0.0]), vertex_at(&m, [1.0, 1.0, 1.5])];
        let (r, n) = (0.4, 16);
        let c = round_edges(&m, &[e], r, Round::Fillet { segments: n }).unwrap();
        let exact = r * r - 0.5 * r * r * n as f64 * (PI / 2.0 / n as f64).sin();
        assert!((volume(&c) - (4.5 + exact * 1.5)).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        let d = round_edges(&m, &[e], 0.3, Round::Chamfer).unwrap();
        assert!((volume(&d) - (4.5 + 0.5 * 0.09 * 1.5)).abs() < 1e-12);
        assert_solid(&d);
    }

    #[test]
    fn an_edge_between_faces_at_another_angle() {
        // a regular hexagonal prism: the faces meet at 120 degrees
        let hex: Vec<V> = (0..6).map(|k| [(PI / 3.0 * k as f64).cos(), (PI / 3.0 * k as f64).sin(), 0.0]).collect();
        let m = prism(&hex, 2.0);
        let e = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 2.0])];
        let phi = 2.0 * PI / 3.0;
        let d = round_edges(&m, &[e], 0.2, Round::Chamfer).unwrap();
        assert!((volume(&m) - volume(&d) - 0.5 * 0.04 * phi.sin() * 2.0).abs() < 1e-12);
        assert_solid(&d);
        let (r, n) = (0.3, 12);
        let f = round_edges(&m, &[e], r, Round::Fillet { segments: n }).unwrap();
        let tangent = r / (phi / 2.0).tan();
        let swept = PI - phi;
        let area = tangent * r - 0.5 * r * r * n as f64 * (swept / n as f64).sin();
        assert!((volume(&m) - volume(&f) - area * 2.0).abs() < 1e-12);
        assert_solid(&f);
    }

    #[test]
    fn end_faces_not_square_to_the_edge() {
        // the cube sheared along x with height: the vertical edges lean
        let mut m = cube();
        for p in &mut m.positions {
            p[0] += 0.5 * p[2];
        }
        assert!((volume(&m) - 1.0).abs() < 1e-12);
        let e = [vertex_at(&m, [0.0, 0.0, 0.0]), vertex_at(&m, [0.5, 0.0, 1.0])];
        let edge_len = (0.25f64 + 1.0).sqrt();
        // the faces meet at 90 degrees across the edge: the y = 0 face and the leaning x = 0 face
        let c = round_edges(&m, &[e], 0.1, Round::Chamfer).unwrap();
        assert!((volume(&m) - volume(&c) - 0.5 * 0.01 * edge_len).abs() < 1e-12);
        assert_solid(&c);
        let (r, n) = (0.2, 10);
        let f = round_edges(&m, &[e], r, Round::Fillet { segments: n }).unwrap();
        let exact = r * r - 0.5 * r * r * n as f64 * (PI / 2.0 / n as f64).sin();
        assert!((volume(&m) - volume(&f) - exact * edge_len).abs() < 1e-12);
        assert_solid(&f);
    }

    #[test]
    fn edges_that_do_not_touch_are_rounded_together() {
        let m = cube();
        let e1 = [vertex_at(&m, [0.0, 0.0, 0.0]), vertex_at(&m, [0.0, 0.0, 1.0])];
        let e2 = [vertex_at(&m, [1.0, 1.0, 0.0]), vertex_at(&m, [1.0, 1.0, 1.0])];
        let c = round_edges(&m, &[e1, e2], 0.25, Round::Chamfer).unwrap();
        assert!((volume(&c) - (1.0 - 2.0 * 0.5 * 0.0625)).abs() < 1e-12);
        assert_solid(&c);
    }

    #[test]
    fn a_size_that_is_too_large_is_refused_by_name() {
        let m = cube();
        let e = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 1.0])];
        let err = round_edges(&m, &[e], 1.5, Round::Chamfer).unwrap_err();
        assert!(err.contains("chamfer distance is too large"), "{err}");
        let err = round_edges(&m, &[e], 1.0, Round::Fillet { segments: 8 }).unwrap_err();
        assert!(err.contains("fillet radius is too large"), "{err}");
        // two edges of one face, their cuts meeting across it
        let e1 = [vertex_at(&m, [0.0, 0.0, 0.0]), vertex_at(&m, [0.0, 0.0, 1.0])];
        let e2 = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 1.0])];
        let err = round_edges(&m, &[e1, e2], 0.5, Round::Chamfer).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(round_edges(&m, &[e1, e2], 0.4, Round::Chamfer).is_ok());
    }

    #[test]
    fn what_cannot_be_rounded_is_refused_by_name() {
        let m = cube();
        let e = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 1.0])];
        assert!(round_edges(&m, &[e], 0.0, Round::Chamfer).unwrap_err().contains("more than zero"));
        assert!(round_edges(&m, &[], 0.1, Round::Chamfer).unwrap_err().contains("Select"));
        assert!(round_edges(&m, &[e], 0.1, Round::Fillet { segments: 2 }).unwrap_err().contains("segments"));
        // a face that is not an edge of the solid: a diagonal
        let diagonal = [vertex_at(&m, [0.0, 0.0, 0.0]), vertex_at(&m, [1.0, 1.0, 1.0])];
        assert!(round_edges(&m, &[diagonal], 0.1, Round::Chamfer).unwrap_err().contains("not between two faces"));
        // the open top of a box is a border, not an edge between two faces
        let mut open = m.clone();
        open.faces.retain(|r| !r.iter().all(|&v| (open.positions[v as usize][2] - 1.0).abs() < 1e-9));
        let rim = [vertex_at(&open, [0.0, 0.0, 1.0]), vertex_at(&open, [1.0, 0.0, 1.0])];
        assert!(round_edges(&open, &[rim], 0.1, Round::Chamfer).unwrap_err().contains("not between two faces"));
        // a corner where four edges meet (a pyramid's apex)
        let pyramid = {
            let mut p = Mesh::new();
            for q in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.5, 0.5, 1.0]] {
                p.add_vertex(q);
            }
            p.add_face(vec![0, 3, 2, 1]);
            for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 0)] {
                p.add_face(vec![a, b, 4]);
            }
            p
        };
        let err = round_edges(&pyramid, &[[0, 4]], 0.05, Round::Chamfer).unwrap_err();
        assert!(err.contains("more than three edges"), "{err}");
        // a face with a hole is left alone
        let mut holed = cube();
        let top = holed.faces.iter().position(|r| r.iter().all(|&v| (holed.positions[v as usize][2] - 1.0).abs() < 1e-9)).unwrap();
        let inner: Vec<u32> =
            [[0.4, 0.4, 1.0], [0.4, 0.6, 1.0], [0.6, 0.6, 1.0], [0.6, 0.4, 1.0]].iter().map(|&p| holed.add_vertex(p)).collect();
        holed.set_holes(top, vec![inner]);
        let rim = [vertex_at(&holed, [0.0, 0.0, 1.0]), vertex_at(&holed, [1.0, 0.0, 1.0])];
        assert!(round_edges(&holed, &[rim], 0.1, Round::Chamfer).unwrap_err().contains("opening"));
    }

    #[test]
    fn two_edges_at_a_block_corner_meet_in_a_mitre() {
        // the upright edge at x = y = 1 and the top edge at y = 1 meet at (1, 1, 1); the top edge at x = 1 is left sharp
        let m = cube();
        let v = vertex_at(&m, [1.0, 1.0, 1.0]);
        let edges = [[vertex_at(&m, [1.0, 1.0, 0.0]), v], [vertex_at(&m, [0.0, 1.0, 1.0]), v]];
        // Both strips are cut by the plane x = z. A strip's section is cut where the length left is 1 less the point's
        // distance across the y = 1 face, so each strip takes off (area - first moment) of its corner section.
        // A chamfer's section is the triangle of legs d: area d^2/2, moment d^3/6, so 2 (d^2/2 - d^3/6) = d^2 - d^3/3 comes off
        // (the same as the two cut prisms, d^2/2 each, less the d^3/3 they share).
        let d = 0.2;
        let c = round_edges(&m, &edges, d, Round::Chamfer).unwrap();
        assert!((1.0 - volume(&c) - (d * d - d * d * d / 3.0)).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        // the mitre runs from the y = 1 face to the edge left sharp, which now stops d short of the corner
        vertex_at(&c, [1.0 - d, 1.0, 1.0 - d]);
        vertex_at(&c, [1.0, 1.0 - d, 1.0]);
        assert!(c.positions.iter().all(|&p| p != [1.0; 3]), "the corner is gone");
        let (r, n) = (0.3, 16);
        let f = round_edges(&m, &edges, r, Round::Fillet { segments: n }).unwrap();
        let (area, moment) = fillet_section(r, n);
        assert!((1.0 - volume(&f) - 2.0 * (area - moment)).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
        vertex_at(&f, [1.0 - r, 1.0, 1.0 - r]);
        vertex_at(&f, [1.0, 1.0 - r, 1.0]);
        // smooth across each strip, a crease along the mitre
        assert_eq!(f.seams.len(), 2 * (n + 1));
        let on_mitre = |v: u32| (f.positions[v as usize][0] - f.positions[v as usize][2]).abs() < 1e-12;
        assert!(f.seams.iter().all(|&[a, b]| !(on_mitre(a) && on_mitre(b))));
    }

    #[test]
    fn the_four_edges_round_a_block_top_mitre_at_every_corner() {
        let m = cube();
        let corners = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]];
        let edges: Vec<[u32; 2]> = (0..4).map(|k| [vertex_at(&m, corners[k]), vertex_at(&m, corners[(k + 1) % 4])]).collect();
        // each strip is cut at both ends: the length left is 1 less twice the distance across the top
        let d = 0.2;
        let c = round_edges(&m, &edges, d, Round::Chamfer).unwrap();
        assert!((1.0 - volume(&c) - 4.0 * (d * d / 2.0 - 2.0 * d * d * d / 6.0)).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        let top = c.faces.iter().find(|ring| ring.iter().all(|&v| c.positions[v as usize][2] == 1.0)).expect("the top");
        let mut square: Vec<V> = top.iter().map(|&v| c.positions[v as usize]).collect();
        square.sort_by(|p, q| p.partial_cmp(q).unwrap());
        assert_eq!(square, vec![[d, d, 1.0], [d, 1.0 - d, 1.0], [1.0 - d, d, 1.0], [1.0 - d, 1.0 - d, 1.0]]);
        let (r, n) = (0.25, 8);
        let f = round_edges(&m, &edges, r, Round::Fillet { segments: n }).unwrap();
        let (area, moment) = fillet_section(r, n);
        assert!((1.0 - volume(&f) - 4.0 * (area - 2.0 * moment)).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
    }

    #[test]
    fn three_edges_at_a_block_corner_close_with_a_triangle_or_a_piece_of_a_ball() {
        let m = cube();
        let v = vertex_at(&m, [1.0, 1.0, 1.0]);
        let edges = [[vertex_at(&m, [0.0, 1.0, 1.0]), v], [vertex_at(&m, [1.0, 0.0, 1.0]), v], [vertex_at(&m, [1.0, 1.0, 0.0]), v]];
        // A chamfer's strips run to d from the corner, where their sides meet on each face (at (1, 1 - d, 1 - d) and so
        // on), and the triangle through those three points closes the corner. Each strip takes d^2/2 (1 - d); of the
        // corner cube d x d x d only the tetrahedron under the triangle is left (d^3/6), so 3 d^2/2 (1 - d) + 5 d^3/6 comes
        // off: 3 d^2/2 - 2 d^3/3, which is d^3/12 more than the three cut prisms take where they simply cross.
        let d = 0.25;
        let c = round_edges(&m, &edges, d, Round::Chamfer).unwrap();
        let off = 3.0 * d * d / 2.0 - 2.0 * d * d * d / 3.0;
        assert!((off - (3.0 * d * d / 2.0 * (1.0 - d) + 5.0 * d * d * d / 6.0)).abs() < 1e-15);
        assert!((1.0 - volume(&c) - off).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        let corner = [[1.0, 1.0 - d, 1.0 - d], [1.0 - d, 1.0, 1.0 - d], [1.0 - d, 1.0 - d, 1.0]].map(|p| vertex_at(&c, p));
        assert!(c.faces.iter().any(|ring| ring.len() == 3 && corner.iter().all(|v| ring.contains(v))), "the corner triangle");
        // A fillet's strips run to the plane through the ball's centre (1 - r, 1 - r, 1 - r) square to each, and the ball
        // of radius r closes the corner in n x n triangles, every point on it. Of the corner cube r x r x r the part from
        // the centre to the patch is left (ball_piece): under the true eighth of the ball (pi r^3/6), and above the eighth
        // of the ball the patch's flat triangles stay outside of.
        let (r, n) = (0.3, 12);
        let f = round_edges(&m, &edges, r, Round::Fillet { segments: n }).unwrap();
        let centre = [1.0 - r; 3];
        let patch: Vec<&Vec<u32>> = f.faces.iter().filter(|t| t.len() == 3).collect();
        assert_eq!(patch.len(), n * n);
        assert!(patch.iter().all(|t| t.iter().all(|&v| (len(sub(f.positions[v as usize], centre)) - r).abs() < 1e-12)));
        let kept = ball_piece(r, n);
        let eighth = PI / 6.0 * r * r * r;
        assert!(kept < eighth && kept > eighth * (PI / n as f64).cos().powi(3), "{kept} {eighth}");
        let (area, _) = fillet_section(r, n);
        assert!((1.0 - volume(&f) - (3.0 * area * (1.0 - r) + r * r * r - kept)).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
        // smooth across the strips, into the patch and all over it
        assert_eq!(f.seams.len(), 3 * (n + 1) + 3 * n * (n + 1) / 2);
    }

    #[test]
    fn a_block_with_every_edge_rounded_is_a_rounded_box() {
        let m = cube();
        let all: Vec<[u32; 2]> = m.edges().into_iter().map(|(a, b)| [a, b]).collect();
        assert_eq!(all.len(), 12);
        // 12 strips of length 1 - 2d, and 8 corners that each keep d^3/6 of the cube d x d x d
        let d = 0.2;
        let c = round_edges(&m, &all, d, Round::Chamfer).unwrap();
        assert!((1.0 - volume(&c) - (12.0 * d * d / 2.0 * (1.0 - 2.0 * d) + 8.0 * 5.0 * d * d * d / 6.0)).abs() < 1e-12);
        assert_eq!(c.faces.len(), 6 + 12 + 8);
        assert_solid(&c);
        let (r, n) = (0.25, 8);
        let f = round_edges(&m, &all, r, Round::Fillet { segments: n }).unwrap();
        // 12 strips of length 1 - 2r, and 8 corners that each keep a ball piece of the cube r x r x r
        let kept = 8.0 * ball_piece(r, n);
        let eighth = PI / 6.0 * r * r * r;
        assert!(kept < 8.0 * eighth && kept > 8.0 * eighth * (PI / n as f64).cos().powi(3), "{kept}");
        let (area, _) = fillet_section(r, n);
        assert!((1.0 - volume(&f) - (12.0 * area * (1.0 - 2.0 * r) + 8.0 * r * r * r - kept)).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
        assert!(f.visible_edges().is_empty(), "it shades smooth all over");
    }

    #[test]
    fn two_edges_at_the_inside_corner_of_an_l_meet_in_a_mitre_past_the_corner() {
        let l = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let m = prism(&l, 1.5);
        let v = vertex_at(&m, [1.0, 1.0, 1.5]);
        let edges = [[v, vertex_at(&m, [2.0, 1.0, 1.5])], [v, vertex_at(&m, [1.0, 2.0, 1.5])]];
        // the top turns inward here, so each strip runs on past the corner to the mitre (x = y): the length cut is 1 plus
        // the point's distance across the top, (area + first moment) for each strip
        let d = 0.2;
        let c = round_edges(&m, &edges, d, Round::Chamfer).unwrap();
        assert!((4.5 - volume(&c) - 2.0 * (d * d / 2.0 + d * d * d / 6.0)).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        // the top's corner moves in along the diagonal, and the inside upright edge stops where the strips' sides meet it
        vertex_at(&c, [1.0 - d, 1.0 - d, 1.5]);
        vertex_at(&c, [1.0, 1.0, 1.5 - d]);
        let (r, n) = (0.3, 10);
        let f = round_edges(&m, &edges, r, Round::Fillet { segments: n }).unwrap();
        let (area, moment) = fillet_section(r, n);
        assert!((4.5 - volume(&f) - 2.0 * (area + moment)).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
    }

    #[test]
    fn three_edges_at_an_inside_corner_gain_what_a_block_corner_loses() {
        // the notch is a block's corner turned inside out: what a block of side 0.5 loses, the notch gains
        let m = notched_cube();
        assert!((volume(&m) - 0.875).abs() < 1e-12);
        assert_solid(&m);
        let w = vertex_at(&m, [0.5, 0.5, 0.5]);
        let edges = [[w, vertex_at(&m, [1.0, 0.5, 0.5])], [w, vertex_at(&m, [0.5, 1.0, 0.5])], [w, vertex_at(&m, [0.5, 0.5, 1.0])]];
        let d = 0.1;
        let c = round_edges(&m, &edges, d, Round::Chamfer).unwrap();
        let gained = 3.0 * d * d / 2.0 * (0.5 - d) + 5.0 * d * d * d / 6.0;
        assert!((volume(&c) - 0.875 - gained).abs() < 1e-12, "{}", volume(&c));
        assert_solid(&c);
        let (r, n) = (0.2, 8);
        let f = round_edges(&m, &edges, r, Round::Fillet { segments: n }).unwrap();
        let (area, _) = fillet_section(r, n);
        assert!((volume(&f) - 0.875 - (3.0 * area * (0.5 - r) + r * r * r - ball_piece(r, n))).abs() < 1e-12, "{}", volume(&f));
        assert_solid(&f);
        // two of them meet in a mitre, as at a block's corner
        let two = round_edges(&m, &edges[..2], r, Round::Fillet { segments: n }).unwrap();
        let (area, moment) = fillet_section(r, n);
        assert!((volume(&two) - 0.875 - 2.0 * (area * 0.5 - moment)).abs() < 1e-12, "{}", volume(&two));
        assert_solid(&two);
    }

    #[test]
    fn a_second_edge_at_a_rounded_corner_meets_the_first_strip_in_a_mitre() {
        let m = cube();
        let v = vertex_at(&m, [1.0, 1.0, 1.0]);
        let up = [vertex_at(&m, [1.0, 1.0, 0.0]), v];
        let along = [vertex_at(&m, [0.0, 1.0, 1.0]), v];
        for (size, kind) in [(0.2, Round::Chamfer), (0.3, Round::Fillet { segments: 8 })] {
            let together = round_edges(&m, &[up, along], size, kind).unwrap();
            let first = round_edges(&m, &[up], size, kind).unwrap();
            // the top edge at y = 1 now ends where the first strip's outline on the top begins
            let next = [vertex_at(&first, [0.0, 1.0, 1.0]), vertex_at(&first, [1.0 - size, 1.0, 1.0])];
            let second = round_edges(&first, &[next], size, kind).unwrap();
            assert_solid(&second);
            // one after the other is the same as both at once
            assert_same_shape(&second, &together);
            if let Round::Fillet { .. } = kind {
                // a fillet of another radius does not meet the first one's end
                assert!(round_edges(&first, &[next], size * 0.5, kind).is_err());
            }
            // nor does it with the third edge there (now ending on the first strip) at the same time
            let third = [vertex_at(&first, [1.0, 0.0, 1.0]), vertex_at(&first, [1.0, 1.0 - size, 1.0])];
            let err = round_edges(&first, &[next, third], size, kind).unwrap_err();
            assert!(err.contains("on its own"), "{err}");
        }
        // a smaller chamfer just ends on the first one's slanted face (x + y = 1.8): its section, the triangle of legs 0.1
        // at y = z = 1, runs from x = 0 to x = 1.8 - y, which is 0.8 plus the distance from the y = 1 face, so it takes off
        // area x 0.8 + first moment = 0.005 x 0.8 + 0.1^3/6
        let first = round_edges(&m, &[up], 0.2, Round::Chamfer).unwrap();
        let next = [vertex_at(&first, [0.0, 1.0, 1.0]), vertex_at(&first, [0.8, 1.0, 1.0])];
        let small = round_edges(&first, &[next], 0.1, Round::Chamfer).unwrap();
        assert!((volume(&first) - volume(&small) - (0.005 * 0.8 + 0.001 / 6.0)).abs() < 1e-12, "{}", volume(&small));
        assert_solid(&small);
    }

    #[test]
    fn edges_that_meet_both_ends_of_an_earlier_strip_are_refused_where_their_cuts_would_cross() {
        // The two upright edges at the back of a slab are rounded first, then the top and bottom edges between them, which
        // end on those strips at both ends and move the strips' ends toward each other along their lines, d from each end.
        // That is the same as all four at once: each strip is cut by a mitre at both ends, so the length left is its length
        // less twice the distance across the back face, and (area (2 h + 2) - 8 first moment) comes off. On a slab no
        // taller than 2 d the two ends would cross: refused, as all four at once are.
        let d = 0.2;
        for kind in [Round::Chamfer, Round::Fillet { segments: 4 }] {
            let (area, moment) = match kind {
                Round::Chamfer => (d * d / 2.0, d * d * d / 6.0),
                Round::Fillet { segments } => fillet_section(d, segments),
            };
            for h in [0.5, 0.3] {
                let m = prism(&square(), h);
                let upright = |x: f64| [vertex_at(&m, [x, 1.0, 0.0]), vertex_at(&m, [x, 1.0, h])];
                let back = |z: f64| [vertex_at(&m, [0.0, 1.0, z]), vertex_at(&m, [1.0, 1.0, z])];
                let together = round_edges(&m, &[upright(0.0), upright(1.0), back(0.0), back(h)], d, kind);
                let first = round_edges(&m, &[upright(0.0), upright(1.0)], d, kind).unwrap();
                let back = |z: f64| [vertex_at(&first, [d, 1.0, z]), vertex_at(&first, [1.0 - d, 1.0, z])];
                let second = round_edges(&first, &[back(0.0), back(h)], d, kind);
                if h > 2.0 * d {
                    let (together, second) = (together.unwrap(), second.unwrap());
                    assert!((h - volume(&together) - (area * (2.0 * h + 2.0) - 8.0 * moment)).abs() < 1e-12, "{}", volume(&together));
                    assert_solid(&second);
                    assert_same_shape(&second, &together);
                } else {
                    for err in [together.unwrap_err(), second.unwrap_err()] {
                        assert!(err.contains("too large"), "{err}");
                    }
                }
            }
        }
    }

    #[test]
    fn corners_that_cannot_be_joined_are_refused_by_name() {
        // A hexagonal prism's top edge and the upright edge under one end of it: the faces meet square along the one and at
        // 120 degrees along the other, so their strips' ends do not match.
        let hex: Vec<V> = (0..6).map(|k| [(PI / 3.0 * k as f64).cos(), (PI / 3.0 * k as f64).sin(), 0.0]).collect();
        let m = prism(&hex, 2.0);
        let v = vertex_at(&m, [1.0, 0.0, 2.0]);
        let top = [v, vertex_at(&m, [0.5, 3f64.sqrt() / 2.0, 2.0])];
        let up = [v, vertex_at(&m, [1.0, 0.0, 0.0])];
        for kind in [Round::Chamfer, Round::Fillet { segments: 6 }] {
            let err = round_edges(&m, &[top, up], 0.1, kind).unwrap_err();
            assert!(err.contains("different angles"), "{err}");
        }
        // its two top edges there meet alike, so they are mitred
        let other = [v, vertex_at(&m, [0.5, -(3f64.sqrt()) / 2.0, 2.0])];
        assert_solid(&round_edges(&m, &[top, other], 0.1, Round::Fillet { segments: 6 }).unwrap());
        // the inside corner of an L with its upright edge as well: two edges stick out and one goes in
        let l = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let m = prism(&l, 1.5);
        let v = vertex_at(&m, [1.0, 1.0, 1.5]);
        let edges = [[v, vertex_at(&m, [2.0, 1.0, 1.5])], [v, vertex_at(&m, [1.0, 2.0, 1.5])], [v, vertex_at(&m, [1.0, 1.0, 0.0])]];
        let err = round_edges(&m, &edges, 0.1, Round::Chamfer).unwrap_err();
        assert!(err.contains("stick out"), "{err}");
        // still none where more than three edges meet: two edges at a pyramid's apex
        let mut pyramid = Mesh::new();
        for q in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.5, 0.5, 1.0]] {
            pyramid.add_vertex(q);
        }
        pyramid.add_face(vec![0, 3, 2, 1]);
        for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 0)] {
            pyramid.add_face(vec![a, b, 4]);
        }
        let err = round_edges(&pyramid, &[[0, 4], [1, 4]], 0.05, Round::Chamfer).unwrap_err();
        assert!(err.contains("more than three edges"), "{err}");
    }

    #[test]
    fn the_strips_and_corners_are_painted_like_the_faces_they_join() {
        let red = crate::Paint::from([200, 40, 40]);
        let mut m = cube();
        for f in 0..m.faces.len() {
            m.set_color(f, Some(red));
            m.set_layer(f, 2);
            m.set_hidden(f, true);
        }
        let v = vertex_at(&m, [1.0, 1.0, 1.0]);
        let three = [[vertex_at(&m, [0.0, 1.0, 1.0]), v], [vertex_at(&m, [1.0, 0.0, 1.0]), v], [vertex_at(&m, [1.0, 1.0, 0.0]), v]];
        let lone = [vertex_at(&m, [0.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 0.0])];
        for kind in [Round::Chamfer, Round::Fillet { segments: 4 }] {
            let out = round_edges(&m, &[three[0], three[1], three[2], lone], 0.2, kind).unwrap();
            assert!(out.faces.len() > 6);
            for f in 0..out.faces.len() {
                assert_eq!((out.color_of(f), out.layer_of(f), out.hide_flag(f)), (Some(red), 2, true), "face {f}");
            }
        }
        // where the two faces differ, the strip is like one of them
        let mut m = cube();
        let blue = crate::Paint::from([30, 60, 200]);
        let e = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 0.0, 1.0])];
        let sides: Vec<usize> = (0..6).filter(|&f| m.faces[f].contains(&e[0]) && m.faces[f].contains(&e[1])).collect();
        m.set_color(sides[0], Some(red));
        m.set_color(sides[1], Some(blue));
        let out = round_edges(&m, &[e], 0.2, Round::Chamfer).unwrap();
        assert!([Some(red), Some(blue)].contains(&out.color_of(6)));
    }

    /// DAE-90 with DAE-50: an edge that runs on from a rounded one, cut back to where the strip begins, is the same edge: it
    /// keeps its layer, colour, Hide flag and softness. Every edge of a cube is given its own, then one edge, two meeting
    /// in a mitre or three at a corner are rounded: each edge not rounded is one edge still, with what it had.
    #[test]
    fn an_edge_a_strip_cuts_back_keeps_its_layer_colour_hide_flag_and_softness() {
        let mut m = cube();
        let edges = m.edges();
        for (i, &(a, b)) in edges.iter().enumerate() {
            m.set_edge_layer(a, b, i as u16 + 1);
            m.set_edge_color(a, b, Some([i as u8 * 20, 0, 0]));
            m.set_edge_hidden(a, b, i % 2 == 0);
            if i % 3 == 0 {
                m.seams.push([a, b]);
            }
        }
        let soft = |m: &Mesh, a: u32, b: u32| m.seams.iter().any(|&[x, y]| (x, y) == (a, b) || (x, y) == (b, a));
        let what = |m: &Mesh, a: u32, b: u32| (m.edge_layer(a, b), m.edge_color(a, b), m.edge_hide_flag(a, b), soft(m, a, b));
        let v = vertex_at(&m, [1.0, 1.0, 1.0]);
        let three = [[vertex_at(&m, [0.0, 1.0, 1.0]), v], [vertex_at(&m, [1.0, 1.0, 0.0]), v], [vertex_at(&m, [1.0, 0.0, 1.0]), v]];
        for rounded in [&three[..1], &three[..2], &three[..]] {
            for kind in [Round::Chamfer, Round::Fillet { segments: 4 }] {
                let out = round_edges(&m, rounded, 0.2, kind).unwrap();
                let mut seams: Vec<[u32; 2]> = out.seams.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
                let n = seams.len();
                seams.sort_unstable();
                seams.dedup();
                assert_eq!(seams.len(), n, "each soft edge once ({kind:?})");
                for &(a, b) in edges.iter().filter(|&&(a, b)| !rounded.iter().any(|e| e.contains(&a) && e.contains(&b))) {
                    let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
                    let on = |x: u32| {
                        let (d, r) = (sub(q, p), sub(out.positions[x as usize], p));
                        let t = dot(r, d) / dot(d, d);
                        (-1e-9..=1.0 + 1e-9).contains(&t) && len(sub(r, scale(d, t))) < 1e-9
                    };
                    let now: Vec<(u32, u32)> = out.edges().into_iter().filter(|&(x, y)| on(x) && on(y)).collect();
                    assert_eq!(now.len(), 1, "{p:?}-{q:?} with {} rounded ({kind:?}): {now:?}", rounded.len());
                    let (x, y) = now[0];
                    assert_eq!(what(&out, x, y), what(&m, a, b), "{p:?}-{q:?} with {} rounded ({kind:?})", rounded.len());
                }
            }
        }
    }
}
