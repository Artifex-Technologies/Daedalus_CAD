//! The solver behind [`super::Sketch`]. Each constraint is one or two residuals, zero when it holds, in metres (the angular
//! ones are an angle times the lines' or radii's mean length). Their derivatives are exact: every formula is worked out on
//! dual numbers, which carry the derivative by each unknown through every step by the chain rule (no differences are
//! taken).
//!
//! The unknowns are moved by damped least squares (Levenberg-Marquardt) in its smallest-step form: each step solves
//! `(J W⁻¹ Jᵀ + λ) y = r` and moves by `-W⁻¹ Jᵀ y`, the smallest change, weighed by `W`, that mends the residuals to first
//! order. That is the same step as `(Jᵀ J + λ W) δ = -Jᵀ r`, solved on the side with the rows. `λ` shrinks after a step
//! that helps and grows after one that does not. A part that ends with residuals left is in conflict: at that least-squares
//! compromise `Jᵀ r = 0`, so the constraints with residuals left are the ones pulling against each other.
//!
//! What is free is read from the derivatives at the solution (Gram-Schmidt on the rows): the degrees of freedom are the
//! unknowns less the independent rows, and an unknown is held when its direction lies in the rows' span. The rows that
//! the rows before them already make give the ties between the rows (combinations that come to nothing); a constraint is
//! redundant when the ties make each of its rows from the other constraints' rows.

use super::{CircleId, Constraint, LineId, Pt, Sketch};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI};
use std::ops::{Add, Div, Mul, Sub};

/// The most unknowns one constraint reads: a tangent's line's ends (4), its circle's centre and radius (3) and the point
/// where they touch, which may be another arc's end (that arc's centre, radius and angle: 4).
const N: usize = 11;

/// The most steps a part takes.
const MAX_STEPS: usize = 200;

/// Damping, as a share of the largest diagonal entry of `J W⁻¹ Jᵀ`: where it starts, and its floor and ceiling.
const DAMPING: f64 = 1e-3;
const DAMPING_MIN: f64 = 1e-12;
const DAMPING_MAX: f64 = 1e10;

/// A value and its derivatives by the unknowns one constraint reads (see [`Local`]).
#[derive(Debug, Clone, Copy)]
struct D {
    v: f64,
    d: [f64; N],
}

impl D {
    fn c(v: f64) -> D {
        D { v, d: [0.0; N] }
    }

    /// A function of this value, given the function's value and slope here.
    fn chain(self, v: f64, slope: f64) -> D {
        D { v, d: self.d.map(|x| x * slope) }
    }

    /// A function of this value and `o`, given the function's value and its slopes by each.
    fn chain2(self, o: D, v: f64, by_self: f64, by_o: f64) -> D {
        let mut d = self.d.map(|x| x * by_self);
        d.iter_mut().zip(o.d).for_each(|(a, b)| *a += b * by_o);
        D { v, d }
    }

    /// The square root of a value more than nought (at nought it has no slope: see [`norm`]).
    fn sqrt(self) -> D {
        let s = self.v.sqrt();
        self.chain(s, 0.5 / s)
    }

    fn sin(self) -> D {
        self.chain(self.v.sin(), self.v.cos())
    }

    fn cos(self) -> D {
        self.chain(self.v.cos(), -self.v.sin())
    }

    /// The angle of the direction (`x`, this value), as [`f64::atan2`].
    fn atan2(self, x: D) -> D {
        let q = x.v * x.v + self.v * self.v;
        self.chain2(x, self.v.atan2(x.v), x.v / q, -self.v / q)
    }
}

impl Add for D {
    type Output = D;
    fn add(self, o: D) -> D {
        self.chain2(o, self.v + o.v, 1.0, 1.0)
    }
}

impl Sub for D {
    type Output = D;
    fn sub(self, o: D) -> D {
        self.chain2(o, self.v - o.v, 1.0, -1.0)
    }
}

impl Mul for D {
    type Output = D;
    fn mul(self, o: D) -> D {
        self.chain2(o, self.v * o.v, o.v, self.v)
    }
}

impl Div for D {
    type Output = D;
    fn div(self, o: D) -> D {
        let v = self.v / o.v;
        self.chain2(o, v, 1.0 / o.v, -v / o.v)
    }
}

impl Mul<f64> for D {
    type Output = D;
    fn mul(self, k: f64) -> D {
        self.chain(self.v * k, k)
    }
}

impl Sub<f64> for D {
    type Output = D;
    fn sub(self, k: f64) -> D {
        D { v: self.v - k, d: self.d }
    }
}

type P = [D; 2];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: P, b: P) -> D {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: P, b: P) -> D {
    a[0] * b[1] - a[1] * b[0]
}

/// The length of `a`. Where it is nought the length has no slope of its own, so it is taken along the plane's `u` axis: a
/// distance or a length asked of what is at one place pulls it apart that way.
fn norm(a: P) -> D {
    let q = dot(a, a);
    if q.v > 0.0 {
        q.sqrt()
    } else {
        a[0]
    }
}

/// How far the angle from direction `d` to direction `e` is past `value` (radians), within a quarter turn either way (lines
/// half a turn apart lie the same way), times the directions' mean length. An angle, not its sine or cosine: those have no
/// slope a quarter turn off, where lines drawn square to each other (or in line, for a perpendicular) start. No value when
/// either direction has no length.
fn turn(d: P, e: P, value: f64) -> D {
    let len = norm(d) * norm(e);
    let t = (cross(d, e) / len).atan2(dot(d, e) / len) - value;
    (t - PI * (t.v / PI).round()) * len.sqrt()
}

/// How far `p` lies to the left of the line from `a` through `b` (negative: to its right).
fn signed_distance(a: P, b: P, p: P) -> D {
    let d = sub(b, a);
    cross(d, sub(p, a)) / norm(d)
}

/// The unknowns one constraint reads, each given a slot in its duals as it is first read.
struct Local<'a> {
    s: &'a Sketch,
    x: &'a [f64],
    vars: [usize; N],
    n: usize,
}

impl<'a> Local<'a> {
    fn new(s: &'a Sketch, x: &'a [f64]) -> Self {
        Local { s, x, vars: [0; N], n: 0 }
    }

    fn var(&mut self, i: usize) -> D {
        let k = match self.vars[..self.n].iter().position(|&j| j == i) {
            Some(k) => k,
            None => {
                self.vars[self.n] = i;
                self.n += 1;
                self.n - 1
            }
        };
        let mut d = [0.0; N];
        d[k] = 1.0;
        D { v: self.x[i], d }
    }

    fn point(&mut self, p: Pt) -> P {
        match p {
            Pt::Point(q) => {
                let i = self.s.points[q.0];
                [self.var(i), self.var(i + 1)]
            }
            Pt::Start(c) | Pt::End(c) => {
                let first = self.s.circles[c.0].angles.expect("only an arc has ends: checked when the constraint was added");
                let (o, r) = self.circle(c);
                let t = self.var(first + usize::from(matches!(p, Pt::End(_))));
                [o[0] + r * t.cos(), o[1] + r * t.sin()]
            }
        }
    }

    fn line(&mut self, l: LineId) -> (P, P) {
        let [a, b] = self.s.lines[l.0];
        (self.point(a.into()), self.point(b.into()))
    }

    fn direction(&mut self, l: LineId) -> P {
        let (a, b) = self.line(l);
        sub(b, a)
    }

    /// A circle's centre and radius.
    fn circle(&mut self, c: CircleId) -> (P, D) {
        let k = self.s.circles[c.0];
        (self.point(k.centre.into()), self.var(k.radius))
    }

    /// How far the angle from line `k` to line `m` is past `value`, as [`turn`].
    fn lines_turn(&mut self, k: LineId, m: LineId, value: f64) -> D {
        let (d, e) = (self.direction(k), self.direction(m));
        turn(d, e, value)
    }
}

/// Where a point is, in the plane's coordinates.
pub(super) fn position(s: &Sketch, p: Pt) -> [f64; 2] {
    Local::new(s, &s.x).point(p).map(|c| c.v)
}

/// How a constraint that could hold more than one way holds, decided from the sketch at the start of a solve.
#[derive(Debug, Clone, Copy)]
enum Way {
    /// There is one way.
    Plain,
    /// The side of the line a tangent circle's centre or a dimensioned point is on: 1 left, -1 right.
    Side(f64),
    /// Two tangent circles touching from outside (`[1, 1]`: their centres the radii's sum apart) or from inside (the larger
    /// radius less the smaller).
    Touch([f64; 2]),
    /// Tangent at this point, which the constraints already put on both: a point on the line (one of its ends, or one put on
    /// it) that is on the circle, or a point on both circles. There the radius is square to the line, or the two radii lie
    /// along one line. (Held as a distance, the touch would be a double root where the point is also on both: the
    /// derivatives there say nothing about sliding along the tangent, and the solve would end only near it.)
    At(Pt),
}

/// Each constraint's [`Way`], from the sketch's coincident points and from where things are in `x`.
fn ways(s: &Sketch, x: &[f64]) -> Vec<Way> {
    let set = s.joined();
    // the points known to lie on each line and each circle: a line's ends, an arc's, the points put on them, and the points
    // made one with those
    let mut along: Vec<Vec<(usize, Pt)>> = s.lines.iter().map(|ends| ends.iter().map(|&p| (set(p.into()), p.into())).collect()).collect();
    let mut on: Vec<Vec<(usize, Pt)>> = vec![Vec::new(); s.circles.len()];
    for (k, c) in s.circles.iter().enumerate() {
        if c.angles.is_some() {
            on[k].extend([Pt::Start(CircleId(k)), Pt::End(CircleId(k))].map(|p| (set(p), p)));
        }
    }
    for (_, c) in &s.constraints {
        match c {
            Constraint::PointOnLine(p, k) => along[k.0].push((set(*p), *p)),
            Constraint::PointOnCircle(p, k) => on[k.0].push((set(*p), *p)),
            _ => {}
        }
    }
    // a point known to be on both
    let both = |a: &[(usize, Pt)], b: &[(usize, Pt)]| a.iter().find(|(q, _)| b.iter().any(|(r, _)| r == q)).map(|&(_, p)| p);
    let side = |d: D| Way::Side(if d.v < 0.0 { -1.0 } else { 1.0 });
    s.constraints
        .iter()
        .map(|(_, c)| {
            let mut l = Local::new(s, x);
            match c {
                Constraint::Tangent(k, c) => match both(&along[k.0], &on[c.0]) {
                    Some(p) => Way::At(p),
                    None => {
                        let (a, b) = l.line(*k);
                        let (o, _) = l.circle(*c);
                        side(signed_distance(a, b, o))
                    }
                },
                Constraint::TangentCircles(c, e) => match both(&on[c.0], &on[e.0]) {
                    Some(p) => Way::At(p),
                    None => {
                        let ((o1, r1), (o2, r2)) = (l.circle(*c), l.circle(*e));
                        let d = norm(sub(o1, o2)).v;
                        Way::Touch(if (d - (r1.v + r2.v)).abs() <= (d - (r1.v - r2.v).abs()).abs() {
                            [1.0, 1.0]
                        } else if r1.v >= r2.v {
                            [1.0, -1.0]
                        } else {
                            [-1.0, 1.0]
                        })
                    }
                },
                Constraint::DistanceToLine(p, k, _) => {
                    let (a, b) = l.line(*k);
                    let p = l.point(*p);
                    side(signed_distance(a, b, p))
                }
                _ => Way::Plain,
            }
        })
        .collect()
}

/// The sign a [`Way::Side`] gives (1 for any other way).
fn sign(way: Way) -> f64 {
    match way {
        Way::Side(s) => s,
        _ => 1.0,
    }
}

/// The radii's signs a [`Way::Touch`] gives (from outside for any other way).
fn touch(way: Way) -> [f64; 2] {
    match way {
        Way::Touch(t) => t,
        _ => [1.0, 1.0],
    }
}

/// Constraint `c`'s residuals at `x` (two for a point placed on a point, one otherwise) as duals over the unknowns it reads,
/// with `value` its dimension (metres, or radians for an angle) and `way` as [`ways`] gives it.
fn residuals<'a>(s: &'a Sketch, x: &'a [f64], c: &Constraint, value: f64, way: Way) -> (Local<'a>, [D; 2], usize) {
    let mut l = Local::new(s, x);
    let one = |r: D| ([r, D::c(0.0)], 1);
    let (r, count) = match c {
        Constraint::Coincident(p, q) => {
            let (a, b) = (l.point(*p), l.point(*q));
            ([a[0] - b[0], a[1] - b[1]], 2)
        }
        Constraint::Fixed(p, at) => {
            let a = l.point(*p);
            ([a[0] - at[0], a[1] - at[1]], 2)
        }
        Constraint::Horizontal(k) => {
            let (a, b) = l.line(*k);
            one(a[1] - b[1])
        }
        Constraint::Vertical(k) => {
            let (a, b) = l.line(*k);
            one(a[0] - b[0])
        }
        Constraint::Parallel(k, m) => one(l.lines_turn(*k, *m, 0.0)),
        Constraint::Perpendicular(k, m) => one(l.lines_turn(*k, *m, FRAC_PI_2)),
        Constraint::Angle(k, m, _) => one(l.lines_turn(*k, *m, value)),
        Constraint::EqualLength(k, m) => {
            let (d, e) = (l.direction(*k), l.direction(*m));
            one(norm(d) - norm(e))
        }
        Constraint::EqualRadius(c, e) => {
            let ((_, r1), (_, r2)) = (l.circle(*c), l.circle(*e));
            one(r1 - r2)
        }
        Constraint::Tangent(k, c) => {
            let (a, b) = l.line(*k);
            let (o, r) = l.circle(*c);
            match way {
                // the radius to the point square to the line
                Way::At(p) => {
                    let p = l.point(p);
                    one(turn(sub(b, a), sub(p, o), FRAC_PI_2))
                }
                _ => one(signed_distance(a, b, o) - r * sign(way)),
            }
        }
        Constraint::TangentCircles(c, e) => {
            let ((o1, r1), (o2, r2)) = (l.circle(*c), l.circle(*e));
            match way {
                // the two radii to the point in line
                Way::At(p) => {
                    let p = l.point(p);
                    one(turn(sub(p, o1), sub(p, o2), 0.0))
                }
                _ => {
                    let [s1, s2] = touch(way);
                    one(norm(sub(o1, o2)) - (r1 * s1 + r2 * s2))
                }
            }
        }
        Constraint::PointOnLine(p, k) => {
            let (a, b) = l.line(*k);
            let p = l.point(*p);
            one(signed_distance(a, b, p))
        }
        Constraint::PointOnCircle(p, c) => {
            let p = l.point(*p);
            let (o, r) = l.circle(*c);
            one(norm(sub(p, o)) - r)
        }
        Constraint::Distance(p, q, _) => {
            let (a, b) = (l.point(*p), l.point(*q));
            one(norm(sub(a, b)) - value)
        }
        Constraint::DistanceToLine(p, k, _) => {
            let (a, b) = l.line(*k);
            let p = l.point(*p);
            one(signed_distance(a, b, p) - value * sign(way))
        }
        Constraint::Length(k, _) => {
            let d = l.direction(*k);
            one(norm(d) - value)
        }
        Constraint::Radius(c, _) => {
            let (_, r) = l.circle(*c);
            one(r - value)
        }
    };
    (l, r, count)
}

/// The constraints split into parts that share no unknowns: each part's constraints and unknowns (indices, in order).
/// Unknowns no constraint reads are in no part.
fn parts(s: &Sketch, ways: &[Way]) -> Vec<(Vec<usize>, Vec<usize>)> {
    fn root(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    let mut up: Vec<usize> = (0..s.x.len()).collect();
    let reads: Vec<Vec<usize>> = s
        .constraints
        .iter()
        .zip(ways)
        .map(|((_, c), &way)| {
            let (l, ..) = residuals(s, &s.x, c, 0.0, way);
            l.vars[..l.n].to_vec()
        })
        .collect();
    for r in &reads {
        for w in r.windows(2) {
            let (a, b) = (root(&mut up, w[0]), root(&mut up, w[1]));
            up[a.max(b)] = a.min(b);
        }
    }
    let mut out: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    let mut part_of: HashMap<usize, usize> = HashMap::new();
    let mut place = |up: &mut [usize], out: &mut Vec<(Vec<usize>, Vec<usize>)>, i: usize| {
        let r = root(up, i);
        *part_of.entry(r).or_insert_with(|| {
            out.push((Vec::new(), Vec::new()));
            out.len() - 1
        })
    };
    for (k, r) in reads.iter().enumerate() {
        let p = place(&mut up, &mut out, r[0]);
        out[p].0.push(k);
    }
    let mut read = vec![false; s.x.len()];
    reads.iter().flatten().for_each(|&i| read[i] = true);
    for i in (0..s.x.len()).filter(|&i| read[i]) {
        let p = place(&mut up, &mut out, i);
        out[p].1.push(i);
    }
    out
}

/// One part's constraints and the unknowns that may move in it (its columns).
struct Part<'a> {
    s: &'a Sketch,
    cons: &'a [usize],
    cols: &'a [usize],
    col_of: HashMap<usize, usize>,
    values: &'a [f64],
    ways: &'a [Way],
}

impl<'a> Part<'a> {
    fn new(s: &'a Sketch, cons: &'a [usize], cols: &'a [usize], values: &'a [f64], ways: &'a [Way]) -> Self {
        Part { s, cons, cols, col_of: cols.iter().enumerate().map(|(k, &i)| (i, k)).collect(), values, ways }
    }

    /// The residuals at `x`, the constraint each is of, and their derivatives by the part's columns, row by row.
    fn rows(&self, x: &[f64]) -> (Vec<f64>, Vec<usize>, Vec<Vec<f64>>) {
        let (mut r, mut owner, mut j) = (Vec::new(), Vec::new(), Vec::new());
        for &k in self.cons {
            let (l, res, count) = residuals(self.s, x, &self.s.constraints[k].1, self.values[k], self.ways[k]);
            for d in &res[..count] {
                let mut row = vec![0.0; self.cols.len()];
                for (slot, &i) in l.vars[..l.n].iter().enumerate() {
                    if let Some(&c) = self.col_of.get(&i) {
                        row[c] += d.d[slot];
                    }
                }
                r.push(d.v);
                owner.push(k);
                j.push(row);
            }
        }
        (r, owner, j)
    }

    /// Moves the part's columns of `x` until its constraints hold to within `tol`; or the constraints left in conflict.
    fn solve(&self, x: &mut [f64], weight: &[f64], tol: f64) -> Result<(), Vec<usize>> {
        let (mut r, owner, mut j) = self.rows(x);
        let w: Vec<f64> = self.cols.iter().map(|&i| weight[i]).collect();
        let mut cost = sum_squares(&r);
        let mut damping = DAMPING;
        for _ in 0..MAX_STEPS {
            if max_abs(&r) <= tol {
                break;
            }
            let m = r.len();
            let a: Vec<Vec<f64>> =
                (0..m).map(|p| (0..m).map(|q| j[p].iter().zip(&j[q]).zip(&w).map(|((a, b), w)| a * b / w).sum()).collect()).collect();
            let largest = (0..m).map(|p| a[p][p]).fold(0.0, f64::max);
            if largest <= 0.0 {
                break;
            }
            let mut moved = false;
            while damping <= DAMPING_MAX {
                let mut b = a.clone();
                (0..m).for_each(|p| b[p][p] += damping * largest);
                if let Some(y) = cholesky_solve(b, &r) {
                    let mut next = x.to_vec();
                    for (c, &i) in self.cols.iter().enumerate() {
                        next[i] -= (0..m).map(|p| j[p][c] * y[p]).sum::<f64>() / w[c];
                    }
                    let (rn, _, jn) = self.rows(&next);
                    let cn = sum_squares(&rn);
                    if cn < cost {
                        x.copy_from_slice(&next);
                        (r, j, cost) = (rn, jn, cn);
                        damping = (damping / 10.0).max(DAMPING_MIN);
                        moved = true;
                        break;
                    }
                }
                damping *= 10.0;
            }
            if !moved {
                break;
            }
        }
        let worst = max_abs(&r);
        if worst <= tol {
            return Ok(());
        }
        let mut bad: Vec<usize> =
            owner.iter().zip(&r).filter(|(_, v)| v.is_nan() || v.abs() > tol.max(worst * 1e-6)).map(|(&k, _)| k).collect();
        bad.dedup();
        Err(bad)
    }
}

/// The sum of the residuals' squares; infinite when one has no value (a line squeezed to a point has no direction).
fn sum_squares(r: &[f64]) -> f64 {
    let c: f64 = r.iter().map(|v| v * v).sum();
    if c.is_nan() {
        f64::INFINITY
    } else {
        c
    }
}

/// The largest residual; infinite when one has no value.
fn max_abs(r: &[f64]) -> f64 {
    r.iter().fold(0.0, |m, v| if v.is_nan() { f64::INFINITY } else { m.max(v.abs()) })
}

/// How near zero a residual must be to hold: a hundred-billionth of the sketch's size, at least of a metre.
fn tolerance(x: &[f64]) -> f64 {
    1e-11 * x.iter().fold(1.0f64, |m, v| m.max(v.abs()))
}

/// Solves `a y = b` for a symmetric positive definite `a` (Cholesky); None when `a` is not positive definite.
fn cholesky_solve(mut a: Vec<Vec<f64>>, b: &[f64]) -> Option<Vec<f64>> {
    let n = b.len();
    for c in 0..n {
        let d = a[c][c] - a[c][..c].iter().map(|v| v * v).sum::<f64>();
        if d.is_nan() || d <= 0.0 {
            return None;
        }
        let d = d.sqrt();
        a[c][c] = d;
        for r in c + 1..n {
            let v = a[r][c] - a[r][..c].iter().zip(&a[c][..c]).map(|(p, q)| p * q).sum::<f64>();
            a[r][c] = v / d;
        }
    }
    // L z = b, then Lᵀ y = z
    let mut y = b.to_vec();
    for r in 0..n {
        y[r] = (y[r] - a[r][..r].iter().zip(&y[..r]).map(|(p, q)| p * q).sum::<f64>()) / a[r][r];
    }
    for r in (0..n).rev() {
        y[r] = (y[r] - (r + 1..n).map(|k| a[k][r] * y[k]).sum::<f64>()) / a[r][r];
    }
    Some(y)
}

/// Solves the sketch from where its unknowns are now, part by part, the unknowns in `held` kept as they are. Each step is
/// the smallest change weighed by `weight` (see the module's notes), so what the constraints leave free stays where it was;
/// a part whose constraints all hold is not touched. The unknowns solved, or the constraints (indices) left in conflict.
pub(super) fn solve(s: &Sketch, values: &[f64], held: &[usize], weight: &[f64]) -> Result<Vec<f64>, Vec<usize>> {
    let mut x = s.x.clone();
    let tol = tolerance(&x);
    let ways = ways(s, &x);
    let mut conflict = Vec::new();
    for (cons, unknowns) in parts(s, &ways) {
        let cols: Vec<usize> = unknowns.into_iter().filter(|i| !held.contains(i)).collect();
        if let Err(bad) = Part::new(s, &cons, &cols, values, &ways).solve(&mut x, weight, tol) {
            conflict.extend(bad);
        }
    }
    if conflict.is_empty() {
        Ok(x)
    } else {
        conflict.sort_unstable();
        Err(conflict)
    }
}

/// Adds `v` to the orthonormal `basis`, less its parts along it (twice over, so rounding leaves nothing along it) and made
/// unit length; false, and the basis as it was, when no more than `least` of it is left.
fn extend(basis: &mut Vec<Vec<f64>>, mut v: Vec<f64>, least: f64) -> bool {
    for _ in 0..2 {
        for q in basis.iter() {
            let along: f64 = v.iter().zip(q).map(|(a, b)| a * b).sum();
            v.iter_mut().zip(q).for_each(|(a, b)| *a -= along * b);
        }
    }
    let left = v.iter().map(|a| a * a).sum::<f64>().sqrt();
    if left <= least {
        return false;
    }
    basis.push(v.iter().map(|a| a / left).collect());
    true
}

/// The rows' span and the ties between them, each row taken at unit length: an orthonormal basis of the span, and the ties
/// (combinations of the rows that come to nothing, one for each row the rows before it already make), made orthonormal so
/// that how much of each row they hold can be compared.
fn span(rows: &[Vec<f64>]) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let (n, m) = (rows.first().map_or(0, Vec::len), rows.len());
    // each basis vector, followed by the combination of the rows it is
    let mut basis: Vec<Vec<f64>> = Vec::new();
    let mut ties: Vec<Vec<f64>> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let len = row.iter().map(|a| a * a).sum::<f64>().sqrt();
        let mut v = vec![0.0; n + m];
        if len > 0.0 {
            v.iter_mut().zip(row).for_each(|(a, b)| *a = b / len);
        }
        v[n + i] = 1.0;
        // twice over, so rounding leaves nothing along the basis
        for _ in 0..2 {
            for q in &basis {
                let along: f64 = v[..n].iter().zip(q).map(|(a, b)| a * b).sum();
                v.iter_mut().zip(q).for_each(|(a, b)| *a -= along * b);
            }
        }
        let left = v[..n].iter().map(|a| a * a).sum::<f64>().sqrt();
        if left > 1e-8 {
            basis.push(v.iter().map(|a| a / left).collect());
        } else {
            ties.push(v.split_off(n));
        }
    }
    basis.iter_mut().for_each(|q| q.truncate(n));
    let mut tied = Vec::new();
    for t in ties {
        extend(&mut tied, t, 0.0);
    }
    (basis, tied)
}

/// What the constraints leave free as the sketch stands: its degrees of freedom, the redundant constraints (indices: each
/// one whose rows of derivatives the other constraints' rows already make, so it may go and nothing more is free) and, for
/// each unknown, whether it can still move (its direction is not in the span of the rows).
pub(super) fn freedom(s: &Sketch, values: &[f64]) -> (usize, Vec<usize>, Vec<bool>) {
    let ways = ways(s, &s.x);
    let mut free = vec![true; s.x.len()];
    let mut dof = s.x.len();
    let mut redundant = Vec::new();
    for (cons, unknowns) in parts(s, &ways) {
        let (_, owner, rows) = Part::new(s, &cons, &unknowns, values, &ways).rows(&s.x);
        let (basis, ties) = span(&rows);
        dof -= basis.len();
        for (c, &i) in unknowns.iter().enumerate() {
            free[i] = basis.iter().map(|q| q[c] * q[c]).sum::<f64>() < 1.0 - 1e-6;
        }
        // the ties make a constraint's rows from the others' when, read at its rows, they are as many independent ones
        for &k in &cons {
            let mut held = Vec::new();
            if owner.iter().enumerate().filter(|&(_, &o)| o == k).all(|(i, _)| extend(&mut held, ties.iter().map(|t| t[i]).collect(), 1e-6))
            {
                redundant.push(k);
            }
        }
    }
    redundant.sort_unstable();
    (dof, redundant, free)
}
