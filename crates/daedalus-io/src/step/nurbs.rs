//! B-spline curves and surfaces as STEP writes them (B_SPLINE_CURVE_WITH_KNOTS and B_SPLINE_SURFACE_WITH_KNOTS, the Bezier,
//! uniform and quasi-uniform forms, and rational ones with weights), evaluated with their first derivatives. The basis
//! functions come from the Cox-de Boor recurrence and their derivatives from those of one degree less, as The NURBS Book
//! (Piegl and Tiller, chapter 2) gives them; a rational curve or surface is worked in weighted coordinates and divided by
//! its weight (chapter 4).

use super::V3;

/// The highest degree read: far past what modellers write, so a number in a file cannot size the work.
const MAX_DEGREE: usize = 25;

/// A knot vector, each knot written out as often as its multiplicity says, and the degree it goes with.
#[derive(Clone, Debug)]
pub(super) struct Knots {
    t: Vec<f64>,
    p: usize,
}

/// The knots a curve's or surface's form stands for when the file gives none.
#[derive(Clone, Copy, Debug)]
pub(super) enum Implied {
    /// Bezier pieces: the ends degree + 1 times, the joins between pieces degree times.
    Bezier,
    /// Evenly spaced, each once.
    Uniform,
    /// Evenly spaced, the first and last degree + 1 times.
    QuasiUniform,
}

impl Knots {
    /// From STEP's distinct knots and their multiplicities, for `count` control points; None when they do not fit them.
    pub fn new(degree: usize, mults: &[usize], knots: &[f64], count: usize) -> Option<Knots> {
        if !(1..=MAX_DEGREE).contains(&degree) || count <= degree || mults.len() != knots.len() {
            return None;
        }
        let want = count + degree + 1;
        let mut t = Vec::with_capacity(want);
        for (&m, &k) in mults.iter().zip(knots) {
            if m == 0 || m > want - t.len() || !k.is_finite() {
                return None;
            }
            t.extend(std::iter::repeat_n(k, m));
        }
        Knots::checked(t, degree, count)
    }

    pub fn implied(form: Implied, degree: usize, count: usize) -> Option<Knots> {
        if !(1..=MAX_DEGREE).contains(&degree) || count <= degree {
            return None;
        }
        let n = count + degree + 1;
        let t: Vec<f64> = match form {
            Implied::Bezier => {
                if !(count - 1).is_multiple_of(degree) {
                    return None;
                }
                let pieces = (count - 1) / degree;
                (0..n).map(|i| (i.saturating_sub(1) / degree).min(pieces) as f64).collect()
            }
            Implied::Uniform => (0..n).map(|i| i as f64).collect(),
            Implied::QuasiUniform => (0..n).map(|i| (i.clamp(degree, count) - degree) as f64).collect(),
        };
        Knots::checked(t, degree, count)
    }

    fn checked(t: Vec<f64>, p: usize, count: usize) -> Option<Knots> {
        if t.len() != count + p + 1 || t.windows(2).any(|w| w[1] < w[0]) {
            return None;
        }
        let k = Knots { t, p };
        let (a, b) = k.range();
        (a < b).then_some(k)
    }

    /// The part of the parameter the curve covers: from the knot at the degree to the one as far from the end.
    pub fn range(&self) -> (f64, f64) {
        (self.t[self.p], self.t[self.t.len() - self.p - 1])
    }

    /// How many control points the knots are for.
    fn count(&self) -> usize {
        self.t.len() - self.p - 1
    }

    /// The spans (stretches between two different knots) in the range.
    pub fn spans(&self) -> usize {
        (self.p..self.count()).filter(|&i| self.t[i] < self.t[i + 1]).count()
    }

    /// The knots inside the range written at least as often as the degree: where the pieces either side need meet only at
    /// a point, so a curve may turn a corner there.
    pub fn joins(&self) -> Vec<f64> {
        let (a, b) = self.range();
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.t.len() {
            let x = self.t[i];
            let m = self.t[i..].iter().take_while(|&&y| y == x).count();
            if x > a && x < b && m >= self.p {
                out.push(x);
            }
            i += m;
        }
        out
    }

    /// The span x is in: the k with t[k] <= x < t[k + 1], the last span at the end of the range.
    fn span(&self, x: f64) -> usize {
        let mut k = self.p;
        for i in self.p..self.count() {
            if self.t[i] < self.t[i + 1] && self.t[i] <= x {
                k = i;
            }
        }
        k
    }

    /// The basis functions of degree j at x in span k, from those of degree j - 1 (`below`): N[k - j + r] for r = 0..=j.
    fn raise(&self, k: usize, x: f64, j: usize, below: &[f64]) -> Vec<f64> {
        let t = &self.t;
        (0..=j)
            .map(|r| {
                let i = k + r - j;
                let a = if r > 0 && t[i + j] > t[i] { (x - t[i]) / (t[i + j] - t[i]) * below[r - 1] } else { 0.0 };
                let b = if r < j && t[i + j + 1] > t[i + 1] { (t[i + j + 1] - x) / (t[i + j + 1] - t[i + 1]) * below[r] } else { 0.0 };
                a + b
            })
            .collect()
    }

    /// The basis functions that are not zero at x (kept within the range), their first derivatives, and the index of the
    /// first of them.
    pub fn basis(&self, x: f64) -> (usize, Vec<f64>, Vec<f64>) {
        let (a, b) = self.range();
        let x = if x.is_finite() { x.clamp(a, b) } else { a };
        let (k, p, t) = (self.span(x), self.p, &self.t);
        let mut n = vec![1.0];
        for j in 1..p {
            n = self.raise(k, x, j, &n);
        }
        // each derivative from two functions of one degree less
        let d: Vec<f64> = (0..=p)
            .map(|r| {
                let i = k + r - p;
                let a = if r > 0 && t[i + p] > t[i] { n[r - 1] / (t[i + p] - t[i]) } else { 0.0 };
                let b = if r < p && t[i + p + 1] > t[i + 1] { n[r] / (t[i + p + 1] - t[i + 1]) } else { 0.0 };
                p as f64 * (a - b)
            })
            .collect();
        (k - p, self.raise(k, x, p, &n), d)
    }

    /// The same knots run backwards (each t becomes -t), for a curve or surface turned end for end.
    fn reversed(&self) -> Knots {
        Knots { t: self.t.iter().rev().map(|t| -t).collect(), p: self.p }
    }
}

/// Control points as weighted coordinates (x w, y w, z w, w); None when a weight is not above zero or a number not finite.
fn weigh(points: &[V3], weights: Option<&[f64]>) -> Option<Vec<[f64; 4]>> {
    if weights.is_some_and(|w| w.len() != points.len()) {
        return None;
    }
    points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let w = weights.map_or(1.0, |w| w[i]);
            (w > 0.0 && w.is_finite() && p.iter().all(|c| c.is_finite())).then(|| [p[0] * w, p[1] * w, p[2] * w, w])
        })
        .collect()
}

/// A point and a derivative from weighted coordinates and their derivative: divided by the weight (the quotient rule).
fn unweigh(a: [f64; 4], d: [f64; 4]) -> (V3, V3) {
    let w = a[3];
    let p = [a[0] / w, a[1] / w, a[2] / w];
    (p, [(d[0] - d[3] * p[0]) / w, (d[1] - d[3] * p[1]) / w, (d[2] - d[3] * p[2]) / w])
}

#[derive(Clone, Debug)]
pub(super) struct Curve {
    knots: Knots,
    pts: Vec<[f64; 4]>,
}

impl Curve {
    /// None when the points, the weights (rational) and the knots do not fit together.
    pub fn new(knots: Knots, points: &[V3], weights: Option<&[f64]>) -> Option<Curve> {
        if points.len() != knots.count() {
            return None;
        }
        Some(Curve { pts: weigh(points, weights)?, knots })
    }

    pub fn range(&self) -> (f64, f64) {
        self.knots.range()
    }

    pub fn spans(&self) -> usize {
        self.knots.spans()
    }

    /// Where the curve may turn a corner (see `Knots::joins`).
    pub fn joins(&self) -> Vec<f64> {
        self.knots.joins()
    }

    /// The control points.
    pub fn points(&self) -> impl Iterator<Item = V3> + '_ {
        self.pts.iter().map(|q| [q[0] / q[3], q[1] / q[3], q[2] / q[3]])
    }

    /// The point at x and the derivative there.
    pub fn eval(&self, x: f64) -> (V3, V3) {
        let (first, n, d) = self.knots.basis(x);
        let (mut a, mut b) = ([0.0; 4], [0.0; 4]);
        for r in 0..n.len() {
            let q = self.pts[first + r];
            for c in 0..4 {
                a[c] += n[r] * q[c];
                b[c] += d[r] * q[c];
            }
        }
        unweigh(a, b)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Surface {
    u: Knots,
    v: Knots,
    /// The control points row by row: row i along u, j along v within it.
    pts: Vec<[f64; 4]>,
}

impl Surface {
    /// `net[i][j]` the control point i along u and j along v (as STEP lists them); None when the net is not as the knots
    /// say, or a weight or number is wrong.
    pub fn new(u: Knots, v: Knots, net: &[Vec<V3>], weights: Option<&[Vec<f64>]>) -> Option<Surface> {
        if net.len() != u.count() || net.iter().any(|row| row.len() != v.count()) || weights.is_some_and(|w| w.len() != net.len()) {
            return None;
        }
        let mut pts = Vec::with_capacity(u.count() * v.count());
        for (i, row) in net.iter().enumerate() {
            pts.extend(weigh(row, weights.map(|w| w[i].as_slice()))?);
        }
        Some(Surface { u, v, pts })
    }

    pub fn ranges(&self) -> [(f64, f64); 2] {
        [self.u.range(), self.v.range()]
    }

    pub fn spans(&self) -> [usize; 2] {
        [self.u.spans(), self.v.spans()]
    }

    /// How many control points there are along u and along v.
    pub fn counts(&self) -> [usize; 2] {
        [self.u.count(), self.v.count()]
    }

    /// The control point i along u, j along v.
    pub fn point(&self, i: usize, j: usize) -> V3 {
        let q = self.pts[i * self.v.count() + j];
        [q[0] / q[3], q[1] / q[3], q[2] / q[3]]
    }

    /// The point at (u, v) and the derivatives along u and along v there.
    pub fn eval(&self, u: f64, v: f64) -> (V3, V3, V3) {
        let (fu, nu, du) = self.u.basis(u);
        let (fv, nv, dv) = self.v.basis(v);
        let cols = self.v.count();
        let (mut s, mut su, mut sv) = ([0.0; 4], [0.0; 4], [0.0; 4]);
        for a in 0..nu.len() {
            for b in 0..nv.len() {
                let q = self.pts[(fu + a) * cols + fv + b];
                for c in 0..4 {
                    s[c] += nu[a] * nv[b] * q[c];
                    su[c] += du[a] * nv[b] * q[c];
                    sv[c] += nu[a] * dv[b] * q[c];
                }
            }
        }
        let (p, pu) = unweigh(s, su);
        let (_, pv) = unweigh(s, sv);
        (p, pu, pv)
    }

    /// The same surface with u and v swapped and the new v run backwards, S'(u, v) = S(-v, u): turned a quarter in its own
    /// plane, so its normal (S_u x S_v) stays the same.
    pub fn turned(&self) -> Surface {
        let [nu, nv] = self.counts();
        let mut pts = Vec::with_capacity(self.pts.len());
        for i in 0..nv {
            for j in 0..nu {
                pts.push(self.pts[(nu - 1 - j) * nv + i]);
            }
        }
        Surface { u: self.v.clone(), v: self.u.reversed(), pts }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: V3, b: V3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-12)
    }

    #[test]
    fn a_rational_quadratic_is_a_true_quarter_circle() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let k = Knots::new(2, &[3, 3], &[0.0, 1.0], 3).unwrap();
        let c = Curve::new(k, &[[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], Some(&[1.0, w, 1.0])).unwrap();
        for i in 0..=10 {
            let (p, d) = c.eval(i as f64 / 10.0);
            assert!((p[0].hypot(p[1]) - 1.0).abs() < 1e-14, "{p:?}");
            // the derivative is along the circle
            assert!((p[0] * d[0] + p[1] * d[1]).abs() < 1e-12, "{p:?} {d:?}");
        }
        assert!(near(c.eval(0.5).0, [w, w, 0.0]));
    }

    #[test]
    fn basis_functions_add_up_to_one_and_their_derivatives_to_nothing() {
        let k = Knots::new(3, &[4, 1, 2, 4], &[0.0, 0.3, 0.5, 2.0], 7).unwrap();
        for i in 0..=40 {
            let (_, n, d) = k.basis(2.0 * i as f64 / 40.0);
            assert!((n.iter().sum::<f64>() - 1.0).abs() < 1e-14 && d.iter().sum::<f64>().abs() < 1e-12, "{n:?} {d:?}");
        }
        // the derivative matches a difference of points on a curve
        let pts: Vec<V3> = (0..7).map(|i| [i as f64, (i * i) as f64 * 0.1, (i % 3) as f64]).collect();
        let c = Curve::new(k, &pts, None).unwrap();
        let (x, h) = (0.7, 1e-6);
        let (a, b) = (c.eval(x - h).0, c.eval(x + h).0);
        let d = c.eval(x).1;
        assert!((0..3).all(|j| ((b[j] - a[j]) / (2.0 * h) - d[j]).abs() < 1e-6), "{d:?}");
    }

    #[test]
    fn knots_that_do_not_fit_their_points_are_refused() {
        assert!(Knots::new(2, &[3, 3], &[0.0, 1.0], 4).is_none(), "too few knots");
        assert!(Knots::new(2, &[3, 3], &[1.0, 0.0], 3).is_none(), "running backwards");
        assert!(Knots::new(0, &[1, 1], &[0.0, 1.0], 1).is_none(), "degree 0");
        assert!(Knots::new(2, &[3, 3], &[0.0, f64::NAN], 3).is_none());
        assert!(Knots::implied(Implied::Bezier, 3, 5).is_none(), "5 points are no cubic Bezier pieces");
        let b = Knots::implied(Implied::Bezier, 2, 5).unwrap();
        assert_eq!(b.t, vec![0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 2.0]);
        assert_eq!(Knots::implied(Implied::QuasiUniform, 2, 4).unwrap().t, vec![0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0]);
    }

    #[test]
    fn a_surface_turned_a_quarter_keeps_its_points_and_normal() {
        let ku = Knots::new(2, &[3, 3], &[0.0, 1.0], 3).unwrap();
        let kv = Knots::new(1, &[2, 2], &[0.0, 1.0], 2).unwrap();
        let net =
            vec![vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.5]], vec![[1.0, 0.0, 1.0], [1.0, 1.0, 0.0]], vec![[2.0, 0.0, 0.0], [2.0, 1.0, 2.0]]];
        let s = Surface::new(ku, kv, &net, None).unwrap();
        let t = s.turned();
        let (u, v) = (0.3, 0.8);
        let (p, pu, pv) = s.eval(u, v);
        let (q, qu, qv) = t.eval(v, -u);
        assert!(near(p, q));
        let (n, m) = (super::super::cross(pu, pv), super::super::cross(qu, qv));
        assert!(near(n, m), "{n:?} {m:?}");
    }
}
