//! Chamfer and Fillet: the edges of a closed solid cut off flat or rounded.
//!
//! An edge between two planar faces is replaced by a strip. A chamfer is one flat quad between the two lines that lie
//! `distance` from the edge, measured across each face. A fillet is a rounded strip: the arc of a cylinder of the given
//! radius that touches both faces, drawn as equal straight segments (so the curve recogniser in [`crate::curve`] reads
//! the strip's outline on the end faces as one arc), with the edges across it soft so it shades smooth. It works on
//! convex edges (material comes off) and concave ones (material is added). The faces at the ends of the edge are cut
//! along the strip's outline; the end faces need not be square to the edge.
//!
//! Each edge must border exactly two planar faces and join the rest of the solid at both ends through exactly one more
//! face each (three edges meet there). Edges selected together must not share a corner: round them one at a time.

use crate::imprint::face_plane;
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
fn unit(a: V) -> Option<V> {
    let l = dot(a, a).sqrt();
    (l > 1e-12).then(|| scale(a, 1.0 / l))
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

/// One edge's work, worked out from the mesh as it was.
struct Plan {
    /// The edge's ends, `a` to `b` as the first face runs it.
    a: u32,
    b: u32,
    /// Faces: along the edge a to b, the same edge b to a, the end face at a, the end face at b.
    f1: usize,
    f2: usize,
    ga: usize,
    hb: usize,
    /// Profile points from the first face to the second, at each end (in the end faces' planes).
    pa: Vec<V>,
    pb: Vec<V>,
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

/// Replaces the run `old` (consecutive in the ring) with `new`.
fn splice(ring: &mut Vec<u32>, old: &[u32], new: &[u32]) {
    let i = position(ring, old[0]).expect("the corner is in the ring");
    ring.rotate_left(i);
    ring.splice(0..old.len(), new.iter().copied());
}

/// `mesh` with the `edges` (vertex pairs) chamfered or filleted by `size` (the distance across each face, or the radius).
/// Fails, naming the reason, when an edge cannot be cut: it is not between two planar faces of a solid, a corner joins more
/// than three edges, two selected edges share a corner, or the size is too large for the faces.
pub fn round_edges(mesh: &Mesh, edges: &[[u32; 2]], size: f64, kind: Round) -> Result<Mesh, String> {
    let what = kind.name();
    if !(size.is_finite() && size > 0.0) {
        return Err(format!("The {what} must be more than zero."));
    }
    let segments = match kind {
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
    let mut corners = HashSet::new();
    for &[a, b] in &edges {
        if !corners.insert(a) || !corners.insert(b) {
            return Err("Selected edges meet at a corner: round them one at a time.".into());
        }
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
    let mut plans = Vec::new();
    // cuts along an existing edge: (from, to) -> how far along it (0..1)
    let mut cuts: HashMap<(u32, u32), f64> = HashMap::new();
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
        let cos_phi = dot(u1, u2).clamp(-1.0, 1.0);
        let phi = cos_phi.acos();
        let eps = 1f64.to_radians();
        if phi < eps || phi > std::f64::consts::PI - eps {
            return Err(format!("The edge {x}-{y} is between faces that lie (nearly) in one plane, so there is nothing to round."));
        }
        // the profile in the plane square to the edge, from the first face to the second, about `at`
        let profile = |at: V| -> Vec<V> {
            match kind {
                Round::Chamfer => vec![add(at, scale(u1, size)), add(at, scale(u2, size))],
                Round::Fillet { .. } => {
                    let tangent = size / (phi / 2.0).tan();
                    let centre = add(at, scale(unit(add(u1, u2)).expect("not opposite"), size / (phi / 2.0).sin()));
                    let (w1, w2) = (sub(add(at, scale(u1, tangent)), centre), sub(add(at, scale(u2, tangent)), centre));
                    let sweep = std::f64::consts::PI - phi;
                    (0..=segments)
                        .map(|k| {
                            let s = k as f64 / segments as f64;
                            let (c1, c2) = (((1.0 - s) * sweep).sin(), (s * sweep).sin());
                            add(centre, scale(add(scale(w1, c1), scale(w2, c2)), 1.0 / sweep.sin()))
                        })
                        .collect()
                }
            }
        };
        // slid along the edge into the end face's plane
        let onto = |ps: Vec<V>, at: V, normal: V| -> Result<Vec<V>, String> {
            let along = dot(e, normal);
            if along.abs() < 1e-9 {
                return Err(format!("The edge {x}-{y}: an end face lies along the edge."));
            }
            Ok(ps.into_iter().map(|p| add(p, scale(e, dot(sub(at, p), normal) / along))).collect())
        };
        let pa = onto(profile(pos(a)), pos(a), ng)?;
        let pb = onto(profile(pos(b)), pos(b), nh)?;
        // each end of the profile must land inside the end face's edges it meets
        let mut reach = |from: u32, to: u32, p: V, face: usize| -> Result<(), String> {
            let d = sub(pos(to), pos(from));
            let t = dot(sub(p, pos(from)), d) / dot(d, d);
            if !(1e-9..1.0 - 1e-6).contains(&t) {
                return Err(format!("The {what} is too large: the cut at the edge {x}-{y} runs past the end of an edge of face {face}."));
            }
            cuts.insert((from, to), t);
            Ok(())
        };
        reach(a, p1, pa[0], ga)?;
        reach(a, p2, pa[segments], ga)?;
        reach(b, q1, pb[0], hb)?;
        reach(b, q2, pb[segments], hb)?;
        plans.push(Plan { a, b, f1, f2, ga, hb, pa, pb });
    }
    // the cuts from both ends of one edge must not meet
    if cuts.iter().any(|(&(from, to), &t)| cuts.get(&(to, from)).is_some_and(|&u| t + u > 1.0 - 1e-6)) {
        return Err(format!("The {what} is too large: cuts from the two ends of an edge would meet."));
    }
    let mut out = mesh.clone();
    for plan in &plans {
        let Plan { a, b, f1, f2, ga, hb, .. } = *plan;
        // the edge's own ends become the first corner of each profile; the rest are new
        let mut a_ids = vec![a];
        let mut b_ids = vec![b];
        out.positions[a as usize] = plan.pa[0];
        out.positions[b as usize] = plan.pb[0];
        for k in 1..=segments {
            a_ids.push(out.add_vertex(plan.pa[k]));
            b_ids.push(out.add_vertex(plan.pb[k]));
        }
        let (a_first, b_first) = (a_ids[0], b_ids[0]);
        let (a_last, b_last) = (a_ids[segments], b_ids[segments]);
        // the first face runs a_first to b_first, the second b_last to a_last, the end faces along the profile
        let (mut ring1, mut ring2) = (out.faces[f1].clone(), out.faces[f2].clone());
        splice(&mut ring1, &[a, b], &[a_first, b_first]);
        splice(&mut ring2, &[b, a], &[b_last, a_last]);
        out.faces[f1] = ring1;
        out.faces[f2] = ring2;
        let along_a: Vec<u32> = a_ids.iter().rev().copied().collect();
        let mut ring_a = out.faces[ga].clone();
        splice(&mut ring_a, &[a], &along_a);
        out.faces[ga] = ring_a;
        let mut ring_b = out.faces[hb].clone();
        splice(&mut ring_b, &[b], &b_ids);
        out.faces[hb] = ring_b;
        for k in 0..segments {
            out.faces.push(vec![b_ids[k], a_ids[k], a_ids[k + 1], b_ids[k + 1]]);
        }
        if matches!(kind, Round::Fillet { .. }) {
            // smooth across the strip, tangent edges included
            out.seams.extend((0..=segments).map(|k| [a_ids[k].min(b_ids[k]), a_ids[k].max(b_ids[k])]));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::curve_through;
    use crate::inspect::inspect;
    use crate::HalfEdgeMesh;
    use std::f64::consts::PI;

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

    fn len(a: V) -> f64 {
        dot(a, a).sqrt()
    }

    fn volume(m: &Mesh) -> f64 {
        let h = HalfEdgeMesh::from_mesh(m).unwrap();
        assert!(h.is_closed(), "closed");
        h.signed_volume()
    }

    fn assert_solid(m: &Mesh) {
        let r = inspect(m, 1e-9);
        assert!(r.issues.is_empty(), "{}", r.summary());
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
        // two edges at one corner
        let e2 = [vertex_at(&m, [1.0, 0.0, 0.0]), vertex_at(&m, [1.0, 1.0, 0.0])];
        assert!(round_edges(&m, &[e, e2], 0.1, Round::Chamfer).unwrap_err().contains("corner"));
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
}
