//! The DXF shapes that take more than a few lines to read: splines, ellipses, hatch boundaries and the text in TEXT and
//! MTEXT entities. Layouts follow the public DXF reference.

use super::{arc_points, bulge_points, Ent, CIRCLE_SEGMENTS};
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

/// Points through `fit` points (a spline given only by the points it passes through): a centripetal Catmull-Rom curve, which
/// passes through each of them without loops or cusps. AutoCAD fits its own cubic through them, so the two can differ a little
/// between the points.
pub(super) fn through(fit: &[[f64; 3]], closed: bool) -> Vec<[f64; 3]> {
    let mut pts: Vec<[f64; 3]> = Vec::new();
    for &p in fit {
        if pts.last() != Some(&p) {
            pts.push(p);
        }
    }
    if closed && pts.len() > 2 && pts.first() == pts.last() {
        pts.pop();
    }
    let n = pts.len();
    if n < 3 {
        return pts;
    }
    let get = |i: isize| -> [f64; 3] {
        if closed {
            pts[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            // one point before the first, mirrored from the second
            [0, 1, 2].map(|k| 2.0 * pts[0][k] - pts[1][k])
        } else if i as usize >= n {
            [0, 1, 2].map(|k| 2.0 * pts[n - 1][k] - pts[n - 2][k])
        } else {
            pts[i as usize]
        }
    };
    let segments = if closed { n } else { n - 1 };
    let per = (MAX_SPLINE_POINTS / segments).clamp(1, SPAN_SEGMENTS);
    let mut out = vec![pts[0]];
    for s in 0..segments {
        let i = s as isize;
        let q = [get(i - 1), get(i), get(i + 1), get(i + 2)];
        for k in 1..=per {
            out.push(catmull_rom(q, k as f64 / per as f64));
        }
    }
    out
}

/// The centripetal Catmull-Rom point a fraction `s` of the way from `q[1]` to `q[2]` (Barry and Goldman's form).
fn catmull_rom(q: [[f64; 3]; 4], s: f64) -> [f64; 3] {
    let dist = |a: [f64; 3], b: [f64; 3]| ((0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f64>()).sqrt().sqrt().max(1e-12);
    let t0 = 0.0;
    let t1 = t0 + dist(q[0], q[1]);
    let t2 = t1 + dist(q[1], q[2]);
    let t3 = t2 + dist(q[2], q[3]);
    let t = t1 + (t2 - t1) * s;
    let mix = |a: [f64; 3], b: [f64; 3], ta: f64, tb: f64| -> [f64; 3] {
        let (u, v) = ((tb - t) / (tb - ta), (t - ta) / (tb - ta));
        [0, 1, 2].map(|k| a[k] * u + b[k] * v)
    };
    let a1 = mix(q[0], q[1], t0, t1);
    let a2 = mix(q[1], q[2], t1, t2);
    let a3 = mix(q[2], q[3], t2, t3);
    let b1 = mix(a1, a2, t0, t2);
    let b2 = mix(a2, a3, t1, t3);
    mix(b1, b2, t1, t2)
}

/// A SPLINE entity's points (in world coordinates) and whether it closes: from its control points, knots and weights, or,
/// when it has none that make a curve, through its fit points. `None` when neither gives a curve.
pub(super) fn spline(e: &Ent) -> Option<(Vec<[f64; 3]>, bool)> {
    let mut knots = Vec::new();
    let mut weights = Vec::new();
    let mut ctrl: Vec<[f64; 3]> = Vec::new();
    let mut fit: Vec<[f64; 3]> = Vec::new();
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
    (fit.len() >= 2).then(|| (through(&fit, closed), closed))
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
            let _ = (c.point2(12), c.point2(13));
            match (Nurbs { degree, knots, ctrl, weights }).points() {
                Some(p) => Some(p),
                None if fit.len() >= 2 => Some(through(&fit, false)),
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
