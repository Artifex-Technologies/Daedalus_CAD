//! The DXF shapes that take more than a few lines to read: splines, ellipses, hatch boundaries and the text in TEXT and
//! MTEXT entities. Layouts follow the public DXF reference.

use super::{arc_points, bulge_points, norm, scale, sub, Ent, CIRCLE_SEGMENTS};
use std::f64::consts::TAU;

/// The most points one spline is drawn with, however many spans it has.
const MAX_SPLINE_POINTS: usize = 10_000;
/// Segments for each knot span of a curved spline (fewer when there are many spans).
const SPAN_SEGMENTS: usize = 8;
/// The highest spline degree read (DXF allows any; programs write 1 to 3, sometimes 5).
const MAX_DEGREE: usize = 25;

fn lerp(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t)
}

/// A NURBS curve: degree, knots, control points and weights (all 1 when the spline is not rational).
pub(super) struct Nurbs {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub ctrl: Vec<[f64; 3]>,
    pub weights: Vec<f64>,
}

impl Nurbs {
    /// Whether the numbers make a curve: enough control points for the degree, one knot more than control points and degree
    /// together, knots that never go down and are not all the same, and weights above zero.
    fn valid(&self) -> bool {
        let (p, n) = (self.degree, self.ctrl.len());
        (1..=MAX_DEGREE).contains(&p)
            && n > p
            && self.knots.len() == n + p + 1
            && self.knots.iter().all(|k| k.is_finite())
            && self.knots.windows(2).all(|k| k[1] >= k[0])
            && self.knots[n] > self.knots[p]
            && self.weights.len() == n
            && self.weights.iter().all(|w| w.is_finite() && *w > 0.0)
    }

    /// The knot span `t` lies in: the last `k` from the degree to the last control point with knots[k] <= t.
    fn span(&self, t: f64) -> usize {
        let k = self.knots.partition_point(|&u| u <= t).saturating_sub(1);
        k.clamp(self.degree, self.ctrl.len() - 1)
    }

    /// The values at `t` (in knot span `k`) of the basis functions of control points `k - degree` to `k` (The NURBS Book,
    /// algorithm A2.2).
    fn basis(&self, k: usize, t: f64) -> Vec<f64> {
        let (p, u) = (self.degree, &self.knots);
        let mut n = vec![0.0; p + 1];
        let (mut left, mut right) = (vec![0.0; p + 1], vec![0.0; p + 1]);
        n[0] = 1.0;
        for j in 1..=p {
            left[j] = t - u[k + 1 - j];
            right[j] = u[k + j] - t;
            let mut saved = 0.0;
            for r in 0..j {
                let temp = n[r] / (right[r + 1] + left[j - r]);
                n[r] = saved + right[r + 1] * temp;
                saved = left[j - r] * temp;
            }
            n[j] = saved;
        }
        n
    }

    /// The point at parameter `t` in knot span `k` (knots[k] <= t <= knots[k + 1]), by de Boor's algorithm on the weighted
    /// control points.
    fn at(&self, k: usize, t: f64) -> [f64; 3] {
        let p = self.degree;
        let mut d: Vec<[f64; 4]> = (0..=p)
            .map(|j| {
                let (c, w) = (self.ctrl[j + k - p], self.weights[j + k - p]);
                [c[0] * w, c[1] * w, c[2] * w, w]
            })
            .collect();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let (lo, hi) = (self.knots[j + k - p], self.knots[j + 1 + k - r]);
                let a = if hi > lo { (t - lo) / (hi - lo) } else { 0.0 };
                d[j] = lerp(d[j - 1], d[j], a);
            }
        }
        let h = d[p];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// Points along the curve from its first parameter to its last; `None` when the numbers make no curve.
    pub fn points(&self) -> Option<Vec<[f64; 3]>> {
        if !self.valid() {
            return None;
        }
        let (p, n) = (self.degree, self.ctrl.len());
        let spans: Vec<usize> = (p..n).filter(|&k| self.knots[k + 1] > self.knots[k]).collect();
        let per = if p == 1 { 1 } else { (MAX_SPLINE_POINTS / spans.len()).clamp(1, SPAN_SEGMENTS) };
        let mut out = vec![self.at(spans[0], self.knots[spans[0]])];
        for &k in &spans {
            let (a, b) = (self.knots[k], self.knots[k + 1]);
            for s in 1..=per {
                out.push(self.at(k, a + (b - a) * s as f64 / per as f64));
            }
        }
        Some(out)
    }
}

/// Points along the cubic through `fit` points (a spline given only by the points it passes through), as CAD programs draw it
/// whatever degree the entity names: parameters by the length of the chords between the points, and the knots at them (the
/// C2 cubic spline, The NURBS Book section 9.2.3); it starts and ends along the end `tangents` when both are given, each as
/// long as all the chords, else without a bend at either end (second derivative 0, a natural spline). Closed, the periodic
/// cubic through them, its knots at their parameters. Two points and no tangents make the line between them. `None` when the
/// numbers make no curve.
pub(super) fn through(fit: &[[f64; 3]], closed: bool, tangents: Option<([f64; 3], [f64; 3])>) -> Option<Vec<[f64; 3]>> {
    let mut pts: Vec<[f64; 3]> = Vec::new();
    for &p in fit {
        if pts.last() != Some(&p) {
            pts.push(p);
        }
    }
    if closed && pts.len() > 2 && pts.first() == pts.last() {
        pts.pop();
    }
    if pts.len() < 2 {
        return Some(pts);
    }
    let (curve, params) = if closed && pts.len() >= 3 { periodic(&pts)? } else { open(&pts, tangents)? };
    Some(sample(&curve, &pts, &params))
}

/// Each point's parameter by the length of the chords up to it, from 0 to 1, and the length of them all.
fn chord_params(pts: &[[f64; 3]]) -> (Vec<f64>, f64) {
    let mut t = vec![0.0];
    for w in pts.windows(2) {
        t.push(t[t.len() - 1] + norm(sub(w[1], w[0])));
    }
    let whole = t[t.len() - 1];
    (t.into_iter().map(|x| x / whole).collect(), whole)
}

/// The open curve through `q` (at least two points) and their parameters on it (see [`through`]): a cubic of `q.len() + 2`
/// control points, from the system of its values at the parameters and its first or second derivatives at its ends.
fn open(q: &[[f64; 3]], tangents: Option<([f64; 3], [f64; 3])>) -> Option<(Nurbs, Vec<f64>)> {
    let n = q.len() - 1;
    let (t, whole) = chord_params(q);
    // the tangents as derivatives along parameters that run from 0 to 1: as long as all the chords
    let ends = tangents.and_then(|(a, b)| {
        let (la, lb) = (norm(a), norm(b));
        (la > 0.0 && lb > 0.0 && la.is_finite() && lb.is_finite()).then(|| (scale(a, whole / la), scale(b, whole / lb)))
    });
    if n == 1 && ends.is_none() {
        return Some((Nurbs { degree: 1, knots: vec![0.0, 0.0, 1.0, 1.0], ctrl: q.to_vec(), weights: vec![1.0; 2] }, t));
    }
    let count = n + 3;
    let mut knots = vec![0.0; 4];
    knots.extend(&t[1..n]);
    knots.extend([1.0; 4]);
    let mut curve = Nurbs { degree: 3, knots, ctrl: vec![[0.0; 3]; count], weights: vec![1.0; count] };
    // the lengths of the first span and the last: the first derivative at the start is 3 (P1 - P0) / first, and the second is
    // 0 where (P2 - P1) / two = (P1 - P0) / first, `two` the length of the first two spans; alike at the end
    let (first, last) = (t[1], 1.0 - t[n - 1]);
    let mut rows = vec![(0, vec![1.0])];
    let mut rhs = vec![q[0]];
    match ends {
        Some((d0, _)) => {
            rows.push((0, vec![-1.0, 1.0]));
            rhs.push(scale(d0, first / 3.0));
        }
        None => {
            let two = t[2];
            rows.push((0, vec![two, -(first + two), first]));
            rhs.push([0.0; 3]);
        }
    }
    for k in 1..n {
        let span = curve.span(t[k]);
        rows.push((span - 3, curve.basis(span, t[k])));
        rhs.push(q[k]);
    }
    match ends {
        Some((_, d1)) => {
            rows.push((n + 1, vec![-1.0, 1.0]));
            rhs.push(scale(d1, last / 3.0));
        }
        None => {
            let two = 1.0 - t[n - 2];
            rows.push((n, vec![last, -(last + two), two]));
            rhs.push([0.0; 3]);
        }
    }
    rows.push((n + 2, vec![1.0]));
    rhs.push(q[n]);
    curve.ctrl = solve_banded(3, rows, rhs)?;
    Some((curve, t))
}

/// The closed cubic through `q` (at least three points) and their parameters on it, the last back at the first: a periodic
/// cubic B-spline whose knots are the parameters, from the system of its values at them, which wraps round.
fn periodic(q: &[[f64; 3]]) -> Option<(Nurbs, Vec<f64>)> {
    let n = q.len();
    let ring: Vec<[f64; 3]> = q.iter().chain(&q[..1]).copied().collect();
    let (t, _) = chord_params(&ring);
    // knot i + 3 is parameter i, on round the loop past both ends (a period of 1)
    let knots: Vec<f64> = (-3..=n as isize + 3).map(|i| t[i.rem_euclid(n as isize) as usize] + i.div_euclid(n as isize) as f64).collect();
    let mut curve = Nurbs { degree: 3, knots, ctrl: vec![[0.0; 3]; n + 3], weights: vec![1.0; n + 3] };
    // at parameter k three control points count, numbered so that x[k] is the middle one: x[k - 1], x[k], x[k + 1]
    let (mut a, mut b, mut c) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for k in 0..n {
        let v = curve.basis(k + 3, t[k]);
        (a[k], b[k], c[k]) = (v[0], v[1], v[2]);
    }
    let x = cyclic(&a, &b, &c, q)?;
    curve.ctrl = (0..n + 3).map(|j| x[(j + n - 1) % n]).collect();
    Some((curve, t))
}

/// Solves for `x` with `rows` (each its first column and its values) times `x` = `rhs`, the rows non-zero only within `w` of
/// the diagonal, by elimination without pivoting, as the systems here allow (the values of B-splines at rising parameters, a
/// totally positive matrix, with a spline's end rows, which leave every pivot away from zero). `None` if a pivot is zero or a
/// row reaches past the band.
fn solve_banded(w: usize, rows: Vec<(usize, Vec<f64>)>, rhs: Vec<[f64; 3]>) -> Option<Vec<[f64; 3]>> {
    let n = rows.len();
    let width = 2 * w + 1;
    // element (i, j) at i * width + j + w - i
    let mut a = vec![0.0; n * width];
    for (i, (first, values)) in rows.into_iter().enumerate() {
        for (k, v) in values.into_iter().enumerate() {
            let j = first + k;
            if j >= n || j + w < i || j > i + w {
                return None;
            }
            a[i * width + j + w - i] = v;
        }
    }
    let mut b = rhs;
    for k in 0..n {
        let pivot = a[k * width + w];
        if pivot == 0.0 || !pivot.is_finite() {
            return None;
        }
        for i in k + 1..(k + w + 1).min(n) {
            let f = a[i * width + k + w - i] / pivot;
            if f == 0.0 {
                continue;
            }
            for j in k..(k + w + 1).min(n) {
                a[i * width + j + w - i] -= f * a[k * width + j + w - k];
            }
            b[i] = [0, 1, 2].map(|c| b[i][c] - f * b[k][c]);
        }
    }
    let mut x = vec![[0.0; 3]; n];
    for k in (0..n).rev() {
        let mut v = b[k];
        for j in k + 1..(k + w + 1).min(n) {
            v = [0, 1, 2].map(|c| v[c] - a[k * width + j + w - k] * x[j][c]);
        }
        x[k] = v.map(|c| c / a[k * width + w]);
    }
    Some(x)
}

/// Solves a[k] x[k - 1] + b[k] x[k] + c[k] x[k + 1] = r[k], the indices round a ring of at least three, by the
/// Sherman-Morrison formula on the system without its two corners.
fn cyclic(a: &[f64], b: &[f64], c: &[f64], r: &[[f64; 3]]) -> Option<Vec<[f64; 3]>> {
    let n = r.len();
    // the corners: row 0's x[n - 1] and row n - 1's x[0]
    let (top, bottom) = (a[0], c[n - 1]);
    let gamma = -b[0];
    let mut bb = b.to_vec();
    bb[0] -= gamma;
    bb[n - 1] -= bottom * top / gamma;
    let rows = || -> Vec<(usize, Vec<f64>)> {
        (0..n)
            .map(|k| match k {
                0 => (0, vec![bb[0], c[0]]),
                _ if k == n - 1 => (k - 1, vec![a[k], bb[k]]),
                _ => (k - 1, vec![a[k], bb[k], c[k]]),
            })
            .collect()
    };
    let x = solve_banded(1, rows(), r.to_vec())?;
    let mut u = vec![[0.0; 3]; n];
    (u[0][0], u[n - 1][0]) = (gamma, bottom);
    let z: Vec<f64> = solve_banded(1, rows(), u)?.iter().map(|v| v[0]).collect();
    let den = 1.0 + z[0] + top * z[n - 1] / gamma;
    if den == 0.0 || !den.is_finite() {
        return None;
    }
    let f = [0, 1, 2].map(|i| (x[0][i] + top * x[n - 1][i] / gamma) / den);
    Some(x.iter().zip(&z).map(|(v, &zi)| [0, 1, 2].map(|i| v[i] - f[i] * zi)).collect())
}

/// Points along `curve` from each of the points `pts` it passes through (at `params`, the last back at the first when it
/// closes) to the next: `SPAN_SEGMENTS` segments each (fewer when there are many), the points themselves as given.
fn sample(curve: &Nurbs, pts: &[[f64; 3]], params: &[f64]) -> Vec<[f64; 3]> {
    let spans = params.len() - 1;
    let per = if curve.degree == 1 { 1 } else { (MAX_SPLINE_POINTS / spans).clamp(1, SPAN_SEGMENTS) };
    let mut out = vec![pts[0]];
    for k in 0..spans {
        let (a, b) = (params[k], params[k + 1]);
        for s in 1..per {
            let u = a + (b - a) * s as f64 / per as f64;
            out.push(curve.at(curve.span(u), u));
        }
        out.push(pts[(k + 1) % pts.len()]);
    }
    out
}

/// A SPLINE entity's points (in world coordinates) and whether it closes: from its control points, knots and weights, or,
/// when it has none that make a curve, through its fit points (with its start and end tangents, 12 and 13, when it has both).
/// `None` when neither gives a curve.
pub(super) fn spline(e: &Ent) -> Option<(Vec<[f64; 3]>, bool)> {
    let mut knots = Vec::new();
    let mut weights = Vec::new();
    let mut ctrl: Vec<[f64; 3]> = Vec::new();
    let mut fit: Vec<[f64; 3]> = Vec::new();
    let mut tangents: [Option<[f64; 3]>; 2] = [None; 2];
    for (code, v) in &e.data {
        let Ok(x) = v.trim().parse::<f64>() else { continue };
        match code {
            40 => knots.push(x),
            41 => weights.push(x),
            10 => ctrl.push([x, 0.0, 0.0]),
            20 | 30 => {
                if let Some(c) = ctrl.last_mut() {
                    c[(code / 10 - 1) as usize] = x;
                }
            }
            11 => fit.push([x, 0.0, 0.0]),
            21 | 31 => {
                if let Some(c) = fit.last_mut() {
                    c[(code / 10 - 1) as usize] = x;
                }
            }
            12 | 13 => tangents[(code - 12) as usize] = Some([x, 0.0, 0.0]),
            22 | 23 | 32 | 33 => {
                if let Some(t) = tangents[(code % 10 - 2) as usize].as_mut() {
                    t[(code / 10 - 1) as usize] = x;
                }
            }
            _ => {}
        }
    }
    let closed = e.flags() & 1 != 0;
    if weights.len() != ctrl.len() {
        weights = vec![1.0; ctrl.len()];
    }
    let degree = e.or(71, 3.0);
    let degree = if degree.is_finite() && degree >= 0.0 { degree as usize } else { 0 };
    if let Some(pts) = (Nurbs { degree, knots, ctrl, weights }).points() {
        return Some((pts, closed));
    }
    if fit.len() < 2 {
        return None;
    }
    let ends = match tangents {
        [Some(start), Some(end)] => Some((start, end)),
        _ => None,
    };
    Some((through(&fit, closed, ends)?, closed))
}

/// Points along an ellipse round `centre` with the major axis `major` (from the centre to its end) and the minor axis
/// `minor`, from parameter `t0` turning `sweep` (radians), ends included.
fn ellipse_points(centre: [f64; 3], major: [f64; 3], minor: [f64; 3], t0: f64, sweep: f64) -> Vec<[f64; 3]> {
    let n = ((sweep.abs().min(TAU) / (TAU / CIRCLE_SEGMENTS)).ceil() as usize).max(3);
    (0..=n)
        .map(|k| {
            let t = t0 + sweep * k as f64 / n as f64;
            let (s, c) = t.sin_cos();
            [0, 1, 2].map(|i| centre[i] + major[i] * c + minor[i] * s)
        })
        .collect()
}

/// The start and the sweep (counter-clockwise, above zero, at most a turn) from angle `a0` to `a1`: any number of whole turns
/// either way is the same angle, and the same angle twice is a whole turn. `None` when either is not a finite number.
pub(super) fn sweep(a0: f64, a1: f64) -> Option<(f64, f64)> {
    if !a0.is_finite() || !a1.is_finite() {
        return None;
    }
    let (a0, mut a1) = (a0.rem_euclid(TAU), a1.rem_euclid(TAU));
    if a1 <= a0 {
        a1 += TAU;
    }
    Some((a0, a1 - a0))
}

/// An ELLIPSE entity's points in world coordinates (its centre and axis are in world coordinates, its extrusion direction
/// the normal) and whether it is a whole ellipse. `None` when its numbers make none.
pub(super) fn ellipse(e: &Ent) -> Option<(Vec<[f64; 3]>, bool)> {
    let (c, major, ratio) = (e.point(10), e.point(11), e.or(40, 1.0));
    let n = super::unit(e.normal());
    let m = super::cross(n, major);
    let minor = m.map(|x| x * ratio);
    let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !(ratio.is_finite() && ratio > 0.0) || len(major) == 0.0 || len(m) == 0.0 {
        return None;
    }
    let (t0, sweep) = sweep(e.or(41, 0.0), e.or(42, TAU))?;
    let whole = sweep >= TAU - 1e-9;
    let mut pts = ellipse_points(c, major, minor, t0, sweep);
    if whole {
        pts.pop(); // the last point is the first
    }
    Some((pts, whole))
}

/// Group codes read in order, as a HATCH lays its boundary out.
struct Cursor<'a> {
    data: &'a [(i32, String)],
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<i32> {
        self.data.get(self.at).map(|d| d.0)
    }

    /// The number at `code` if it comes next.
    fn take(&mut self, code: i32) -> Option<f64> {
        let d = self.data.get(self.at).filter(|d| d.0 == code)?;
        let x = d.1.trim().parse::<f64>().ok().filter(|x| x.is_finite())?;
        self.at += 1;
        Some(x)
    }

    fn count(&mut self, code: i32) -> Option<usize> {
        // a count is never more than the codes left in the entity (each item takes at least one)
        self.take(code).filter(|n| *n >= 0.0).map(|n| (n as usize).min(self.data.len()))
    }

    fn point2(&mut self, x: i32) -> Option<[f64; 3]> {
        Some([self.take(x)?, self.take(x + 10)?, 0.0])
    }

    /// Steps past codes until `code` is next, or the entity ends; whether it was found.
    fn to(&mut self, code: i32) -> bool {
        while let Some(c) = self.peek() {
            if c == code {
                return true;
            }
            self.at += 1;
        }
        false
    }
}

/// A HATCH boundary edge: its points (in the hatch's own system, z = 0) from its start to its end.
fn hatch_edge(c: &mut Cursor) -> Option<Vec<[f64; 3]>> {
    let deg = |x: f64| x.to_radians();
    match c.take(72)? as i32 {
        1 => Some(vec![c.point2(10)?, c.point2(11)?]),
        2 => {
            let centre = c.point2(10)?;
            let (r, a0, a1) = (c.take(40)?, deg(c.take(50)?), deg(c.take(51)?));
            let ccw = c.take(73).is_none_or(|f| f != 0.0);
            let (s, w) = sweep(a0, a1)?;
            // a clockwise edge keeps its angles as seen from below: mirrored, it runs clockwise
            let pts = arc_points(centre, r, s, w);
            Some(if ccw { pts } else { pts.into_iter().map(|p| [p[0], 2.0 * centre[1] - p[1], 0.0]).collect() })
        }
        3 => {
            let centre = c.point2(10)?;
            let major = c.point2(11)?;
            let (ratio, a0, a1) = (c.take(40)?, deg(c.take(50)?), deg(c.take(51)?));
            let ccw = c.take(73).is_none_or(|f| f != 0.0);
            let (s, w) = sweep(a0, a1)?;
            let minor = [-major[1] * ratio, major[0] * ratio, 0.0];
            let pts = ellipse_points(centre, major, minor, s, w);
            if ccw {
                Some(pts)
            } else {
                // mirrored across the major axis, as a clockwise arc is across its x axis
                let m = super::unit(major);
                Some(
                    pts.into_iter()
                        .map(|p| {
                            let d = [p[0] - centre[0], p[1] - centre[1]];
                            let along = d[0] * m[0] + d[1] * m[1];
                            let q = [2.0 * along * m[0] - d[0], 2.0 * along * m[1] - d[1]];
                            [centre[0] + q[0], centre[1] + q[1], 0.0]
                        })
                        .collect(),
                )
            }
        }
        4 => {
            let degree = c.take(94)? as usize;
            let rational = c.take(73).is_some_and(|f| f != 0.0);
            let _periodic = c.take(74);
            let (nk, nc) = (c.count(95)?, c.count(96)?);
            let knots = (0..nk).map(|_| c.take(40)).collect::<Option<Vec<f64>>>()?;
            let mut ctrl = Vec::with_capacity(nc);
            let mut weights = Vec::with_capacity(nc);
            for _ in 0..nc {
                ctrl.push(c.point2(10)?);
                weights.push(if rational { c.take(42).unwrap_or(1.0) } else { 1.0 });
            }
            let mut fit = Vec::new();
            // fit points (newer files only: in older ones a 97 here is the count of the boundary's source objects, followed
            // by their handles, not by points)
            if let Some(nf) = c.count(97) {
                for _ in 0..nf {
                    match c.point2(11) {
                        Some(p) => fit.push(p),
                        None => break,
                    }
                }
            }
            // start and end tangents, when written
            let tangents = match (c.point2(12), c.point2(13)) {
                (Some(start), Some(end)) => Some((start, end)),
                _ => None,
            };
            match (Nurbs { degree, knots, ctrl, weights }).points() {
                Some(p) => Some(p),
                None if fit.len() >= 2 => through(&fit, false, tangents),
                None => None,
            }
        }
        _ => None,
    }
}

/// Joins edges into one loop, each turned round where it runs the other way from the one before.
fn join(edges: Vec<Vec<[f64; 3]>>) -> Vec<[f64; 3]> {
    let d2 = |a: [f64; 3], b: [f64; 3]| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2);
    let mut out: Vec<[f64; 3]> = Vec::new();
    for mut e in edges {
        if e.is_empty() {
            continue;
        }
        if let Some(&end) = out.last() {
            if d2(end, e[e.len() - 1]) < d2(end, e[0]) {
                e.reverse();
            }
            if d2(end, e[0]) < 1e-18 {
                e.remove(0);
            }
        }
        out.extend(e);
    }
    if out.len() > 1 && d2(out[0], out[out.len() - 1]) < 1e-18 {
        out.pop();
    }
    out
}

/// A HATCH's boundary loops, each as points in the hatch's own system (z = 0). `None` when the boundary cannot be read.
pub(super) fn hatch_loops(e: &Ent) -> Option<Vec<Vec<[f64; 3]>>> {
    let mut c = Cursor { data: &e.data, at: 0 };
    if !c.to(91) {
        return None;
    }
    let paths = c.count(91)?;
    let mut loops = Vec::with_capacity(paths);
    for _ in 0..paths {
        if !c.to(92) {
            return None;
        }
        let kind = c.take(92)? as i32;
        let pts = if kind & 2 != 0 {
            let bulges = c.take(72).is_some_and(|f| f != 0.0);
            let _closed = c.take(73);
            let n = c.count(93)?;
            let mut v: Vec<([f64; 3], f64)> = Vec::with_capacity(n);
            for _ in 0..n {
                let p = c.point2(10)?;
                let b = if bulges { c.take(42).unwrap_or(0.0) } else { 0.0 };
                v.push((p, b));
            }
            let mut out = Vec::new();
            for k in 0..v.len() {
                let (p, b) = v[k];
                let q = v[(k + 1) % v.len()].0;
                let mut seg = bulge_points(p, q, b);
                seg.pop();
                out.extend(seg);
            }
            out
        } else {
            let n = c.count(93)?;
            let edges = (0..n).map(|_| hatch_edge(&mut c)).collect::<Option<Vec<_>>>()?;
            join(edges)
        };
        loops.push(pts);
    }
    Some(loops)
}

/// The signed area of a loop in its xy plane (positive when it runs counter-clockwise).
pub(super) fn area(pts: &[[f64; 3]]) -> f64 {
    (0..pts.len())
        .map(|i| {
            let (p, q) = (pts[i], pts[(i + 1) % pts.len()]);
            p[0] * q[1] - q[0] * p[1]
        })
        .sum::<f64>()
        / 2.0
}

/// Whether `p` is inside the loop (in its xy plane), by the even-odd rule.
pub(super) fn inside(p: [f64; 3], pts: &[[f64; 3]]) -> bool {
    let mut odd = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            odd = !odd;
        }
        j = i;
    }
    odd
}

/// Sorts loops into outlines and their holes: a loop inside an even number of others is an outline, one inside an odd
/// number a hole in the smallest outline round it. Each outline with the indices of its holes.
pub(super) fn outlines(loops: &[Vec<[f64; 3]>]) -> Vec<(usize, Vec<usize>)> {
    let areas: Vec<f64> = loops.iter().map(|l| area(l).abs()).collect();
    // a point inside the loop's own outline that lies on none of its edges: the middle of its first edge, moved a little in
    let probe = |l: &[[f64; 3]]| -> [f64; 3] {
        let (a, b) = (l[0], l[1]);
        let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, 0.0];
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt().max(1e-12);
        let s = area(l).signum() * len * 1e-6;
        [mid[0] - (b[1] - a[1]) / len * s, mid[1] + (b[0] - a[0]) / len * s, 0.0]
    };
    let around: Vec<Vec<usize>> = (0..loops.len())
        .map(|i| {
            let p = probe(&loops[i]);
            (0..loops.len()).filter(|&j| j != i && areas[j] > areas[i] && inside(p, &loops[j])).collect()
        })
        .collect();
    let mut out: Vec<(usize, Vec<usize>)> =
        (0..loops.len()).filter(|&i| around[i].len().is_multiple_of(2)).map(|i| (i, Vec::new())).collect();
    for i in (0..loops.len()).filter(|&i| !around[i].len().is_multiple_of(2)) {
        let parent =
            around[i].iter().copied().filter(|&j| around[j].len().is_multiple_of(2)).min_by(|&a, &b| areas[a].total_cmp(&areas[b]));
        if let Some(o) = parent.and_then(|j| out.iter_mut().find(|(k, _)| *k == j)) {
            o.1.push(i);
        }
    }
    out
}

/// The text of a TEXT (or ATTRIB) entity as shown: `%%` control codes turned into the signs they stand for or taken out.
pub(super) fn plain_text(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' && chars.peek() == Some(&'%') {
            chars.next();
            match chars.next() {
                Some('c' | 'C') => out.push('⌀'),
                Some('d' | 'D') => out.push('°'),
                Some('p' | 'P') => out.push('±'),
                Some('%') => out.push('%'),
                Some('u' | 'U' | 'o' | 'O' | 'k' | 'K') => {} // underline, overline, strike-through on or off
                Some(d) if d.is_ascii_digit() => {
                    // %%nnn: the character with that number
                    let mut n = d.to_string();
                    while n.len() < 3 && chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        n.push(chars.next().unwrap_or('0'));
                    }
                    if let Some(ch) = n.parse::<u32>().ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                Some(other) => {
                    out.push_str("%%");
                    out.push(other);
                }
                None => out.push_str("%%"),
            }
        } else {
            out.push(c);
        }
    }
    unicode_escapes(&out)
}

/// `\U+XXXX` escapes as the characters they name.
fn unicode_escapes(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("\\U+") {
        let hex = rest.get(i + 3..i + 7).filter(|h| h.chars().all(|c| c.is_ascii_hexdigit()));
        match hex.and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
            Some(ch) => {
                out.push_str(&rest[..i]);
                out.push(ch);
                rest = &rest[i + 7..];
            }
            None => {
                out.push_str(&rest[..i + 3]);
                rest = &rest[i + 3..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of an MTEXT entity as shown: paragraphs as new lines, formatting codes (fonts, heights, colours, widths,
/// alignment, underlining...) and grouping braces taken out, stacked fractions as `a/b`, escaped characters as themselves.
pub(super) fn mtext(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' => {}
            // caret codes: ^J a new line, ^I a tab, "^ " the caret itself
            '^' if chars.peek().is_some_and(|c| matches!(c, 'J' | 'I' | ' ')) => match chars.next() {
                Some('J') => out.push('\n'),
                Some('I') => out.push('\t'),
                _ => out.push('^'),
            },
            '\\' => match chars.next() {
                Some('P' | 'X') => out.push('\n'),
                Some('~') => out.push('\u{a0}'),
                Some(ch @ ('\\' | '{' | '}')) => out.push(ch),
                Some('S') => {
                    // \Sa^b; \Sa/b; \Sa#b; a stacked fraction
                    let mut f = String::new();
                    for ch in chars.by_ref() {
                        if ch == ';' {
                            break;
                        }
                        f.push(if matches!(ch, '^' | '#') { '/' } else { ch });
                    }
                    out.push_str(f.trim());
                }
                // codes with a value up to a semicolon: font, height, width, tracking, slant, alignment, colour, indents...
                Some('f' | 'F' | 'H' | 'W' | 'T' | 'Q' | 'A' | 'C' | 'c' | 'p') => {
                    for ch in chars.by_ref() {
                        if ch == ';' {
                            break;
                        }
                    }
                }
                // on and off switches: underline, overline, strike-through
                Some('L' | 'l' | 'O' | 'o' | 'K' | 'k') => {}
                Some('U') if chars.peek() == Some(&'+') => {
                    chars.next();
                    let hex: String = (0..4).filter_map(|_| chars.next_if(|c| c.is_ascii_hexdigit())).collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    plain_text(&out).trim().to_string()
}
