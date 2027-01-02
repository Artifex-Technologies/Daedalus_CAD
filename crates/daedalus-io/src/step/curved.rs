//! Faces on curved surfaces read from STEP, made into triangles: cylinders, cones, spheres and tori; surfaces of revolution
//! and of linear extrusion; B-spline surfaces, rational ones too; and surfaces offset from any of these.
//!
//! Every surface is a point S(u, v) of two numbers: on a surface of revolution u is the angle about the axis and v runs
//! along it (or is the latitude, or the angle round a torus's tube); on a B-spline they are its own parameters. A face's
//! loops are put on that (u, v) plane, where the face is flat: each corner found there (in closed form on the elementary
//! surfaces, by Newton's method from the nearest of a grid of points on the others), the loops unwrapped (an angle must not
//! jump a whole turn between neighbouring corners; where a loop passes a pole, as at the top of a sphere, it goes along the
//! pole the way that keeps the face on its left, and where it passes the point a B-spline patch is gathered to on a u side
//! and a v side, round the patch's edge along the sides gathered there, the way that keeps the face on its left where both
//! ways are), a loop that goes once round the axis closed through the pole or joined to the loop at the other end of a
//! band, one that goes once round a torus's tube joined to the loop across from it, and a face with no loop round it (a
//! whole sphere or torus, a patch gathered to one point all round) taken whole. On a surface that closes on itself the
//! loops' way round says which side of them the face is, but the face lies inside the loop the file marks as its outer
//! bound whichever way that loop runs, as on a plane (the caller notes it when the loop ran against the face; given no
//! outer bound, it is read as the face's sense says, which the caller does when the shell round the face shows the face is
//! the larger side, as a sphere with one hole). A surface that closes on itself is cut open along a line no hole and no
//! loop crosses, so a hole across u = 0 stays one hole. A Delaunay triangulation is made of the corners and of a grid of
//! points inside (as Daedalus draws a sphere: the normal turns 1/24 of a turn from one grid line to the next; along a way
//! the surface does not curve, the lines are at the heights of the loops' corners), every edge of the loops is made an edge
//! of it, and the triangles outside the face or in a hole are dropped. Every triangle's corners lie on the true surface, so
//! a cylinder comes out as the prism a circle drawn in segments makes. A face with no loops of its own on a rectangular
//! trim is the part of the surface between the trim's values, made the same way.
//!
//! No face is guessed: when the loops do not make a face the triangulation can fill (a loop round the axis and the tube at
//! once, a corner off the surface), the reason is returned and the caller names the face.

use super::nurbs;
use super::{across, cross, dot, length, plus, sub, times, unit, V3, X, Z};
use daedalus_core::Mesh;
use std::collections::HashSet;
use std::f64::consts::{PI, TAU};

/// Segments in a whole turn: of the grid inside a face, and of a B-spline edge, as many as circles are drawn with.
const TURN: f64 = 24.0;
/// The most grid lines across a face each way, however much its surface winds.
const MAX_LINES: f64 = 48.0;

/// The angle between two unit vectors.
fn angle(a: V3, b: V3) -> f64 {
    length(cross(a, b)).atan2(dot(a, b))
}

// ---------------------------------------------------------------------------------------------------------------------
// Curves

#[derive(Clone, Debug)]
enum Path {
    /// p + t d
    Line { p: V3, d: V3 },
    /// c + r1 cos t x + r2 sin t y: an ellipse, a circle when r1 = r2
    Conic { c: V3, x: V3, y: V3, r1: f64, r2: f64 },
    /// A B-spline, and how much of t it starts again after when it ends where it starts.
    Spline(nurbs::Curve, Option<f64>),
}

/// A curve as a surface of revolution turns it, an extrusion moves it or an edge runs along it: a path and the part of the
/// path's parameter t the curve is, maybe run backwards.
#[derive(Clone, Debug)]
pub(super) struct Curve {
    path: Path,
    lo: f64,
    hi: f64,
    /// The curve is the whole of a closed path (a circle, a B-spline that ends where it starts).
    closed: bool,
    /// -1 when the curve runs against its path: its own parameter is then -t.
    sign: f64,
}

impl Curve {
    pub fn line(p: V3, d: V3) -> Option<Curve> {
        (length(d) > 0.0).then_some(Curve { path: Path::Line { p, d }, lo: f64::NEG_INFINITY, hi: f64::INFINITY, closed: false, sign: 1.0 })
    }

    pub fn conic(c: V3, x: V3, y: V3, r1: f64, r2: f64) -> Option<Curve> {
        (r1 > 0.0 && r2 > 0.0).then_some(Curve { path: Path::Conic { c, x, y, r1, r2 }, lo: 0.0, hi: TAU, closed: true, sign: 1.0 })
    }

    pub fn spline(b: nurbs::Curve) -> Curve {
        let (lo, hi) = b.range();
        let pts: Vec<V3> = b.points().collect();
        let closed = length(sub(b.eval(lo).0, b.eval(hi).0)) <= 1e-9 * spread(&pts);
        Curve { path: Path::Spline(b, closed.then_some(hi - lo)), lo, hi, closed, sign: 1.0 }
    }

    /// The part of the curve from `a` to `b` (its own parameter), running along it or against it; None when that is no
    /// part of it.
    pub fn trimmed(self, a: f64, b: f64, along: bool) -> Option<Curve> {
        if !(a.is_finite() && b.is_finite()) {
            return None;
        }
        let (ta, tb) = (self.sign * a, self.sign * b);
        // the way the path's parameter runs along the trimmed curve
        let up = along == (self.sign > 0.0);
        let (lo, hi, closed) = match self.period() {
            Some(p) => {
                let span = if up { (tb - ta).rem_euclid(p) } else { (ta - tb).rem_euclid(p) };
                let whole = span == 0.0;
                let span = if whole { p } else { span };
                if up {
                    (ta, ta + span, whole)
                } else {
                    (ta - span, ta, whole)
                }
            }
            None => (ta.min(tb).max(self.lo), ta.max(tb).min(self.hi), false),
        };
        (lo < hi).then_some(Curve { lo, hi, closed, sign: if up { 1.0 } else { -1.0 }, ..self })
    }

    /// The curve's own parameter's range.
    fn range(&self) -> (f64, f64) {
        if self.sign > 0.0 {
            (self.lo, self.hi)
        } else {
            (-self.hi, -self.lo)
        }
    }

    fn period(&self) -> Option<f64> {
        self.closed.then_some(self.hi - self.lo)
    }

    fn is_line(&self) -> bool {
        matches!(self.path, Path::Line { .. })
    }

    /// The point at t (the curve's own parameter) and the derivative there.
    fn eval(&self, s: f64) -> (V3, V3) {
        let t = self.sign * s;
        let (q, d) = match &self.path {
            Path::Line { p, d } => (plus(*p, times(*d, t)), *d),
            Path::Conic { c, x, y, r1, r2 } => {
                let (sn, cs) = t.sin_cos();
                (plus(*c, plus(times(*x, r1 * cs), times(*y, r2 * sn))), plus(times(*x, -r1 * sn), times(*y, r2 * cs)))
            }
            Path::Spline(b, cycle) => {
                let t = match cycle {
                    Some(p) => b.range().0 + (t - b.range().0).rem_euclid(*p),
                    None => t,
                };
                b.eval(t)
            }
        };
        (q, times(d, self.sign))
    }

    pub fn at(&self, t: f64) -> V3 {
        self.eval(t).0
    }

    /// Parameters spread along the curve to start a search from (none on a line, where one step finds the place).
    fn seeds(&self) -> Vec<f64> {
        let n = match &self.path {
            Path::Line { .. } => return Vec::new(),
            Path::Conic { .. } => 48,
            Path::Spline(b, _) => (8 * b.spans()).clamp(16, 512),
        };
        let (lo, hi) = self.range();
        (0..=n).map(|i| lo + (hi - lo) * i as f64 / n as f64).collect()
    }

    /// The parameter where `r` (a miss and how it changes along t, from the point and derivative there) comes nearest to
    /// nothing: from the best of the curve's seeds and `extra`, by Gauss-Newton steps kept on the curve.
    fn nearest(&self, extra: &[f64], r: impl Fn(V3, V3) -> (V3, V3)) -> f64 {
        let (lo, hi) = self.range();
        let keep = |t: f64| if self.closed { t } else { t.clamp(lo, hi) };
        let miss = |t: f64| {
            let (q, d) = self.eval(t);
            let e = r(q, d).0;
            dot(e, e)
        };
        let starts = self.seeds().into_iter().chain(extra.iter().map(|&t| keep(t)));
        let mut t = starts.min_by(|&a, &b| miss(a).total_cmp(&miss(b))).unwrap_or(0.0);
        for _ in 0..60 {
            let (q, d) = self.eval(t);
            let (e, de) = r(q, d);
            let (f, dd) = (dot(e, e), dot(de, de));
            if !(f > 0.0 && dd > 0.0) {
                break;
            }
            // a step that does not come nearer is halved
            let mut step = -dot(e, de) / dd;
            let mut next = None;
            for _ in 0..30 {
                let n = keep(t + step);
                if miss(n) < f {
                    next = Some(n);
                    break;
                }
                step /= 2.0;
            }
            let Some(n) = next else { break };
            let done = (n - t).abs() <= 1e-15 * (1.0 + t.abs());
            t = n;
            if done {
                break;
            }
        }
        t
    }

    /// The parameter of the point on the curve nearest `q`.
    pub fn param_of(&self, q: V3) -> f64 {
        self.nearest(&[0.0], |x, dx| (sub(x, q), dx))
    }

    /// A length the curve is big by (a line: its step).
    fn size(&self) -> f64 {
        match &self.path {
            Path::Line { d, .. } => length(*d),
            _ => spread(&self.seeds().into_iter().map(|t| self.at(t)).collect::<Vec<V3>>()),
        }
    }

    /// The points along an edge on the curve from `ps` to `pe` (`along`: the way the curve runs; `closed`: once round from
    /// `ps` back to it), between them: as many as keep the curve turning at most 1/24 of a turn from one to the next, as a
    /// circle is drawn. A straight curve has none.
    pub fn edge_points(&self, ps: V3, pe: V3, along: bool, closed: bool) -> Vec<V3> {
        let ta = self.param_of(ps);
        let (t0, t1) = match (self.period(), closed) {
            (Some(p), true) => (ta, if along { ta + p } else { ta - p }),
            (None, true) => {
                let (lo, hi) = self.range();
                if along {
                    (lo, hi)
                } else {
                    (hi, lo)
                }
            }
            (Some(p), false) => {
                let tb = self.param_of(pe);
                (ta, if along { ta + (tb - ta).rem_euclid(p) } else { ta - (ta - tb).rem_euclid(p) })
            }
            (None, false) => (ta, self.param_of(pe)),
        };
        self.between(t0, t1)
    }

    /// The points along the curve's whole length, from its start to its end (once round from its start when it closes, its
    /// start not given twice), as an edge along it is drawn; and whether it closes. None for a curve with no ends (a line).
    pub fn run(&self) -> Option<(Vec<V3>, bool)> {
        let (lo, hi) = self.range();
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let mut pts = vec![self.at(lo)];
        pts.extend(self.between(lo, hi));
        if !self.closed {
            pts.push(self.at(hi));
        }
        Some((pts, self.closed))
    }

    /// The points between parameters `t0` and `t1`: as many as keep the curve turning at most 1/24 of a turn from one to
    /// the next, and every corner it turns there.
    fn between(&self, t0: f64, t1: f64) -> Vec<V3> {
        // the turning is summed over small steps, 64 to each span of a B-spline (256 to 8192 in all), shared out among the
        // stretches between its corners (256 at least to each)
        let spans = match &self.path {
            Path::Spline(b, _) => b.spans(),
            _ => 1,
        };
        let m = (64 * spans).clamp(256, 8192);
        let steps = |a: f64, b: f64| if t1 == t0 { m } else { ((m as f64 * (b - a) / (t1 - t0)).ceil() as usize).clamp(256, m) };
        let mut pts = Vec::new();
        let mut from = t0;
        for c in self.corners(t0, t1) {
            pts.extend(self.smooth(from, c, steps(from, c)));
            pts.push(self.at(c));
            from = c;
        }
        pts.extend(self.smooth(from, t1, steps(from, t1)));
        pts
    }

    /// The parameters strictly between `t0` and `t1` (either way round) where the curve turns a corner, in order from `t0`:
    /// a B-spline's joins (and, on a closed one, where it starts again) whose ways in and out differ.
    fn corners(&self, t0: f64, t1: f64) -> Vec<f64> {
        let Path::Spline(b, cycle) = &self.path else { return Vec::new() };
        let (lo, hi) = (t0.min(t1), t0.max(t1));
        let (a, z) = b.range();
        let e = 1e-9 * (z - a);
        let mut joins = b.joins();
        if cycle.is_some() {
            joins.push(a);
        }
        let mut out = Vec::new();
        for k in joins {
            // its place in the curve's own parameter, and on a closed curve every turn of it
            let s = self.sign * k;
            let places: Vec<f64> = match cycle {
                Some(p) => (((lo - s) / p).floor() as i64..=((hi - s) / p).ceil() as i64).map(|n| s + n as f64 * p).collect(),
                None => vec![s],
            };
            out.extend(places.into_iter().filter(|&x| x > lo + e && x < hi - e));
        }
        out.retain(|&s| match (unit(self.eval(s - e).1), unit(self.eval(s + e).1)) {
            (Some(into), Some(out)) => angle(into, out) > 1e-4,
            _ => true,
        });
        out.sort_by(f64::total_cmp);
        out.dedup();
        if t1 < t0 {
            out.reverse();
        }
        out
    }

    /// The points between `t0` and `t1` on a stretch with no corner, at equal steps of its turning (summed over `m` small
    /// steps).
    fn smooth(&self, t0: f64, t1: f64, m: usize) -> Vec<V3> {
        // the turning, summed over small steps, cut into equal parts
        let ts: Vec<f64> = (0..=m).map(|i| t0 + (t1 - t0) * i as f64 / m as f64).collect();
        // its ways at its ends from just inside them, where a corner the stretch ends at does not count
        let nudge = (t1 - t0) * 1e-9;
        let inside = |i: usize| match i {
            0 => ts[0] + nudge,
            _ if i == m => ts[m] - nudge,
            _ => ts[i],
        };
        let dirs: Vec<Option<V3>> = (0..=m).map(|i| unit(self.eval(inside(i)).1)).collect();
        let mut turned = vec![0.0];
        for i in 1..=m {
            let a = match (dirs[i - 1], dirs[i]) {
                (Some(a), Some(b)) => angle(a, b),
                _ => 0.0,
            };
            turned.push(turned[i - 1] + a);
        }
        let total = turned[m];
        let n = (total / (TAU / TURN) - 1e-6).ceil().max(1.0) as usize;
        (1..n)
            .map(|k| {
                let want = total * k as f64 / n as f64;
                let i = turned.partition_point(|&x| x < want).clamp(1, m);
                let gap = turned[i] - turned[i - 1];
                let f = if gap > 0.0 { (want - turned[i - 1]) / gap } else { 0.0 };
                self.at(ts[i - 1] + f * (ts[i] - ts[i - 1]))
            })
            .collect()
    }
}

/// The diagonal of the points' bounding box.
pub(super) fn spread(pts: &[V3]) -> f64 {
    let Some(&first) = pts.first() else { return 0.0 };
    let (mut lo, mut hi) = (first, first);
    for p in pts {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    length(sub(hi, lo))
}

// ---------------------------------------------------------------------------------------------------------------------
// Surfaces

#[derive(Clone, Debug)]
pub(super) enum Kind {
    Cylinder {
        r: f64,
    },
    /// Radius `r` where v is 0, growing by `tan` for each unit of v along the axis.
    Cone {
        r: f64,
        tan: f64,
    },
    Sphere {
        r: f64,
    },
    Torus {
        major: f64,
        minor: f64,
    },
    /// A curve turned round the axis: u the angle, v the curve's parameter.
    Revolution(Curve),
    /// A curve moved along a vector: u the curve's parameter, v how many times the vector.
    Extrusion(Curve, V3),
    /// A B-spline surface, u and v its own parameters.
    Spline(Box<Patch>),
    /// A surface moved along its normal by a distance, its parameters its own.
    Offset(Box<Surface>, f64),
}

/// A curved surface: its kind, and its axes (`z` the axis) where it has them.
#[derive(Clone, Debug)]
pub(super) struct Surface {
    o: V3,
    x: V3,
    y: V3,
    z: V3,
    kind: Kind,
    /// A length the surface is big by, for what counts as the same point.
    size: f64,
}

/// A B-spline surface with what finding points on it needs.
#[derive(Clone, Debug)]
pub(super) struct Patch {
    net: nurbs::Surface,
    /// Points on a grid over the patch, (u, v) and the point, to start Newton's method from.
    seeds: Vec<([f64; 2], V3)>,
    /// How much of u and of v the patch starts again after, when its two edges across that way meet.
    period: [Option<f64>; 2],
    /// Where an end of v closes to a point (a pole, where u has no value): that v and the point; the low end, the high.
    poles: [Option<(f64, V3)>; 2],
    /// Where sides across u and across v close to a point.
    gathered: Option<Gathered>,
    /// Turned a quarter from the file's net: its u the file's v, its v the file's u run backwards.
    turned: bool,
}

/// Where a patch's sides close to a point when one across u does and one across v does too (all then meet at that point,
/// at a corner they share): the point, and which sides, in order round the patch counter-clockwise from the low end of v
/// (v low, u high, v high, u low).
#[derive(Clone, Debug)]
pub(super) struct Gathered {
    at: V3,
    sides: [bool; 4],
}

/// The point that points are, when they are all one (within `tol`).
fn one_point(mut pts: impl Iterator<Item = V3>, tol: f64) -> Option<V3> {
    let first = pts.next()?;
    pts.all(|q| length(sub(q, first)) <= tol).then_some(first)
}

impl Patch {
    /// The patch and a length it is big by; None when it has no size. A patch that closes to a point at an end of u (and
    /// at no end of v) is turned a quarter first, so that every pole is at an end of v; one that closes to a point at ends
    /// both ways has them gathered there instead.
    fn new(net: nurbs::Surface) -> Option<(Patch, f64)> {
        let [nu, nv] = net.counts();
        let pts: Vec<V3> = (0..nu).flat_map(|i| (0..nv).map(move |j| (i, j))).map(|(i, j)| net.point(i, j)).collect();
        let size = spread(&pts);
        if !(size > 0.0 && size.is_finite()) {
            return None;
        }
        let tol = 1e-7 * size;
        // the points along an edge of the patch: at u = `at` (along v) when `u`, else at v = `at`
        let edge = |net: &nurbs::Surface, u: bool, at: f64| -> Vec<V3> {
            let [(u0, u1), (v0, v1)] = net.ranges();
            (0..=8)
                .map(|k| {
                    let f = k as f64 / 8.0;
                    if u {
                        net.eval(at, v0 + (v1 - v0) * f).0
                    } else {
                        net.eval(u0 + (u1 - u0) * f, at).0
                    }
                })
                .collect()
        };
        let ends = |net: &nurbs::Surface, u: bool| {
            let [(u0, u1), (v0, v1)] = net.ranges();
            let (a, b) = if u { (u0, u1) } else { (v0, v1) };
            [one_point(edge(net, u, a).into_iter(), tol), one_point(edge(net, u, b).into_iter(), tol)]
        };
        let (across_u, across_v) = (ends(&net, true), ends(&net, false));
        let gathered = match (across_u.iter().flatten().next(), across_v.iter().flatten().next()) {
            (Some(&at), Some(_)) => {
                Some(Gathered { at, sides: [across_v[0].is_some(), across_u[1].is_some(), across_v[1].is_some(), across_u[0].is_some()] })
            }
            _ => None,
        };
        let turned = gathered.is_none() && across_u.iter().any(Option::is_some) && across_v.iter().all(Option::is_none);
        let net = if turned { net.turned() } else { net };
        let [(u0, u1), (v0, v1)] = net.ranges();
        let poles = match gathered {
            Some(_) => [None, None],
            None => {
                let e = ends(&net, false);
                [e[0].map(|p| (v0, p)), e[1].map(|p| (v1, p))]
            }
        };
        // two edges across that meet, neither closed to a point
        let meets = |a: Vec<V3>, b: Vec<V3>| {
            one_point(a.iter().copied(), tol).is_none() && a.iter().zip(&b).all(|(p, q)| length(sub(*p, *q)) <= tol)
        };
        let period = [
            meets(edge(&net, true, u0), edge(&net, true, u1)).then_some(u1 - u0),
            meets(edge(&net, false, v0), edge(&net, false, v1)).then_some(v1 - v0),
        ];
        let [su, sv] = net.spans();
        let (ns, nt) = ((4 * su + 1).clamp(9, 49), (4 * sv + 1).clamp(9, 49));
        let mut seeds = Vec::with_capacity(ns * nt);
        for i in 0..ns {
            for j in 0..nt {
                let uv = [u0 + (u1 - u0) * i as f64 / (ns - 1) as f64, v0 + (v1 - v0) * j as f64 / (nt - 1) as f64];
                let p = net.eval(uv[0], uv[1]).0;
                // none where sides are gathered, where the patch has no direction to set off in
                if gathered.as_ref().is_none_or(|g| length(sub(p, g.at)) > tol) {
                    seeds.push((uv, p));
                }
            }
        }
        Some((Patch { net, seeds, period, poles, gathered, turned }, size))
    }

    /// The point at (u, v) and the derivatives there; u or v round again where the patch starts again.
    fn eval(&self, u: f64, v: f64) -> (V3, V3, V3) {
        let [(u0, _), (v0, _)] = self.net.ranges();
        let round = |x: f64, lo: f64, p: Option<f64>| p.map_or(x, |p| lo + (x - lo).rem_euclid(p));
        self.net.eval(round(u, u0, self.period[0]), round(v, v0, self.period[1]))
    }

    /// The (u, v) nearest `p`: Newton's method (Gauss-Newton) from the nearest seed, kept on the patch; u None at a pole.
    fn closest(&self, p: V3, tol: f64) -> (Option<f64>, f64) {
        for (v, q) in self.poles.iter().flatten() {
            if length(sub(*q, p)) <= tol {
                return (None, *v);
            }
        }
        let [(u0, u1), (v0, v1)] = self.net.ranges();
        let miss = |uv: [f64; 2]| {
            let e = sub(self.eval(uv[0], uv[1]).0, p);
            dot(e, e)
        };
        let keep = |uv: [f64; 2]| {
            [
                if self.period[0].is_some() { uv[0] } else { uv[0].clamp(u0, u1) },
                if self.period[1].is_some() { uv[1] } else { uv[1].clamp(v0, v1) },
            ]
        };
        let near = |s: &([f64; 2], V3)| {
            let e = sub(s.1, p);
            dot(e, e)
        };
        let mut uv = self.seeds.iter().min_by(|a, b| near(a).total_cmp(&near(b))).map_or([u0, v0], |s| s.0);
        for _ in 0..60 {
            let (s, su, sv) = self.eval(uv[0], uv[1]);
            let r = sub(s, p);
            let f = dot(r, r);
            let (g, h) = (dot(r, su), dot(r, sv));
            // held off a little where the derivatives are near parallel or nothing (close to a pole)
            let damp = 1e-12 * (dot(su, su) + dot(sv, sv));
            let (a, b, c) = (dot(su, su) + damp, dot(su, sv), dot(sv, sv) + damp);
            let det = a * c - b * b;
            if !(f > 0.0 && det > 0.0) {
                break;
            }
            let (mut du, mut dv) = (-(c * g - b * h) / det, -(a * h - b * g) / det);
            let mut next = None;
            for _ in 0..30 {
                let n = keep([uv[0] + du, uv[1] + dv]);
                if miss(n) < f {
                    next = Some(n);
                    break;
                }
                du /= 2.0;
                dv /= 2.0;
            }
            let Some(n) = next else { break };
            let done = (n[0] - uv[0]).abs() <= 1e-15 * (u1 - u0) && (n[1] - uv[1]).abs() <= 1e-15 * (v1 - v0);
            uv = n;
            if done {
                break;
            }
        }
        (Some(uv[0]), uv[1])
    }
}

/// The unit normal from the two derivatives, None where they do not span a plane (at a pole, where one is nothing).
fn normal_of(su: V3, sv: V3) -> Option<V3> {
    let (a, b) = (length(su), length(sv));
    let n = cross(su, sv);
    if length(n) > 1e-10 * a * b && a > 1e-10 * b && b > 1e-10 * a {
        unit(n)
    } else {
        None
    }
}

impl Surface {
    /// A cylinder, cone, sphere or torus on its axes (`z` the axis).
    pub fn elementary(o: V3, x: V3, y: V3, z: V3, kind: Kind) -> Surface {
        let size = match kind {
            Kind::Cylinder { r } | Kind::Cone { r, .. } | Kind::Sphere { r } => r,
            Kind::Torus { major, minor } => major + minor,
            _ => 0.0,
        };
        Surface { o, x, y, z, kind, size }
    }

    /// `curve` turned round the axis through `o` along the unit vector `z`; None for a line at right angles to the axis,
    /// which turns into a flat ring its parameter covers twice.
    pub fn revolution(o: V3, z: V3, curve: Curve) -> Option<Surface> {
        if let Path::Line { d, .. } = curve.path {
            if dot(d, z).abs() <= 1e-9 * length(d) {
                return None;
            }
        }
        let x = across(X, z);
        // the curve's size and the circle its farthest point turns round on
        let flat = |w: V3| sub(w, times(z, dot(w, z)));
        let far = curve.seeds().into_iter().map(|t| length(flat(sub(curve.at(t), o)))).fold(0.0, f64::max);
        let size = curve.size() + 2.0 * far;
        Some(Surface { o, x, y: cross(z, x), z, kind: Kind::Revolution(curve), size })
    }

    /// `curve` moved along `along`; None for a line along it, which sweeps out nothing.
    pub fn extrusion(curve: Curve, along: V3) -> Option<Surface> {
        let n = unit(along)?;
        if let Path::Line { d, .. } = curve.path {
            if length(cross(d, n)) <= 1e-9 * length(d) {
                return None;
            }
        }
        let size = curve.size() + length(along);
        Some(Surface { o: [0.0; 3], x: X, y: cross(Z, X), z: Z, kind: Kind::Extrusion(curve, along), size })
    }

    pub fn spline(net: nurbs::Surface) -> Option<Surface> {
        let (patch, size) = Patch::new(net)?;
        Some(Surface { o: [0.0; 3], x: X, y: cross(Z, X), z: Z, kind: Kind::Spline(Box::new(patch)), size })
    }

    /// This surface moved along its normal by `d`: an elementary one stays one (a sphere grows), None when it would turn
    /// inside out.
    pub fn offset(self, d: f64) -> Option<Surface> {
        if !d.is_finite() {
            return None;
        }
        let grown = |r: f64| (r > 0.0).then_some(r);
        let kind = match self.kind {
            Kind::Cylinder { r } => Kind::Cylinder { r: grown(r + d)? },
            Kind::Sphere { r } => Kind::Sphere { r: grown(r + d)? },
            Kind::Torus { major, minor } => Kind::Torus { major, minor: grown(minor + d).filter(|m| *m < major)? },
            // along a normal that leans back by the half angle: the same cone, wider at the placement
            Kind::Cone { r, tan } => Kind::Cone { r: Some(r + d * tan.hypot(1.0)).filter(|r| *r >= 0.0)?, tan },
            Kind::Offset(basis, e) => return Some(if e + d == 0.0 { *basis } else { basis.offset_by(e + d) }),
            kind => return Some(Surface { kind, ..self }.offset_by(d)),
        };
        Some(Surface::elementary(self.o, self.x, self.y, self.z, kind))
    }

    fn offset_by(self, d: f64) -> Surface {
        let size = self.size + d.abs();
        Surface { o: self.o, x: self.x, y: self.y, z: self.z, kind: Kind::Offset(Box::new(self), d), size }
    }

    /// What faces on it are called in a message.
    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Cylinder { .. } => "cylinders",
            Kind::Cone { .. } => "cones",
            Kind::Sphere { .. } => "spheres",
            Kind::Torus { .. } => "tori",
            Kind::Revolution(_) => "surfaces of revolution",
            Kind::Extrusion(..) => "surfaces of linear extrusion",
            Kind::Spline(_) => "B-spline surfaces",
            Kind::Offset(..) => "offset surfaces",
        }
    }

    fn elementary_kind(&self) -> bool {
        matches!(self.kind, Kind::Cylinder { .. } | Kind::Cone { .. } | Kind::Sphere { .. } | Kind::Torus { .. })
    }

    /// The unit vector away from the axis at angle `u`.
    fn radial(&self, u: f64) -> V3 {
        plus(times(self.x, u.cos()), times(self.y, u.sin()))
    }

    /// A vector turned by `u` about the axis.
    fn spin(&self, w: V3, u: f64) -> V3 {
        let (a, b, h) = (dot(w, self.x), dot(w, self.y), dot(w, self.z));
        let (s, c) = u.sin_cos();
        plus(plus(times(self.x, a * c - b * s), times(self.y, a * s + b * c)), times(self.z, h))
    }

    /// The point at (u, v).
    pub fn at(&self, u: f64, v: f64) -> V3 {
        let e = self.radial(u);
        let p = match &self.kind {
            Kind::Cylinder { r } => plus(times(e, *r), times(self.z, v)),
            Kind::Cone { r, tan } => plus(times(e, r + v * tan), times(self.z, v)),
            Kind::Sphere { r } => plus(times(e, r * v.cos()), times(self.z, r * v.sin())),
            Kind::Torus { major, minor } => plus(times(e, major + minor * v.cos()), times(self.z, minor * v.sin())),
            Kind::Revolution(c) => self.spin(sub(c.at(v), self.o), u),
            Kind::Extrusion(c, a) => return plus(c.at(u), times(*a, v)),
            Kind::Spline(p) => return p.eval(u, v).0,
            Kind::Offset(b, d) => return plus(b.at(u, v), times(b.normal_near(u, v), *d)),
        };
        plus(self.o, p)
    }

    /// The point at (u, v) and the derivatives S_u and S_v there (by differences on an offset surface).
    fn derivs(&self, u: f64, v: f64) -> (V3, V3, V3) {
        match &self.kind {
            Kind::Revolution(c) => {
                let (q, dq) = c.eval(v);
                let p = plus(self.o, self.spin(sub(q, self.o), u));
                (p, cross(self.z, sub(p, self.o)), self.spin(dq, u))
            }
            Kind::Extrusion(c, a) => {
                let (q, dq) = c.eval(u);
                (plus(q, times(*a, v)), dq, *a)
            }
            Kind::Spline(p) => p.eval(u, v),
            _ => {
                let (hu, hv) = (1e-6 * (1.0 + u.abs()), 1e-6 * (1.0 + v.abs()));
                let diff = |a: V3, b: V3, h: f64| times(sub(b, a), 0.5 / h);
                let du = diff(self.at(u - hu, v), self.at(u + hu, v), hu);
                (self.at(u, v), du, diff(self.at(u, v - hv), self.at(u, v + hv), hv))
            }
        }
    }

    /// The surface's normal, S_u x S_v (away from the axis on a cylinder, a sphere and the outside of a torus), at a point
    /// of an elementary surface.
    fn normal(&self, p: V3) -> V3 {
        let d = sub(p, self.o);
        let (a, b) = (dot(d, self.x), dot(d, self.y));
        let e = unit(plus(times(self.x, a), times(self.y, b))).unwrap_or(self.x);
        let n = match self.kind {
            Kind::Cone { tan, .. } => sub(e, times(self.z, tan)),
            Kind::Sphere { .. } => d,
            Kind::Torus { major, .. } => sub(d, times(e, major)),
            _ => e,
        };
        unit(n).unwrap_or(e)
    }

    /// The unit normal at (u, v), None where there is none (at a pole).
    fn normal_at(&self, u: f64, v: f64) -> Option<V3> {
        match &self.kind {
            Kind::Offset(b, _) => b.normal_at(u, v),
            Kind::Revolution(_) | Kind::Extrusion(..) | Kind::Spline(_) => {
                let (_, su, sv) = self.derivs(u, v);
                normal_of(su, sv)
            }
            _ => Some(self.normal(self.at(u, v))),
        }
    }

    /// The normal at (u, v), or just beside it where there is none (a surface offset from a pole is offset as near it).
    fn normal_near(&self, u: f64, v: f64) -> V3 {
        let h = 1e-7 * (1.0 + v.abs());
        self.normal_at(u, v).or_else(|| self.normal_at(u, v + h)).or_else(|| self.normal_at(u, v - h)).unwrap_or([0.0; 3])
    }

    /// Where a point is on the surface, as near as it is found: its u (None where the surface has none: on the axis, at a
    /// pole) and v.
    fn closest(&self, p: V3, tol: f64) -> (Option<f64>, f64) {
        let d = sub(p, self.o);
        let (a, b, h) = (dot(d, self.x), dot(d, self.y), dot(d, self.z));
        let rho = a.hypot(b);
        let u = (rho > tol).then(|| b.atan2(a));
        match &self.kind {
            Kind::Cylinder { .. } | Kind::Cone { .. } => (u, h),
            Kind::Sphere { .. } => (u, h.atan2(rho)),
            Kind::Torus { major, .. } => (u, h.atan2(rho - major)),
            Kind::Revolution(c) => {
                // the curve's point at the same distance from the axis and height; on a line the height alone says where
                let extra = if c.is_line() {
                    let (q, dq) = c.eval(0.0);
                    vec![(h - dot(sub(q, self.o), self.z)) / dot(dq, self.z)]
                } else {
                    Vec::new()
                };
                let t = c.nearest(&extra, |q, dq| {
                    let e = sub(q, self.o);
                    let (qa, qb) = (dot(e, self.x), dot(e, self.y));
                    let qr = qa.hypot(qb);
                    let (da, db) = (dot(dq, self.x), dot(dq, self.y));
                    let dr = if qr > 0.0 { (qa * da + qb * db) / qr } else { da.hypot(db) };
                    ([qr - rho, dot(e, self.z) - h, 0.0], [dr, dot(dq, self.z), 0.0])
                });
                let e = sub(c.at(t), self.o);
                let (qa, qb) = (dot(e, self.x), dot(e, self.y));
                ((rho > tol && qa.hypot(qb) > tol).then(|| b.atan2(a) - qb.atan2(qa)), t)
            }
            Kind::Extrusion(c, along) => {
                // the curve's point the point is moved from: nearest, seen along the extrusion
                let n = unit(*along).unwrap_or(Z);
                let flat = |w: V3| sub(w, times(n, dot(w, n)));
                let t = c.nearest(&[0.0], |q, dq| (flat(sub(q, p)), flat(dq)));
                (Some(t), dot(sub(p, c.at(t)), *along) / dot(*along, *along))
            }
            Kind::Spline(patch) => patch.closest(p, tol),
            Kind::Offset(basis, _) => basis.closest(p, tol),
        }
    }

    /// Where a corner of a loop is on the surface (see `closest`). On the surfaces found by searching, a corner further from
    /// it than a thousandth of the face's size (`1e4 * tol`) is refused: the loop is not on this surface.
    fn param(&self, p: V3, tol: f64) -> Result<(Option<f64>, f64), String> {
        let (u, v) = self.closest(p, tol);
        let off = length(sub(self.at(u.unwrap_or(0.0), v), p));
        if !self.elementary_kind() && (off.is_nan() || off > 1e4 * tol) {
            return Err("a corner off its surface".into());
        }
        Ok((u, v))
    }

    /// The v of the pole the surface has in one direction along v (the apex of a cone, a sphere's poles, where a turned
    /// curve meets the axis, where a B-spline closes to a point), if it has.
    fn pole(&self, up: bool) -> Option<f64> {
        match &self.kind {
            Kind::Sphere { .. } => Some(if up { PI / 2.0 } else { -PI / 2.0 }),
            Kind::Cone { r, tan } if *tan != 0.0 => Some(-r / tan),
            Kind::Revolution(c) => {
                let flat = |w: V3| sub(w, times(self.z, dot(w, self.z)));
                let off = |t: f64| length(flat(sub(c.at(t), self.o)));
                let tol = 1e-7 * self.size;
                let t = if c.is_line() {
                    // where the line comes nearest the axis
                    let (q, dq) = c.eval(0.0);
                    let (w0, w1) = (flat(sub(q, self.o)), flat(dq));
                    -dot(w0, w1) / dot(w1, w1)
                } else {
                    let (lo, hi) = c.range();
                    if up {
                        hi
                    } else {
                        lo
                    }
                };
                (t.is_finite() && off(t) <= tol).then_some(t)
            }
            Kind::Spline(p) => p.poles[up as usize].map(|(v, _)| v),
            Kind::Offset(b, _) => b.pole(up),
            _ => None,
        }
    }

    /// How much of u and of v the surface starts again after, each, if it does.
    fn period(&self) -> [Option<f64>; 2] {
        match &self.kind {
            Kind::Cylinder { .. } | Kind::Cone { .. } | Kind::Sphere { .. } => [Some(TAU), None],
            Kind::Torus { .. } => [Some(TAU), Some(TAU)],
            Kind::Revolution(c) => [Some(TAU), c.period()],
            Kind::Extrusion(c, _) => [c.period(), None],
            Kind::Spline(p) => p.period,
            Kind::Offset(b, _) => b.period(),
        }
    }

    /// The surface closes on itself all round (a sphere between its poles, a torus, a patch gathered to a point on every
    /// side): a face can be the whole of it.
    fn closes(&self) -> bool {
        let [u, v] = self.period();
        let poles = matches!((self.pole(false), self.pole(true)), (Some(a), Some(b)) if a < b);
        (u.is_some() && (v.is_some() || poles)) || self.gathered().is_some_and(|(g, _)| g.sides.iter().all(|&s| s))
    }

    /// Where a B-spline patch's sides are gathered to a point, if they are, and the patch's u and v.
    fn gathered(&self) -> Option<(&Gathered, [(f64, f64); 2])> {
        match &self.kind {
            Kind::Spline(p) => p.gathered.as_ref().map(|g| (g, p.net.ranges())),
            _ => None,
        }
    }

    /// The part of the surface a rectangular trim keeps, from its lowest u and v to its highest, on the (u, v) plane: `u`
    /// and `v` each the trim's first and second value as the file gives the surface's parameters (angles in radians,
    /// lengths in metres) and whether the trim runs the way the surface does. Along a way the surface closes round the
    /// trim runs from its first value to its second its own way (all the way round when they are the same).
    pub fn trim(&self, u: (f64, f64, bool), v: (f64, f64, bool)) -> ([f64; 2], [f64; 2]) {
        // a patch turned a quarter has its u from the file's v, its v from the file's u run backwards
        let (u, v) = match &self.kind {
            Kind::Spline(p) if p.turned => (v, (-u.0, -u.1, !u.2)),
            Kind::Offset(b, _) => return b.trim(u, v),
            _ => (u, v),
        };
        let mut out = ([0.0; 2], [0.0; 2]);
        for (k, ((a, b, along), period)) in [u, v].into_iter().zip(self.period()).enumerate() {
            let span = |x: f64, p: f64| {
                let x = x.rem_euclid(p);
                if x == 0.0 {
                    p
                } else {
                    x
                }
            };
            let (lo, hi) = match period {
                Some(p) if along => (a, a + span(b - a, p)),
                Some(p) => (a - span(a - b, p), a),
                None => (a.min(b), a.max(b)),
            };
            out.0[k] = lo;
            out.1[k] = hi;
        }
        out
    }

    /// The lines of the grid of points inside a face from `lo` to `hi` (on the (u, v) plane), for u and for v: where they
    /// start and how far apart they are, so the normal turns at most 1/24 of a turn from one to the next (15 degrees of a
    /// sphere); None along a way the surface does not curve.
    fn steps(&self, lo: [f64; 2], hi: [f64; 2]) -> Grid {
        match self.kind {
            Kind::Sphere { .. } | Kind::Torus { .. } => return [Some((0.0, TAU / TURN)); 2],
            Kind::Cylinder { .. } | Kind::Cone { .. } => return [Some((0.0, TAU / TURN)), None],
            _ => {}
        }
        let period = self.period();
        let n = match &self.kind {
            Kind::Spline(p) => (4 * p.net.spans().into_iter().max().unwrap_or(1)).clamp(16, 64),
            _ => 16,
        };
        // the normal on a lattice over the face (over a whole turn from 0 where the face goes all round)
        let span = |k: usize| match period[k] {
            Some(p) if hi[k] - lo[k] >= p * (1.0 - 1e-9) => (0.0, p),
            _ => (lo[k], hi[k]),
        };
        let (su, sv) = (span(0), span(1));
        let normals: Vec<Vec<Option<V3>>> = (0..=n)
            .map(|i| {
                (0..=n)
                    .map(|j| {
                        let (fi, fj) = (i as f64 / n as f64, j as f64 / n as f64);
                        self.normal_at(su.0 + (su.1 - su.0) * fi, sv.0 + (sv.1 - sv.0) * fj)
                    })
                    .collect()
            })
            .collect();
        let mut turn = [0.0f64; 2];
        for i in 0..=n {
            for j in 0..=n {
                let Some(a) = normals[i][j] else { continue };
                if let Some(b) = normals.get(i + 1).and_then(|r| r[j]) {
                    turn[0] = turn[0].max(angle(a, b));
                }
                if let Some(b) = normals[i].get(j + 1).copied().flatten() {
                    turn[1] = turn[1].max(angle(a, b));
                }
            }
        }
        let mut out = [None; 2];
        for (k, (a, b)) in [su, sv].into_iter().enumerate() {
            if b <= a || turn[k] < 1e-6 {
                continue;
            }
            // as many lines across as the steepest turning asks for
            let lines = (turn[k] * n as f64 / (TAU / TURN) - 1e-6).ceil().clamp(1.0, MAX_LINES);
            out[k] = Some((a, (b - a) / lines));
        }
        out
    }

    /// The size of a unit of u and of v as lengths over a face from `lo` to `hi`, to give the triangulation a plane where
    /// distances are about right.
    fn metric(&self, lo: [f64; 2], hi: [f64; 2]) -> (f64, f64) {
        let v = (lo[1] + hi[1]) / 2.0;
        let (su, sv) = match self.kind {
            Kind::Cylinder { r } => (r, 1.0),
            Kind::Cone { r, tan } => ((r + v * tan).abs(), (1.0 + tan * tan).sqrt()),
            Kind::Sphere { r } => (r * v.cos().abs().max(0.3), r),
            Kind::Torus { major, minor } => ((major + minor * v.cos()).abs(), minor),
            _ => {
                let (mut a, mut b) = (0.0, 0.0);
                for i in 1..4 {
                    for j in 1..4 {
                        let (fi, fj) = (i as f64 / 4.0, j as f64 / 4.0);
                        let (_, du, dv) = self.derivs(lo[0] + (hi[0] - lo[0]) * fi, lo[1] + (hi[1] - lo[1]) * fj);
                        a += length(du) / 9.0;
                        b += length(dv) / 9.0;
                    }
                }
                (a, b)
            }
        };
        (su.max(1e-9), sv.max(1e-9))
    }

    /// A length the surface is big by.
    fn size(&self) -> f64 {
        self.size
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Faces

/// The lines of a grid over the (u, v) plane, for u and for v: where they start and how far apart they are.
type Grid = [Option<(f64, f64)>; 2];

/// A loop on the (u, v) plane: its corners in order and the mesh vertex of each.
#[derive(Clone, Debug, Default)]
struct Poly {
    uv: Vec<[f64; 2]>,
    ids: Vec<u32>,
}

impl Poly {
    fn push(&mut self, q: [f64; 2], id: u32) {
        self.uv.push(q);
        self.ids.push(id);
    }

    /// The lowest u and v, then the highest.
    fn bounds(&self) -> [f64; 4] {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for q in &self.uv {
            b = [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])];
        }
        b
    }

    /// The same loop started at its corner `k`; one that goes round (moving by `turn` on the (u, v) plane on the way)
    /// stays unbroken.
    fn from(&self, k: usize, turn: [f64; 2]) -> Poly {
        let mut p = Poly { uv: self.uv[k..].to_vec(), ids: self.ids[k..].to_vec() };
        for (q, &id) in self.uv[..k].iter().zip(&self.ids[..k]) {
            p.push(add(*q, turn), id);
        }
        p
    }

    /// The loop moved by `d` on the (u, v) plane.
    fn moved(&self, d: [f64; 2]) -> Poly {
        Poly { uv: self.uv.iter().map(|q| add(*q, d)).collect(), ids: self.ids.clone() }
    }
}

/// The sum of two vectors on the (u, v) plane.
fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

/// The vector `x` along u (k = 0) or along v (k = 1).
fn along(k: usize, x: f64) -> [f64; 2] {
    let mut d = [0.0; 2];
    d[k] = x;
    d
}

/// `a` within half of `period` of zero (as it is with none).
fn wrap(a: f64, period: Option<f64>) -> f64 {
    match period {
        Some(p) => a - p * (a / p).round(),
        None => a,
    }
}

/// The u a loop leaves a pole at (it comes in at `from`; the corner after is at `to`, any whole turns from it): the way along
/// the pole that keeps the face on the loop's left (on its right when not `up_left`): towards smaller u at a pole above the
/// face, larger below.
fn past(from: f64, to: f64, top: bool, up_left: bool, period: Option<f64>) -> f64 {
    let Some(p) = period else { return to };
    let j = (to - from).rem_euclid(p);
    if top == up_left {
        from + j - p
    } else {
        from + if j == 0.0 { p } else { j }
    }
}

/// The corners along a pole from `from` (already in the loop) to `to`, 1/24 of a turn apart, each the pole's vertex.
fn along_pole(poly: &mut Poly, id: u32, v: f64, from: f64, to: f64, period: Option<f64>) {
    let k = period.map_or(1, |p| ((to - from).abs() / (p / TURN) - 1e-9).ceil().max(1.0) as usize);
    for i in 1..=k {
        poly.push([from + (to - from) * i as f64 / k as f64, v], id);
    }
}

/// A loop unwrapped onto the plane, with how many turns it goes round in u and in v (round the tube of a torus). Where it
/// passes a pole it goes along the pole the way that keeps the face on its left (`up_left`; on its right when not), and
/// where it passes the point a patch's sides are gathered to, along those sides (that way where both ways are).
fn unwrap(s: &Surface, ring: &[u32], pos: &[V3], tol: f64, up_left: bool) -> Result<(Poly, [i32; 2]), String> {
    let n = ring.len();
    let [pu, pv] = s.period();
    let gathered = s.gathered();
    // where each corner is: None at the point a patch's sides are gathered to
    let param = ring
        .iter()
        .map(|&v| match gathered {
            Some((g, _)) if length(sub(pos[v as usize], g.at)) <= tol => Ok(None),
            _ => s.param(pos[v as usize], tol).map(Some),
        })
        .collect::<Result<Vec<_>, _>>()?;
    // start at a corner that is not on the axis
    let k0 = param.iter().position(|p| matches!(p, Some((Some(_), _)))).ok_or("a loop on the axis")?;
    let mut poly = Poly { uv: Vec::with_capacity(n + 2), ids: Vec::with_capacity(n + 2) };
    let (mut u_now, mut v_now) = (0.0, 0.0);
    let (mut u0, mut v0) = (0.0, 0.0);
    // a pole the loop has come to and not left yet: its vertex and v; and the vertex of a gathered point likewise
    let mut pole: Option<(u32, f64)> = None;
    let mut at_gathered: Option<u32> = None;
    for step in 0..n {
        let i = (k0 + step) % n;
        let Some((u, v)) = param[i] else {
            at_gathered.get_or_insert(ring[i]);
            continue;
        };
        let Some(u) = u else {
            // on the axis: a corner where the loop comes in (corners one after another on it are one)
            if pole.is_none() {
                poly.push([u_now, v], ring[i]);
                pole = Some((ring[i], v));
            }
            continue;
        };
        let vx = if step == 0 { v } else { v_now + wrap(v - v_now, pv) };
        let ux = match pole.take() {
            Some((id, vp)) => {
                let ux = past(u_now, u, vp > v_now, up_left, pu);
                along_pole(&mut poly, id, vp, u_now, ux, pu);
                ux
            }
            None if step == 0 => u,
            None => u_now + wrap(u - u_now, pu),
        };
        if let (Some(id), Some((g, range))) = (at_gathered.take(), gathered) {
            round_gathered(&mut poly, id, g, range, [u_now, v_now], [ux, vx], up_left);
        }
        if step == 0 {
            (u0, v0) = (ux, vx);
        }
        poly.push([ux, vx], ring[i]);
        (u_now, v_now) = (ux, vx);
    }
    if let Some((id, vp)) = pole {
        // the loop ends on the axis: it leaves again towards its first corner
        let ux = past(u_now, u0, vp > v_now, up_left, pu);
        along_pole(&mut poly, id, vp, u_now, ux, pu);
        u_now = ux;
    }
    if let (Some(id), Some((g, range))) = (at_gathered, gathered) {
        round_gathered(&mut poly, id, g, range, [u_now, v_now], [u0, v0], up_left);
    }
    let turns = |now: f64, first: f64, period: Option<f64>| period.map_or(0.0, |p| ((now + wrap(first - now, period) - first) / p).round());
    Ok((poly, [turns(u_now, u0, pu) as i32, turns(v_now, v0, pv) as i32]))
}

/// The corners along a patch's sides gathered to one point (each that point's vertex `id`), from where the loop comes to
/// them (beside its corner `from`) to where it leaves them (beside `to`), round the patch the way that keeps the face on
/// the loop's left (its right when not `up_left`). Where that way passes a side not gathered to the point, the other way:
/// on a patch that does not close a face lies inside its loops whichever way they run, and the sides gathered are all in
/// one stretch round the patch (each u side and v side gathered meet at a corner), so the other way passes none.
fn round_gathered(
    poly: &mut Poly,
    id: u32,
    g: &Gathered,
    [(u0, u1), (v0, v1)]: [(f64, f64); 2],
    from: [f64; 2],
    to: [f64; 2],
    up_left: bool,
) {
    // a place round the patch, s from 0 to 4: along v low (u growing), u high (v growing), v high, u low
    let at = |s: f64| -> [f64; 2] {
        let f = s - s.floor();
        match s.floor().rem_euclid(4.0) as usize {
            0 => [u0 + (u1 - u0) * f, v0],
            1 => [u1, v0 + (v1 - v0) * f],
            2 => [u1 - (u1 - u0) * f, v1],
            _ => [u0, v1 - (v1 - v0) * f],
        }
    };
    // the place on a gathered side nearest a corner
    let place = |q: [f64; 2]| -> f64 {
        let (fu, fv) = (((q[0] - u0) / (u1 - u0)).clamp(0.0, 1.0), ((q[1] - v0) / (v1 - v0)).clamp(0.0, 1.0));
        let sides = [(fv, fu), (1.0 - fu, 1.0 + fv), (1.0 - fv, 3.0 - fu), (fu, 4.0 - fv)];
        (0..4).filter(|&k| g.sides[k]).map(|k| sides[k]).min_by(|a, b| a.0.total_cmp(&b.0)).map_or(0.0, |(_, s)| s)
    };
    let (a, b) = (place(from), place(to));
    // the way round from a to b (1 counter-clockwise, -1 clockwise): how far along it the patch's corners passed are and
    // its end, and whether every side it passes is gathered
    let path = |way: f64| -> (Vec<f64>, bool) {
        let span = (way * (b - a)).rem_euclid(4.0);
        let mut stops: Vec<f64> = (0..4).map(|c| (way * (c as f64 - a)).rem_euclid(4.0)).filter(|&t| t > 0.0 && t < span).collect();
        stops.sort_by(f64::total_cmp);
        stops.push(span);
        let (mut last, mut gathered) = (0.0, true);
        for &t in &stops {
            if t > last {
                gathered &= g.sides[(a + way * (last + t) / 2.0).floor().rem_euclid(4.0) as usize];
            }
            last = t;
        }
        (stops, gathered)
    };
    let way = if up_left { 1.0 } else { -1.0 };
    let (way, stops) = match path(way) {
        (stops, true) => (way, stops),
        _ => (-way, path(-way).0),
    };
    poly.push(at(a), id);
    let mut last = 0.0;
    for t in stops {
        if t > last {
            poly.push(at(a + way * t), id);
        }
        last = t;
    }
}

fn area(p: &[[f64; 2]]) -> f64 {
    let n = p.len();
    (0..n).map(|i| p[i][0] * p[(i + 1) % n][1] - p[(i + 1) % n][0] * p[i][1]).sum::<f64>() / 2.0
}

fn inside(polys: &[Poly], q: [f64; 2]) -> bool {
    let mut crossings = 0;
    for p in polys {
        let n = p.uv.len();
        for i in 0..n {
            let (a, b) = (p.uv[i], p.uv[(i + 1) % n]);
            if (a[1] > q[1]) != (b[1] > q[1]) {
                let x = a[0] + (q[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                if x > q[0] {
                    crossings += 1;
                }
            }
        }
    }
    crossings % 2 == 1
}

/// How far a point is from the nearest edge of the polygons (in the triangulation's plane, `m` = (su, sv)).
fn near(polys: &[Poly], q: [f64; 2], m: (f64, f64)) -> f64 {
    let mut best = f64::MAX;
    for p in polys {
        let n = p.uv.len();
        for i in 0..n {
            let (a, b) = (p.uv[i], p.uv[(i + 1) % n]);
            let (ax, ay, bx, by, qx, qy) = (a[0] * m.0, a[1] * m.1, b[0] * m.0, b[1] * m.1, q[0] * m.0, q[1] * m.1);
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 { (((qx - ax) * dx + (qy - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            best = best.min((qx - ax - t * dx).hypot(qy - ay - t * dy));
        }
    }
    best
}

/// A triangulation of the points, counter-clockwise triangles of indices: Delaunay's (Bowyer-Watson), then each of `edges`
/// made an edge of it where it is not one (Sloan's flips), as far as can be.
fn triangulate(pts: &[[f64; 2]], edges: &[(usize, usize)]) -> Vec<[usize; 3]> {
    let n = pts.len();
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in pts {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-12);
    let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    // a tiny steady shift tells apart the points a regular grid would leave on one circle; it decides only the triangulation
    let mut p: Vec<[f64; 2]> = pts
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let (a, b) = ((h >> 11) as f64 / (1u64 << 53) as f64, ((h << 7) >> 11) as f64 / (1u64 << 53) as f64);
            [q[0] + (a - 0.5) * 2e-7 * size, q[1] + (b - 0.5) * 2e-7 * size]
        })
        .collect();
    let far = 30.0 * size;
    p.push([mid[0] - far, mid[1] - far]);
    p.push([mid[0] + far, mid[1] - far]);
    p.push([mid[0], mid[1] + far]);
    let incircle = |t: &[usize; 3], d: [f64; 2]| {
        let (a, b, c) = (p[t[0]], p[t[1]], p[t[2]]);
        let (ax, ay, bx, by, cx, cy) = (a[0] - d[0], a[1] - d[1], b[0] - d[0], b[1] - d[1], c[0] - d[0], c[1] - d[1]);
        let det = (ax * ax + ay * ay) * (bx * cy - cx * by) - (bx * bx + by * by) * (ax * cy - cx * ay)
            + (cx * cx + cy * cy) * (ax * by - bx * ay);
        det > 0.0
    };
    let mut tris: Vec<[usize; 3]> = vec![[n, n + 1, n + 2]];
    for (i, &d) in p.iter().enumerate().take(n) {
        let (bad, keep): (Vec<[usize; 3]>, Vec<[usize; 3]>) = tris.iter().copied().partition(|t| incircle(t, d));
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for t in &bad {
            for k in 0..3 {
                let e = (t[k], t[(k + 1) % 3]);
                if let Some(at) = edges.iter().position(|&(a, b)| (a, b) == (e.1, e.0)) {
                    edges.swap_remove(at);
                } else {
                    edges.push(e);
                }
            }
        }
        tris = keep;
        tris.extend(edges.into_iter().map(|(a, b)| [a, b, i]));
    }
    // the edges asked for while the outer triangles are still there to flip, then those dropped
    constrain(&p, &mut tris, edges);
    tris.retain(|t| t.iter().all(|&v| v < n));
    tris
}

/// Makes each of `edges` an edge of the triangulation where it is not one, by flipping the edges that cross it, each where
/// its two triangles make a convex quadrilateral (Sloan's method); one that cannot be made (a point lies on it) is left.
fn constrain(p: &[[f64; 2]], tris: &mut [[usize; 3]], edges: &[(usize, usize)]) {
    let orient = |a: usize, b: usize, c: usize| (p[b][0] - p[a][0]) * (p[c][1] - p[a][1]) - (p[b][1] - p[a][1]) * (p[c][0] - p[a][0]);
    let key = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut has: HashSet<(usize, usize)> = tris.iter().flat_map(|t| (0..3).map(move |k| key(t[k], t[(k + 1) % 3]))).collect();
    let mut fixed: HashSet<(usize, usize)> = HashSet::new();
    for &(a, b) in edges {
        if a == b {
            continue;
        }
        let mut flips = 0;
        while !has.contains(&key(a, b)) && flips < 10 * tris.len() + 100 {
            // an edge across a-b whose quadrilateral is convex, and the triangles either side: (x, y, r) and (y, x, s)
            let mut found = None;
            'scan: for ti in 0..tris.len() {
                for k in 0..3 {
                    let (x, y, r) = (tris[ti][k], tris[ti][(k + 1) % 3], tris[ti][(k + 2) % 3]);
                    if [x, y].iter().any(|&v| v == a || v == b) || fixed.contains(&key(x, y)) {
                        continue;
                    }
                    if !(orient(a, b, x) * orient(a, b, y) < 0.0 && orient(x, y, a) * orient(x, y, b) < 0.0) {
                        continue;
                    }
                    let other = tris
                        .iter()
                        .enumerate()
                        .find_map(|(j, t)| (0..3).find(|&m| t[m] == y && t[(m + 1) % 3] == x).map(|m| (j, t[(m + 2) % 3])));
                    if let Some((tj, s)) = other {
                        if orient(r, s, x) * orient(r, s, y) < 0.0 {
                            found = Some((ti, tj, x, y, r, s));
                            break 'scan;
                        }
                    }
                }
            }
            let Some((ti, tj, x, y, r, s)) = found else { break };
            tris[ti] = [x, s, r];
            tris[tj] = [s, y, r];
            has.remove(&key(x, y));
            has.insert(key(r, s));
            flips += 1;
        }
        fixed.insert(key(a, b));
    }
}

/// The first of 0..n with the highest score.
fn best(n: usize, score: impl Fn(usize) -> f64) -> usize {
    let (mut k, mut top) = (0, f64::MIN);
    for i in 0..n {
        let s = score(i);
        if s > top {
            (k, top) = (i, s);
        }
    }
    k
}

/// How far the stretch from `a` to `b` of u (k = 0) or of v (k = 1) is from the nearest hole's, round a turn of `period`:
/// no more than 0 where they meet; f64::MAX with no holes.
fn clear_of(holes: &[Poly], k: usize, a: f64, b: f64, period: f64) -> f64 {
    let (mid, half) = ((a + b) / 2.0, (a - b).abs() / 2.0);
    holes
        .iter()
        .map(|h| {
            let hb = h.bounds();
            wrap(mid - (hb[k] + hb[k + 2]) / 2.0, Some(period)).abs() - half - (hb[k + 2] - hb[k]) / 2.0
        })
        .fold(f64::MAX, f64::min)
}

/// The loop round the most area of those `which` takes.
fn biggest(polys: &[Poly], which: impl Fn(&Poly) -> bool) -> Option<usize> {
    (0..polys.len()).filter(|&i| which(&polys[i])).max_by(|&i, &j| area(&polys[i].uv).abs().total_cmp(&area(&polys[j].uv).abs()))
}

/// The mesh's vertex at `p` (within `tol`), added when there is none.
fn vertex_at(mesh: &mut Mesh, p: V3, tol: f64) -> u32 {
    match mesh.positions.iter().position(|&q| length(sub(q, p)) <= tol) {
        Some(k) => k as u32,
        None => mesh.add_vertex(p),
    }
}

/// Where the stretch from `a` to `b` on the (u, v) plane crosses the grid's lines, in order from `a`.
fn crossings(a: [f64; 2], b: [f64; 2], grid: &Grid) -> Vec<[f64; 2]> {
    let mut ts: Vec<f64> = Vec::new();
    for (k, g) in grid.iter().enumerate() {
        let Some((o, step)) = *g else { continue };
        let (x0, x1) = (a[k].min(b[k]), a[k].max(b[k]));
        if x1 - x0 <= 1e-9 * step {
            continue;
        }
        for i in ((x0 - o) / step).floor() as i64..=((x1 - o) / step).ceil() as i64 {
            let t = (o + i as f64 * step - a[k]) / (b[k] - a[k]);
            if t > 1e-9 && t < 1.0 - 1e-9 {
                ts.push(t);
            }
        }
    }
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|x, y| (*x - *y).abs() <= 1e-9);
    ts.into_iter().map(|t| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]).collect()
}

/// New vertices where a cut from `a` to `b` on the (u, v) plane crosses the grid's lines, in order from `a`; none without a
/// grid both ways (no points inside to meet).
fn cut_points(s: &Surface, mesh: &mut Mesh, a: [f64; 2], b: [f64; 2], grid: &Grid) -> Poly {
    let mut p = Poly::default();
    if grid.iter().all(Option::is_some) {
        for q in crossings(a, b, grid) {
            p.push(q, mesh.add_vertex(s.at(q[0], q[1])));
        }
    }
    p
}

/// Whether the stretch from `a` to `b` on the (u, v) plane meets the loop anywhere but at `a`: an edge of it, or of its
/// copies one turn either way when it goes round (`turn` how far it moves once round).
fn meets(poly: &Poly, turn: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let cross = |x: [f64; 2], y: [f64; 2]| x[0] * y[1] - x[1] * y[0];
    let r = [b[0] - a[0], b[1] - a[1]];
    let rr = r[0] * r[0] + r[1] * r[1];
    let n = poly.uv.len();
    let copies: &[f64] = if turn == [0.0; 2] { &[0.0] } else { &[-1.0, 0.0, 1.0] };
    let tiny = 1e-9;
    for &m in copies {
        let d = [turn[0] * m, turn[1] * m];
        for i in 0..n {
            let p = add(poly.uv[i], d);
            let q = if i + 1 < n { add(poly.uv[i + 1], d) } else { add(add(poly.uv[0], turn), d) };
            let e = [q[0] - p[0], q[1] - p[1]];
            let ap = [p[0] - a[0], p[1] - a[1]];
            let den = cross(r, e);
            let hit = if den.abs() > tiny * rr.sqrt() * e[0].hypot(e[1]) {
                // across: where on each they cross
                let (t, w) = (cross(ap, e) / den, cross(ap, r) / den);
                t > tiny && t <= 1.0 + tiny && (-tiny..=1.0 + tiny).contains(&w)
            } else if cross(ap, r).abs() <= tiny * rr {
                // along the same line: any of the edge past `a`
                let aq = [q[0] - a[0], q[1] - a[1]];
                let (tp, tq) = ((ap[0] * r[0] + ap[1] * r[1]) / rr, (aq[0] * r[0] + aq[1] * r[1]) / rr);
                tp.max(tq) > tiny && tp.min(tq) <= 1.0
            } else {
                false
            };
            if hit {
                return true;
            }
        }
    }
    false
}

/// Where to cut a surface that closes round on itself open, in u (k = 0) or v (k = 1): of the grid's lines (`step` apart
/// from 0, round a turn of `period`), the one farthest from every hole; refused when each crosses one.
fn cut(holes: &[Poly], k: usize, period: f64, step: f64) -> Result<f64, String> {
    let n = (period / step).round().max(1.0) as usize;
    let x = best(n, |i| clear_of(holes, k, i as f64 * step, i as f64 * step, period)) as f64 * step;
    if clear_of(holes, k, x, x, period) > 0.0 {
        Ok(x)
    } else {
        Err("holes across every line the surface could be cut open along".into())
    }
}

/// A loop that goes once round the axis closed through the pole on the face's side (towards +v when it runs the way u grows
/// with the face on its left), cut open from its corner farthest from the holes to the pole; and the face's grid.
fn capped(
    s: &Surface,
    mesh: &mut Mesh,
    (poly, turns): &(Poly, i32),
    holes: &[Poly],
    up_left: bool,
    tol: f64,
) -> Result<(Poly, Grid), String> {
    let period = s.period()[0].ok_or("a loop around a surface that doesn't close")?;
    let up = (*turns > 0) == up_left;
    let mean = poly.uv.iter().map(|p| p[1]).sum::<f64>() / poly.uv.len() as f64;
    let vp = s.pole(up).ok_or("a loop around the axis with no end to the surface")?;
    if (vp - mean).signum() != if up { 1.0 } else { -1.0 } {
        return Err("a loop around the axis that opens away from the pole".into());
    }
    let turn = *turns as f64 * period;
    // a corner the line to the pole leaves without running along the loop or across it again
    let free: Vec<usize> = (0..poly.uv.len()).filter(|&i| !meets(poly, [turn, 0.0], poly.uv[i], [poly.uv[i][0], vp])).collect();
    let k = *free
        .get(best(free.len(), |i| clear_of(holes, 0, poly.uv[free[i]][0], poly.uv[free[i]][0], period)))
        .ok_or("the loop across every line from it to the pole")?;
    if clear_of(holes, 0, poly.uv[k][0], poly.uv[k][0], period) <= 0.0 {
        return Err("a hole across every line from the loop to the pole".into());
    }
    let a = poly.from(k, [turn, 0.0]);
    let pole = vertex_at(mesh, s.at(0.0, vp), tol);
    let (start, end) = (a.uv[0], a.uv[0][0] + turn);
    let b = a.bounds();
    let grid = s.steps([b[0].min(end), b[1].min(vp)], [b[2].max(end), b[3].max(vp)]);
    // the pole's corners from the cut's end back to its start: on the grid's lines across the face, or where it has none,
    // above each of the loop's corners
    let mut us = vec![end];
    match grid[0] {
        Some((o, step)) => {
            let (lo, hi) = (start[0].min(end), start[0].max(end));
            let lines = ((lo - o) / step).floor() as i64..=((hi - o) / step).ceil() as i64;
            let mut between: Vec<f64> =
                lines.map(|i| o + i as f64 * step).filter(|&u| u > lo + 1e-9 * step && u < hi - 1e-9 * step).collect();
            if end > start[0] {
                between.reverse();
            }
            us.extend(between);
            us.push(start[0]);
        }
        None => us.extend(a.uv.iter().rev().map(|q| q[0])),
    }
    us.dedup_by(|x, y| (*x - *y).abs() <= 1e-12 * period);
    let side = cut_points(s, mesh, [end, start[1]], [end, vp], &grid);
    // the loop once round, up the cut, back along the pole and down the cut
    let mut out = a.clone();
    out.push([end, start[1]], a.ids[0]);
    for (q, &id) in side.uv.iter().zip(&side.ids) {
        out.push(*q, id);
    }
    for u in us {
        out.push([u, vp], pole);
    }
    for (q, &id) in side.uv.iter().zip(&side.ids).rev() {
        out.push([q[0] - turn, q[1]], id);
    }
    Ok((out, grid))
}

/// The band between two loops that go round the surface opposite ways along u (k = 0: round the axis) or v (k = 1: round
/// the tube of a torus), cut open from a corner of one to the corner of the other nearest it that way: the shortest such cut
/// that crosses no hole and neither loop (of those, the farthest from the holes); and the face's grid. Where the surface
/// closes round the other way too, the band is on the side of the first loop the face is (`up_left`: on its left).
fn band(s: &Surface, mesh: &mut Mesh, winding: &[(Poly, i32)], holes: &[Poly], k: usize, up_left: bool) -> Result<(Poly, Grid), String> {
    let ((a, wa), (b, wb)) = (&winding[0], &winding[1]);
    if wa + wb != 0 {
        return Err("two loops that go around the same way".into());
    }
    let [period, across] = if k == 0 { s.period() } else { [s.period()[1], s.period()[0]] };
    let period = period.ok_or("a loop around a surface that doesn't close")?;
    let j = 1 - k;
    let mut b = b.clone();
    if let Some(p) = across {
        // left of a loop going the way u grows is towards larger v, of one going the way v grows towards smaller u
        let side = (*wa as f64) * if k == 0 { 1.0 } else { -1.0 } * if up_left { 1.0 } else { -1.0 };
        let mean = |p: &Poly| p.uv.iter().map(|q| q[j]).sum::<f64>() / p.uv.len() as f64;
        let gap = mean(&b) - mean(a);
        b = b.moved(along(j, side * (side * gap).rem_euclid(p) - gap));
    }
    let (ta, tb) = (along(k, *wa as f64 * period), along(k, *wb as f64 * period));
    let mut pick: Option<(f64, f64, usize, usize)> = None;
    for (i, qa) in a.uv.iter().enumerate() {
        let nearest = b.uv.iter().enumerate().map(|(n, qb)| (n, wrap(qb[k] - qa[k], Some(period))));
        let Some((n, d)) = nearest.min_by(|x, y| x.1.abs().total_cmp(&y.1.abs())) else { continue };
        let clear = clear_of(holes, k, qa[k], qa[k] + d, period);
        if clear <= 0.0 {
            continue;
        }
        // the cut from A's corner to B's, B moved round by whole turns to meet it
        let shifted = b.moved(along(k, qa[k] + d - b.uv[n][k]));
        let end = shifted.uv[n];
        if meets(a, ta, *qa, end) || meets(&shifted, tb, end, *qa) {
            continue;
        }
        let better = match pick {
            None => true,
            Some((l, c, ..)) => d.abs() < l - 1e-12 || (d.abs() <= l + 1e-12 && clear > c),
        };
        if better {
            pick = Some((d.abs(), clear, i, n));
        }
    }
    let (_, _, i, n) = pick.ok_or("a hole or a loop across every way to cut the band open")?;
    let (a, b) = (a.from(i, ta), b.from(n, tb));
    // A once round, across to B, B once round back, and across to where A began
    let shift = along(k, period * ((a.uv[0][k] + ta[k] - b.uv[0][k]) / period).round());
    let (a_end, b_start) = (add(a.uv[0], ta), add(b.uv[0], shift));
    let b_end = add(b_start, tb);
    let mut body = a.clone();
    body.push(a_end, a.ids[0]);
    for (q, &id) in b.uv.iter().zip(&b.ids) {
        body.push(add(*q, shift), id);
    }
    body.push(b_end, b.ids[0]);
    let bb = body.bounds();
    let grid = s.steps([bb[0], bb[1]], [bb[2], bb[3]]);
    let side = cut_points(s, mesh, a_end, b_start, &grid);
    let mut out = a.clone();
    out.push(a_end, a.ids[0]);
    for (q, &id) in side.uv.iter().zip(&side.ids) {
        out.push(*q, id);
    }
    for (q, &id) in b.uv.iter().zip(&b.ids) {
        out.push(add(*q, shift), id);
    }
    out.push(b_end, b.ids[0]);
    for (q, &id) in side.uv.iter().zip(&side.ids).rev() {
        out.push([q[0] - ta[0], q[1] - ta[1]], id);
    }
    Ok((out, grid))
}

/// The whole of a surface that closes on itself, cut open where no hole is: from pole to pole on one closed at its poles (a
/// sphere), once round each way on one closed both ways (a torus). The cut follows the grid's lines, the farthest from the
/// holes; its corners are new vertices, the poles found or added. With it, the face's grid.
fn whole(s: &Surface, mesh: &mut Mesh, holes: &[Poly], tol: f64) -> Result<(Poly, Grid), String> {
    if let Some((g, [(u0, u1), (v0, v1)])) = s.gathered() {
        // a patch gathered to a point on every side: its sides, on the grid's lines, all that point
        let grid = s.steps([u0, v0], [u1, v1]);
        let id = vertex_at(mesh, g.at, tol);
        let corners = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
        let mut out = Poly::default();
        for c in 0..4 {
            let (a, b) = (corners[c], corners[(c + 1) % 4]);
            for q in std::iter::once(a).chain(crossings(a, b, &grid)) {
                out.push(q, id);
            }
        }
        return Ok((out, grid));
    }
    let open = "no loops, on a surface that doesn't close";
    let [pu, pv] = s.period();
    let pu = pu.ok_or(open)?;
    let (v0, v1) = match pv {
        Some(q) => (0.0, q),
        None => (s.pole(false).ok_or(open)?, s.pole(true).ok_or(open)?),
    };
    // lines to cut along even a way the surface hardly curves
    let [u_lines, v_lines] = s.steps([0.0, v0], [pu, v1]);
    let (u_lines, v_lines) = (u_lines.unwrap_or((0.0, pu / TURN)), v_lines.unwrap_or((v0, (v1 - v0) / TURN)));
    let grid = [Some(u_lines), Some(v_lines)];
    let (su, sv) = (u_lines.1, v_lines.1);
    let c = cut(holes, 0, pu, su)?;
    let nu = (pu / su).round() as usize;
    let mut out = Poly::default();
    match pv {
        None => {
            // along the low pole, up the cut, back along the high pole, down the cut
            let (south, north) = (vertex_at(mesh, s.at(c, v0), tol), vertex_at(mesh, s.at(c, v1), tol));
            let side = cut_points(s, mesh, [c, v0], [c, v1], &grid);
            for k in 0..=nu {
                out.push([c + k as f64 * su, v0], south);
            }
            for (q, &id) in side.uv.iter().zip(&side.ids) {
                out.push([q[0] + pu, q[1]], id);
            }
            for k in (0..=nu).rev() {
                out.push([c + k as f64 * su, v1], north);
            }
            for (q, &id) in side.uv.iter().zip(&side.ids).rev() {
                out.push(*q, id);
            }
        }
        Some(pv) => {
            // once round u and once round v from one corner: the cut's two lines, each on both sides
            let d = cut(holes, 1, pv, sv)?;
            let corner = mesh.add_vertex(s.at(c, d));
            let along = cut_points(s, mesh, [c, d], [c + pu, d], &grid);
            let up = cut_points(s, mesh, [c, d], [c, d + pv], &grid);
            out.push([c, d], corner);
            for (q, &id) in along.uv.iter().zip(&along.ids) {
                out.push(*q, id);
            }
            out.push([c + pu, d], corner);
            for (q, &id) in up.uv.iter().zip(&up.ids) {
                out.push([q[0] + pu, q[1]], id);
            }
            out.push([c + pu, d + pv], corner);
            for (q, &id) in along.uv.iter().zip(&along.ids).rev() {
                out.push([q[0], q[1] + pv], id);
            }
            out.push([c, d + pv], corner);
            for (q, &id) in up.uv.iter().zip(&up.ids).rev() {
                out.push(*q, id);
            }
        }
    }
    Ok((out, grid))
}

/// Triangles filling a face of `s` bounded by `loops` (rings of mesh vertices), `outer` the one the file marks as its outer
/// bound, `up_left`: whether the face lies to the left of its loops, along the surface's normal (the face's sense on the
/// surface). Vertices a tessellation needs inside the face (and a pole) are added to `mesh`; the triangles face along the
/// surface's normal. With them, whether the outer bound ran against the face and was read as round it all the same. The
/// reason comes back when the face cannot be made.
pub(super) fn tessellate(
    s: &Surface,
    mesh: &mut Mesh,
    loops: &[Vec<u32>],
    outer: Option<usize>,
    up_left: bool,
) -> Result<(Vec<[u32; 3]>, bool), String> {
    let start = mesh.positions.len();
    let made = fill(s, mesh, loops, outer, up_left);
    if made.is_err() {
        mesh.positions.truncate(start);
    }
    made
}

/// Triangles filling the part of `s` from `lo` to `hi` on the (u, v) plane, as a face with no loops of its own on a trimmed
/// surface is: its sides on the true surface (their corners and where the grid's lines cross them, found or added in
/// `mesh`, one vertex where a side closes to a point or the ends of a whole turn meet), facing along the surface's normal.
pub(super) fn tessellate_trim(s: &Surface, mesh: &mut Mesh, lo: [f64; 2], hi: [f64; 2]) -> Result<Vec<[u32; 3]>, String> {
    let start = mesh.positions.len();
    let made = trimmed(s, mesh, lo, hi);
    if made.is_err() {
        mesh.positions.truncate(start);
    }
    made
}

fn trimmed(s: &Surface, mesh: &mut Mesh, lo: [f64; 2], hi: [f64; 2]) -> Result<Vec<[u32; 3]>, String> {
    if !(lo[0] < hi[0] && lo[1] < hi[1] && hi.iter().chain(&lo).all(|x| x.is_finite())) {
        return Err("a trim of no area".into());
    }
    let tol = 1e-7 * s.size();
    let grid = s.steps(lo, hi);
    let corners = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
    let mut out = Poly::default();
    for c in 0..4 {
        let (a, b) = (corners[c], corners[(c + 1) % 4]);
        for q in std::iter::once(a).chain(crossings(a, b, &grid)) {
            out.push(q, vertex_at(mesh, s.at(q[0], q[1]), tol));
        }
    }
    triangles(s, mesh, vec![out], &grid)
}

/// Whether a loop read off the surface goes round the face, the face on the `side` given by its sign: once round it, on
/// the (u, v) plane, without going round the surface either way.
fn goes_round((poly, turns): &(Poly, [i32; 2]), side: f64) -> bool {
    *turns == [0, 0] && area(&poly.uv) * side > 0.0
}

fn fill(s: &Surface, mesh: &mut Mesh, loops: &[Vec<u32>], outer: Option<usize>, up_left: bool) -> Result<(Vec<[u32; 3]>, bool), String> {
    let reach = loops.iter().map(|r| super::extent(&mesh.positions, r)).fold(0.0, f64::max);
    let tol = 1e-7 * s.size().max(reach);
    let side = if up_left { 1.0 } else { -1.0 };
    let mut reads = loops.iter().map(|r| unwrap(s, r, &mesh.positions, tol, up_left)).collect::<Result<Vec<_>, _>>()?;
    // on a surface that closes on itself a loop's way round says which side of it the face is; but as on a plane, the face
    // lies inside the loop the file marks as its outer bound whichever way that loop runs: one that does not go round the
    // face is read the other way round (along a pole the other way too), when that makes it go round the face and no other
    // loop goes round the surface. With no outer bound given, the loops are read as the face's sense says (the caller's
    // way to read a face as the side of its outer bound away from its inside, as a sphere less a cap is)
    let mut turned = None;
    if let Some(k) = outer.filter(|_| s.closes()) {
        if !goes_round(&reads[k], side) && reads.iter().enumerate().all(|(i, r)| i == k || r.1 == [0, 0]) {
            let other = unwrap(s, &loops[k], &mesh.positions, tol, !up_left)?;
            if goes_round(&other, -side) {
                reads[k] = other;
                turned = Some(k);
            }
        }
    }
    let mut closed: Vec<Poly> = Vec::new();
    // the loops that go round in u (round the axis), and in v (round a torus's tube)
    let mut winding: [Vec<(Poly, i32)>; 2] = [Vec::new(), Vec::new()];
    for (poly, turns) in reads {
        match turns {
            [0, 0] => closed.push(poly),
            [t, 0] | [0, t] if t.abs() == 1 => winding[(turns[1] != 0) as usize].push((poly, t)),
            [_, 0] | [0, _] => return Err("a loop that goes around more than once".into()),
            _ => return Err("a loop that goes around the axis and the tube at once".into()),
        }
    }
    let (outline, grid) = match (winding[0].len(), winding[1].len()) {
        (0, 0) => {
            // on a surface that closes on itself a loop round the face's own side is an outline (the outer bound read the
            // other way round above first: every loop is closed here, so it keeps its number); with none, the face is all
            // of the surface but its holes. Elsewhere loops may be written either way round, and the biggest is
            match turned.or_else(|| biggest(&closed, |p| !s.closes() || area(&p.uv) * side > 0.0)) {
                Some(k) => {
                    let o = closed.remove(k);
                    let b = o.bounds();
                    let grid = s.steps([b[0], b[1]], [b[2], b[3]]);
                    (o, grid)
                }
                None if s.closes() => whole(s, mesh, &closed, tol)?,
                None => return Err("no loops".into()),
            }
        }
        (1, 0) => capped(s, mesh, &winding[0][0], &closed, up_left, tol)?,
        (2, 0) => band(s, mesh, &winding[0], &closed, 0, up_left)?,
        (0, 2) => band(s, mesh, &winding[1], &closed, 1, up_left)?,
        (0, 1) => return Err("a loop around the tube with no loop across from it".into()),
        (0, _) => return Err("more than two loops around the tube".into()),
        (_, 0) => return Err("more than two loops around the axis".into()),
        _ => return Err("loops around the axis and around the tube together".into()),
    };
    let mut polys = vec![outline];
    polys.extend(closed);
    Ok((triangles(s, mesh, polys, &grid)?, turned.is_some()))
}

/// Triangles filling the outline `polys[0]` less the holes after it (moved by whole turns to lie beside it; none may reach
/// past it), on the grid's points inside, facing along the surface's normal.
fn triangles(s: &Surface, mesh: &mut Mesh, mut polys: Vec<Poly>, grid: &Grid) -> Result<Vec<[u32; 3]>, String> {
    let [pu, pv] = s.period();
    let outer = polys.first().ok_or("no loops")?.bounds();
    for h in polys.iter_mut().skip(1) {
        let hb = h.bounds();
        let shift = |k: usize, period: Option<f64>| {
            period.map_or(0.0, |p| p * (((outer[k] + outer[k + 2]) - (hb[k] + hb[k + 2])) / (2.0 * p)).round())
        };
        let (du, dv) = (shift(0, pu), shift(1, pv));
        for q in &mut h.uv {
            *q = [q[0] + du, q[1] + dv];
        }
        let hb = h.bounds();
        let e = |k: usize| 1e-9 * (outer[k + 2] - outer[k]).max(1.0);
        if hb[0] < outer[0] - e(0) || hb[2] > outer[2] + e(0) || hb[1] < outer[1] - e(1) || hb[3] > outer[3] + e(1) {
            return Err("a hole that reaches past the face's outline in a way not read yet".into());
        }
    }
    // the plane the triangulation is made in
    let (lo, hi) = ([outer[0], outer[1]], [outer[2], outer[3]]);
    let m = s.metric(lo, hi);
    let mut uv: Vec<[f64; 2]> = Vec::new();
    let mut id: Vec<u32> = Vec::new();
    let mut first = Vec::with_capacity(polys.len());
    for p in &polys {
        first.push(uv.len());
        uv.extend(p.uv.iter().copied());
        id.extend(p.ids.iter().copied());
    }
    let corners = uv.len();
    if grid.iter().any(Option::is_some) {
        // points inside on the grid's lines, none nearer an edge than half a step; along a way the surface does not curve
        // the lines are at the heights of the loops' corners, so every triangle stays between two neighbouring lines the
        // other way, on one flat strip of the surface (a cylinder's wall stays the wall of the prism)
        let scale = [m.0, m.1];
        let margin = 0.5 * (0..2).filter_map(|k| grid[k].map(|(_, step)| step * scale[k])).fold(f64::MAX, f64::min);
        let lines = |k: usize| -> Vec<f64> {
            match grid[k] {
                Some((o, step)) => {
                    let (i0, i1) = (((outer[k] - o) / step).ceil() as i64, ((outer[k + 2] - o) / step).floor() as i64);
                    (i0..=i1).map(|i| o + i as f64 * step).collect()
                }
                None => {
                    // (no closer than 1/192 of the face apart, to keep the points few)
                    let mut at: Vec<f64> = polys.iter().flat_map(|p| p.uv.iter().map(|q| q[k])).collect();
                    at.sort_by(f64::total_cmp);
                    at.dedup_by(|a, b| *a - *b <= (outer[k + 2] - outer[k]) / (4.0 * MAX_LINES));
                    at
                }
            }
        };
        let (us, vs) = (lines(0), lines(1));
        for &u in &us {
            for &v in &vs {
                if inside(&polys, [u, v]) && near(&polys, [u, v], m) > margin {
                    uv.push([u, v]);
                }
            }
        }
        for q in &uv[corners..] {
            id.push(mesh.add_vertex(s.at(q[0], q[1])));
        }
    }
    let plane: Vec<[f64; 2]> = uv.iter().map(|q| [q[0] * m.0, q[1] * m.1]).collect();
    let mut edges = Vec::with_capacity(corners);
    for (pi, p) in polys.iter().enumerate() {
        let n = p.uv.len();
        edges.extend((0..n).map(|i| (first[pi] + i, first[pi] + (i + 1) % n)));
    }
    let middle = |t: &[usize; 3]| [(uv[t[0]][0] + uv[t[1]][0] + uv[t[2]][0]) / 3.0, (uv[t[0]][1] + uv[t[1]][1] + uv[t[2]][1]) / 3.0];
    let kept: Vec<[usize; 3]> = triangulate(&plane, &edges).into_iter().filter(|t| inside(&polys, middle(t))).collect();
    // every edge of the outline must be an edge of the triangulation, or the surface would have a gap there
    let mut has = HashSet::new();
    for t in &kept {
        for k in 0..3 {
            has.insert((t[k], t[(k + 1) % 3]));
            has.insert((t[(k + 1) % 3], t[k]));
        }
    }
    if edges.iter().any(|&(i, j)| id[i] != id[j] && !has.contains(&(i, j))) {
        return Err("an edge the triangulation of the face doesn't keep".into());
    }
    let pos = &mesh.positions;
    let out: Vec<[u32; 3]> = kept
        .iter()
        .filter_map(|t| {
            let c = [id[t[0]], id[t[1]], id[t[2]]];
            if c[0] == c[1] || c[1] == c[2] || c[0] == c[2] {
                return None;
            }
            let (a, b, d) = (pos[c[0] as usize], pos[c[1] as usize], pos[c[2] as usize]);
            let n = cross(sub(b, a), sub(d, a));
            if length(n) <= 1e-18 {
                return None;
            }
            // facing along the surface's normal (counter-clockwise on the (u, v) plane is, where there is none)
            let q = middle(t);
            let along = s.normal_at(q[0], q[1]).is_none_or(|w| dot(n, w) >= 0.0);
            Some(if along { c } else { [c[0], c[2], c[1]] })
        })
        .collect();
    if out.is_empty() {
        return Err("no area".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_the_delaunay_triangulation_leaves_out_is_flipped_in() {
        // a flat rhombus: Delaunay's triangles share its short diagonal; asked for the long one, they share that
        let pts = [[0.0, 0.0], [4.0, -1.0], [8.0, 0.0], [4.0, 1.0]];
        let free = triangulate(&pts, &[]);
        assert!(free.len() == 2 && free.iter().all(|t| t.contains(&1) && t.contains(&3)), "{free:?}");
        let held = triangulate(&pts, &[(0, 2)]);
        assert!(held.len() == 2 && held.iter().all(|t| t.contains(&0) && t.contains(&2)), "{held:?}");
        // still counter-clockwise
        assert!(held.iter().all(|t| area(&[pts[t[0]], pts[t[1]], pts[t[2]]]) > 0.0));
    }

    #[test]
    fn a_loop_through_a_pole_goes_along_it_the_way_that_keeps_the_face_on_its_left() {
        // an eighth of a unit sphere's loop: along the equator from 0 to 90 degrees, up to the north pole, down at 0
        let s = Surface::elementary([0.0; 3], X, cross(Z, X), Z, Kind::Sphere { r: 1.0 });
        let pos = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // the face on its left, out of the sphere: the eighth, a quarter turn of u by a quarter turn of v
        let (eighth, turns) = unwrap(&s, &[0, 1, 2], &pos, 1e-9, true).unwrap();
        assert_eq!(turns, [0, 0]);
        assert!((area(&eighth.uv) - PI * PI / 4.0).abs() < 1e-12, "{eighth:?}");
        assert!(eighth.uv.iter().all(|q| (0.0..=PI / 2.0 + 1e-12).contains(&q[0])), "{eighth:?}");
        // the face on its right: the rest, round the axis once, to be closed through the south pole
        let (rest, turns) = unwrap(&s, &[0, 1, 2], &pos, 1e-9, false).unwrap();
        assert_eq!(turns, [1, 0]);
        assert!((rest.uv.last().unwrap()[0] - TAU).abs() < 1e-12, "{rest:?}");
    }

    #[test]
    fn surfaces_offset_from_elementary_ones_stay_elementary() {
        let (o, y) = ([0.0; 3], cross(Z, X));
        let cylinder = Surface::elementary(o, X, y, Z, Kind::Cylinder { r: 5.0 }).offset(2.0).unwrap();
        assert!(matches!(cylinder.kind, Kind::Cylinder { r } if r == 7.0));
        let torus = Surface::elementary(o, X, y, Z, Kind::Torus { major: 10.0, minor: 3.0 });
        assert!(torus.clone().offset(-4.0).is_none(), "turned inside out");
        assert!(torus.offset(8.0).is_none(), "through its own axis");
        // a cone 1 out along its normal: every point 1 from the cone it came from
        let cone = Surface::elementary(o, X, y, Z, Kind::Cone { r: 5.0, tan: 0.5 });
        let wider = cone.clone().offset(1.0).unwrap();
        for v in [0.0, 4.0, 10.0] {
            let p = cone.at(0.3, v);
            let q = plus(p, cone.normal(p));
            let (u, w) = wider.closest(q, 1e-9);
            assert!(length(sub(wider.at(u.unwrap(), w), q)) < 1e-12, "{q:?}");
        }
    }
}
