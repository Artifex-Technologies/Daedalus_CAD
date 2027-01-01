//! Shapes fitted to points chosen on a scan, to start a model from: a plane by least squares, and a sphere and a cylinder by
//! least squares of the points' distances to their surfaces (geometric fitting, by Levenberg-Marquardt from a start that
//! needs no guess). Each comes with the root mean square of the points' distances to it. The points are the part of a scan
//! picked (`PointCloud::subset`); the sphere and the cylinder are fitted to them about their centroid and in units of their
//! spread, so that neither their size nor their place matters.
//!
//! Each fit makes the geometry to start from: the plane's `outline`, a rectangle round the points for
//! `Model::add_polygon`, and [`Cylinder::solid`] and [`Sphere::solid`], closed solids with soft edges for
//! `Model::place_group`.

use super::{add, cross, dot, in_a_plane, normal_equations, on_a_line, scale, spread, sub, unit, Lcg, PointCloud, FLAT, V};
use crate::{profile, Mesh, Plane};
use std::f64::consts::{PI, TAU};
use std::fmt;

/// Why no shape was fitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitError {
    /// Fewer points than the shape needs: three for a plane, four for a sphere, six for a cylinder.
    TooFewPoints { needed: usize, got: usize },
    /// The points lie on one line (or are one point).
    Collinear,
    /// The points lie in one plane: no sphere is fixed by them.
    Flat,
}

impl fmt::Display for FitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FitError::TooFewPoints { needed, got } => write!(f, "choose at least {needed} points. You chose {got}"),
            FitError::Collinear => write!(f, "the chosen points are all on one line"),
            FitError::Flat => write!(f, "the chosen points are all on one plane, so they don't make a sphere"),
        }
    }
}

impl std::error::Error for FitError {}

/// A plane fitted to points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneFit {
    pub plane: Plane,
    /// The smallest rectangle on the plane holding the points as they are seen on it, wound counter-clockwise round the
    /// plane's normal: a face to start a model from.
    pub outline: [V; 4],
    /// The root mean square of the points' distances to it, metres.
    pub rms: f64,
}

/// A sphere fitted to points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sphere {
    pub centre: V,
    pub radius: f64,
    /// The root mean square of the points' distances to its surface, metres.
    pub rms: f64,
}

/// A cylinder fitted to points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cylinder {
    /// The point of the axis halfway between the ends of the points along it.
    pub centre: V,
    /// The axis's direction, of unit length, its largest part positive (z before y before x on a tie).
    pub axis: V,
    pub radius: f64,
    /// How far the points run along the axis.
    pub length: f64,
    /// The root mean square of the points' distances to its side, metres.
    pub rms: f64,
}

impl Sphere {
    /// The sphere as a closed solid: `segments` sides round its equator and half as many from pole to pole, its poles
    /// straight above and below its centre, all its edges soft. None for fewer than four segments, or for no radius.
    pub fn solid(&self, segments: u32) -> Option<Mesh> {
        if segments < 4 || self.radius <= 0.0 {
            return None;
        }
        let bands = segments / 2;
        let at =
            |down: f64, round: f64| add(self.centre, scale([down.sin() * round.cos(), down.sin() * round.sin(), down.cos()], self.radius));
        // the top pole, the rings from the top down, the bottom pole
        let mut m = Mesh::new();
        m.add_vertex(at(0.0, 0.0));
        for i in 1..bands {
            for k in 0..segments {
                m.add_vertex(at(PI * i as f64 / bands as f64, TAU * k as f64 / segments as f64));
            }
        }
        let bottom = m.add_vertex(at(PI, 0.0));
        let ring = |i: u32, k: u32| 1 + (i - 1) * segments + k % segments;
        for k in 0..segments {
            m.add_face(vec![0, ring(1, k), ring(1, k + 1)]);
            for i in 1..bands - 1 {
                m.add_face(vec![ring(i, k), ring(i + 1, k), ring(i + 1, k + 1), ring(i, k + 1)]);
            }
            m.add_face(vec![ring(bands - 1, k), bottom, ring(bands - 1, k + 1)]);
        }
        m.seams = m.edges().into_iter().map(|(a, b)| [a, b]).collect();
        Some(m)
    }
}

impl Cylinder {
    /// The cylinder as a closed solid: its round of `segments` sides (SketchUp's circle has 24), its ends square to the axis
    /// where the points end along it, the edges between its sides soft. None for fewer than three segments, for no radius,
    /// or when it is too short beside its radius to be a solid (points on a flat ring).
    pub fn solid(&self, segments: u32) -> Option<Mesh> {
        if segments < 3 || self.radius <= 0.0 || self.length <= FLAT * self.radius {
            return None;
        }
        let end = Plane::from_point_normal(add(self.centre, scale(self.axis, -self.length / 2.0)), self.axis)?;
        let mut cap = Mesh::new();
        for k in 0..segments {
            let a = TAU * k as f64 / segments as f64;
            cap.add_vertex(end.to_world(self.radius * a.cos(), self.radius * a.sin()));
        }
        cap.add_face((0..segments).collect());
        // the turn between two sides is less than this, however many there are
        Some(profile::extrude(&cap, scale(self.axis, self.length), 2.0 * TAU / segments as f64))
    }
}

/// The plane nearest the points by least squares: through their centroid, square to the way they spread least (the
/// eigenvector of the smallest eigenvalue of their scatter matrix, which value is the sum of the squared distances). It faces
/// the way most of the points' normals do when they have them, or else the way of its largest part (z before y before x on
/// a tie: a plane lying flat faces up). Refused for fewer than three points, and for points on one line.
pub fn plane(points: &PointCloud) -> Result<PlaneFit, FitError> {
    let pts = &points.positions;
    enough(pts, 3)?;
    let (middle, values, directions) = spread(pts);
    if on_a_line(values) {
        return Err(FitError::Collinear);
    }
    let least = directions[0];
    let normal = match &points.normals {
        Some(normals) if normals.iter().map(|&n| dot(n, least)).sum::<f64>() < 0.0 => scale(least, -1.0),
        Some(_) => least,
        None => largest_positive(least),
    };
    let plane = Plane::from_point_normal(middle, normal).ok_or(FitError::Collinear)?;
    let seen: Vec<[f64; 2]> = pts.iter().map(|&p| [dot(sub(p, middle), plane.u), dot(sub(p, middle), plane.v)]).collect();
    let outline = smallest_rectangle(&seen).map(|[x, y]| plane.to_world(x, y));
    Ok(PlaneFit { plane, outline, rms: (values[0].max(0.0) / pts.len() as f64).sqrt() })
}

/// The sphere nearest the points by least squares of their distances to its surface (Levenberg-Marquardt over its centre
/// and radius), started from the sphere that solves |p|^2 = 2 c . p + k for its centre c (and k) by linear least squares,
/// as Kåsa (1976) fits a circle. Refused for fewer than four points, and for points on one line or in one plane (a circle
/// lies on any number of spheres).
pub fn sphere(points: &PointCloud) -> Result<Sphere, FitError> {
    let pts = &points.positions;
    enough(pts, 4)?;
    let (middle, values, _) = spread(pts);
    if on_a_line(values) {
        return Err(FitError::Collinear);
    }
    if in_a_plane(values) {
        return Err(FitError::Flat);
    }
    let (size, ys) = about_middle(pts, middle, values);
    let (m, r) = normal_equations(ys.iter().map(|&y| ([2.0 * y[0], 2.0 * y[1], 2.0 * y[2], 1.0], dot(y, y))));
    let [a, b, c, k] = solve(m, r).ok_or(FitError::Flat)?;
    let start = [a, b, c, (k + a * a + b * b + c * c).max(0.0).sqrt()];
    let rows = |x: &[f64; 4]| -> Vec<(f64, [f64; 4])> {
        ys.iter()
            .map(|&y| {
                let d = sub(y, [x[0], x[1], x[2]]);
                let l = dot(d, d).sqrt();
                let g = if l > 0.0 { scale(d, -1.0 / l) } else { [0.0; 3] };
                (l - x[3], [g[0], g[1], g[2], -1.0])
            })
            .collect()
    };
    let (x, cost) = least_squares(start, rows, |x, d| std::array::from_fn(|i| x[i] + d[i]));
    Ok(Sphere {
        centre: add(middle, scale([x[0], x[1], x[2]], size)),
        radius: x[3].abs() * size,
        rms: (cost / pts.len() as f64).sqrt() * size,
    })
}

/// How many directions spread over half a sphere the cylinder is fitted from, besides the ways the points spread.
const DIRECTIONS: usize = 100;

/// How many of the points, at most, the cylinder is fitted to from each first axis; the best of those fits is then fitted
/// to them all.
const TRIAL: usize = 200;

/// The first state of the draws of those points: the same draws on every run.
const TRIAL_SEED: u64 = 0xc71;

/// The cylinder nearest the points by least squares of their distances to its side (Levenberg-Marquardt over its axis and
/// radius). That sum has more than one minimum, the more so the fewer the points, so the cylinder is fitted from many first
/// axes and the best fit kept: the three ways the points spread (principal components), one of which is the axis of a long
/// piece or a flat ring, and a hundred directions spread evenly over half a sphere, about fifteen degrees apart, so that
/// one fit starts near the axis however few the points. Along each, the circle that fits the points as they are seen
/// along it (Kåsa 1976) gives the axis's place and the radius to start from. Each is fitted to at most two hundred of the
/// points (drawn from a fixed generator when there are more), and the best of them then to all the points. Refused for
/// fewer than six points (five lie on as many as six cylinders, Bottema and Veldkamp 1977), and for points on one line.
pub fn cylinder(points: &PointCloud) -> Result<Cylinder, FitError> {
    let pts = &points.positions;
    enough(pts, 6)?;
    let (middle, values, directions) = spread(pts);
    if on_a_line(values) {
        return Err(FitError::Collinear);
    }
    let (size, ys) = about_middle(pts, middle, values);
    let drawn;
    let trial = if ys.len() <= TRIAL {
        &ys
    } else {
        let mut g = Lcg(TRIAL_SEED);
        drawn = (0..TRIAL).map(|_| ys[g.below(ys.len())]).collect::<Vec<V>>();
        &drawn
    };
    let mut best: Option<(Axis, f64)> = None;
    for axis in directions.into_iter().chain(half_sphere(DIRECTIONS)) {
        let Some(start) = circle_along(trial, axis) else { continue };
        let (fit, cost) = least_squares(start, |s: &Axis| s.rows(trial), Axis::stepped);
        if best.as_ref().is_none_or(|b| cost < b.1) {
            best = Some((fit, cost));
        }
    }
    let (start, _) = best.ok_or(FitError::Collinear)?;
    let (fit, cost) = least_squares(start, |s: &Axis| s.rows(&ys), Axis::stepped);
    let axis = largest_positive(fit.axis);
    let along = ys.iter().map(|&y| dot(sub(y, fit.point), axis));
    let (lo, hi) = along.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), t| (lo.min(t), hi.max(t)));
    Ok(Cylinder {
        centre: add(middle, scale(add(fit.point, scale(axis, (lo + hi) / 2.0)), size)),
        axis,
        radius: fit.radius.abs() * size,
        length: (hi - lo) * size,
        rms: (cost / pts.len() as f64).sqrt() * size,
    })
}

/// A cylinder while it is fitted, about the points' centroid: the point of its axis nearest the centroid, the axis's
/// direction (of unit length) and the radius.
#[derive(Clone, Copy)]
struct Axis {
    point: V,
    axis: V,
    radius: f64,
}

impl Axis {
    /// Each point's distance to the side (its distance from the axis less the radius), and its gradient by the five numbers
    /// of a step (see [`Axis::stepped`]).
    fn rows(&self, ys: &[V]) -> Vec<(f64, [f64; 5])> {
        let (u, v) = across(self.axis);
        ys.iter()
            .map(|&y| {
                let w = sub(y, self.point);
                let a = dot(w, self.axis);
                let out = sub(w, scale(self.axis, a));
                let rho = dot(out, out).sqrt();
                let (cu, cv) = if rho > 0.0 { (dot(out, u) / rho, dot(out, v) / rho) } else { (0.0, 0.0) };
                (rho - self.radius, [-cu, -cv, -a * cu, -a * cv, -1.0])
            })
            .collect()
    }

    /// The cylinder after a step: its axis moved by the first two numbers along the two directions across it, then tilted
    /// about that point by the next two towards them, and its radius grown by the last.
    fn stepped(&self, d: &[f64; 5]) -> Axis {
        let (u, v) = across(self.axis);
        let point = add(self.point, add(scale(u, d[0]), scale(v, d[1])));
        let axis = unit(add(self.axis, add(scale(u, d[2]), scale(v, d[3])))).unwrap_or(self.axis);
        // the point of the new axis nearest the centroid, which the next tilt turns it about
        Axis { point: sub(point, scale(axis, dot(point, axis))), axis, radius: self.radius + d[4] }
    }
}

/// The cylinder along `axis` (of unit length) whose round is the circle that fits the points as they are seen along it: the
/// circle solving x^2 + y^2 = 2 a x + 2 b y + k by linear least squares (Kåsa 1976). None when the points seen along it lie
/// on a line.
fn circle_along(ys: &[V], axis: V) -> Option<Axis> {
    let (u, v) = across(axis);
    let (m, r) = normal_equations(ys.iter().map(|&y| {
        let (x, z) = (dot(y, u), dot(y, v));
        ([2.0 * x, 2.0 * z, 1.0], x * x + z * z)
    }));
    let [a, b, k] = solve(m, r)?;
    Some(Axis { point: add(scale(u, a), scale(v, b)), axis, radius: (k + a * a + b * b).max(0.0).sqrt() })
}

/// The smallest rectangle holding `points`, its corners counter-clockwise. One of its sides lies along an edge of their
/// convex hull (Freeman and Shapira 1975), so the rectangle along each edge is measured and the smallest kept.
fn smallest_rectangle(points: &[[f64; 2]]) -> [[f64; 2]; 4] {
    let hull = convex_hull(points);
    let along = |p: [f64; 2], d: [f64; 2]| p[0] * d[0] + p[1] * d[1];
    let range =
        |d: [f64; 2]| hull.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &p| (lo.min(along(p, d)), hi.max(along(p, d))));
    let mut best = (f64::INFINITY, [[0.0; 2]; 4]);
    for (i, &a) in hull.iter().enumerate() {
        let b = hull[(i + 1) % hull.len()];
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = dx.hypot(dy);
        if l == 0.0 {
            continue;
        }
        // along the edge, and square to it to the left
        let (s, t) = ([dx / l, dy / l], [-dy / l, dx / l]);
        let ((s0, s1), (t0, t1)) = (range(s), range(t));
        let area = (s1 - s0) * (t1 - t0);
        if area < best.0 {
            let at = |x: f64, y: f64| [s[0] * x + t[0] * y, s[1] * x + t[1] * y];
            best = (area, [at(s0, t0), at(s1, t0), at(s1, t1), at(s0, t1)]);
        }
    }
    best.1
}

/// The corners of the convex hull of `points`, counter-clockwise (Andrew's monotone chain).
fn convex_hull(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|p, q| p[0].total_cmp(&q[0]).then(p[1].total_cmp(&q[1])));
    let turn = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<[f64; 2]> = Vec::new();
    // the lower chain from left to right, then the upper one back
    for pass in [sorted.clone(), sorted.into_iter().rev().collect()] {
        let start = hull.len();
        for p in pass {
            while hull.len() >= start + 2 && turn(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        // its last corner is the next chain's first
        hull.pop();
    }
    hull
}

/// `count` directions spread evenly over half a sphere (z above 0), on a golden angle spiral: their heights are spread
/// evenly, as the area is.
fn half_sphere(count: usize) -> impl Iterator<Item = V> {
    let golden = PI * (3.0 - 5f64.sqrt());
    (0..count).map(move |i| {
        let z = (i as f64 + 0.5) / count as f64;
        let (r, a) = ((1.0 - z * z).sqrt(), golden * i as f64);
        [r * a.cos(), r * a.sin(), z]
    })
}

/// Two directions square to `d` (of unit length) and to each other.
fn across(d: V) -> (V, V) {
    // from the coordinate axis furthest from `d`, which is never along it
    let k = (0..3).min_by(|&a, &b| d[a].abs().total_cmp(&d[b].abs())).unwrap_or(0);
    let mut e = [0.0; 3];
    e[k] = 1.0;
    let c = cross(d, e);
    let u = scale(c, 1.0 / dot(c, c).sqrt());
    (u, cross(d, u))
}

/// `d`, turned round if need be so that its largest part is positive (z before y before x on a tie).
fn largest_positive(d: V) -> V {
    let k = (0..3).max_by(|&a, &b| d[a].abs().total_cmp(&d[b].abs())).unwrap_or(2);
    if d[k] < 0.0 {
        scale(d, -1.0)
    } else {
        d
    }
}

fn enough(pts: &[V], needed: usize) -> Result<(), FitError> {
    if pts.len() < needed {
        return Err(FitError::TooFewPoints { needed, got: pts.len() });
    }
    Ok(())
}

/// The unit the points are measured in for fitting (the root mean square of their distances from their centroid `middle`,
/// from the eigenvalues of their scatter matrix), and the points measured so from the centroid.
fn about_middle(pts: &[V], middle: V, spread: [f64; 3]) -> (f64, Vec<V>) {
    let size = ((spread[0] + spread[1] + spread[2]) / pts.len() as f64).sqrt();
    (size, pts.iter().map(|&p| scale(sub(p, middle), 1.0 / size)).collect())
}

/// The solution of a x = b for a symmetric positive definite `a`, through its Cholesky factors; None when it is not
/// positive definite.
fn solve<const N: usize>(a: [[f64; N]; N], b: [f64; N]) -> Option<[f64; N]> {
    let mut l = [[0.0; N]; N];
    for i in 0..N {
        for j in 0..=i {
            let s = a[i][j] - (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
            if i > j {
                l[i][j] = s / l[j][j];
            } else if s > 0.0 {
                l[i][i] = s.sqrt();
            } else {
                return None;
            }
        }
    }
    let mut y = [0.0; N];
    for i in 0..N {
        y[i] = (b[i] - (0..i).map(|k| l[i][k] * y[k]).sum::<f64>()) / l[i][i];
    }
    let mut x = [0.0; N];
    for i in (0..N).rev() {
        x[i] = (y[i] - (i + 1..N).map(|k| l[k][i] * x[k]).sum::<f64>()) / l[i][i];
    }
    Some(x)
}

/// Levenberg-Marquardt takes this many steps at most.
const MAX_STEPS: usize = 200;

/// The state that makes the sum of the squares of `rows` least, from `start`, and that sum: Levenberg-Marquardt (Levenberg
/// 1944, Marquardt 1963). `rows` gives each residual and its gradient by the `N` numbers of a step; `step` takes a step from
/// a state. Each step solves the normal equations of the gradients with their diagonal raised by a damping share of itself
/// (a floor under it, so a way the gradients do not move is held still); the damping grows ten times while the step would
/// make the sum larger, and shrinks ten times after one that makes it smaller. It stops when a step gains no more than
/// rounding, or when no step gains at all.
fn least_squares<S, const N: usize>(start: S, rows: impl Fn(&S) -> Vec<(f64, [f64; N])>, step: impl Fn(&S, &[f64; N]) -> S) -> (S, f64) {
    let squares = |r: &[(f64, [f64; N])]| r.iter().map(|(e, _)| e * e).sum::<f64>();
    let mut state = start;
    let mut now = rows(&state);
    let mut cost = squares(&now);
    let mut damping = 1e-3;
    for _ in 0..MAX_STEPS {
        let (h, g) = normal_equations(now.iter().map(|&(e, d)| (d, -e)));
        let top = (0..N).map(|i| h[i][i]).fold(0.0, f64::max);
        let better = loop {
            let mut damped = h;
            for (i, row) in damped.iter_mut().enumerate() {
                row[i] += damping * h[i][i].max(1e-9 * top);
            }
            if let Some(next) = solve(damped, g).map(|d| step(&state, &d)) {
                let then = rows(&next);
                let c = squares(&then);
                if c < cost {
                    break Some((next, then, c));
                }
            }
            damping *= 10.0;
            if damping > 1e12 {
                break None;
            }
        };
        let Some((next, then, c)) = better else { break };
        let gain = cost - c;
        (state, now, cost) = (next, then, c);
        damping = (damping / 10.0).max(1e-12);
        if gain <= 1e-15 * (cost + gain) {
            break;
        }
    }
    (state, cost)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::synthetic::{gauss, uniform, MM};
    use crate::{HalfEdgeMesh, Model};

    /// The angle between two lines, degrees (either way along them).
    fn angle(a: V, b: V) -> f64 {
        let c = cross(a, b);
        dot(c, c).sqrt().atan2(dot(a, b).abs()).to_degrees()
    }

    /// Two directions square to `n` and to each other.
    fn across(n: V) -> (V, V) {
        let p = Plane::from_point_normal([0.0; 3], n).unwrap();
        (p.u, p.v)
    }

    fn distance(a: V, b: V) -> f64 {
        let d = sub(a, b);
        dot(d, d).sqrt()
    }

    /// How far point `p` is from the line through `o` along the unit `d`.
    fn off_line(p: V, o: V, d: V) -> f64 {
        let c = cross(sub(p, o), d);
        dot(c, c).sqrt()
    }

    #[test]
    fn a_plane_is_fitted_to_noisy_points_with_their_spread() {
        let normal = unit([1.0, 2.0, 5.0]).unwrap();
        let origin = scale([10.0, 20.0, 5.0], MM);
        let (u, v) = across(normal);
        let noise = 0.01 * MM;
        let mut g = Lcg(3);
        let pts: Vec<V> = (0..500)
            .map(|_| {
                let (a, b) = (40.0 * MM * (uniform(&mut g) - 0.5), 30.0 * MM * (uniform(&mut g) - 0.5));
                add(add(origin, add(scale(u, a), scale(v, b))), scale(normal, noise * gauss(&mut g)))
            })
            .collect();
        let fit = plane(&PointCloud::new(pts.clone())).expect("a plane");
        assert!(angle(fit.plane.normal, normal) < 0.01, "{} degrees off", angle(fit.plane.normal, normal));
        assert!(dot(sub(fit.plane.origin, origin), normal).abs() < 0.002 * MM, "{:?}", fit.plane.origin);
        assert!((fit.rms / noise - 1.0).abs() < 0.15, "RMS {}", fit.rms);
        // without normals it faces the way its largest part is positive (up, here); with them, the way most of them face
        assert!(fit.plane.normal[2] > 0.0);
        let down = PointCloud { normals: Some(vec![scale(normal, -1.0); pts.len()]), ..PointCloud::new(pts) };
        assert!(dot(plane(&down).unwrap().plane.normal, normal) < -0.9999);
    }

    #[test]
    fn a_fitted_plane_gives_a_face_round_the_points() {
        let normal = unit([1.0, -2.0, 4.0]).unwrap();
        let origin = scale([5.0, 0.0, 12.0], MM);
        let (u, v) = across(normal);
        let mut g = Lcg(8);
        let pts: Vec<V> =
            (0..500).map(|_| add(origin, add(scale(u, 40.0 * MM * uniform(&mut g)), scale(v, 30.0 * MM * uniform(&mut g))))).collect();
        let fit = plane(&PointCloud::new(pts.clone())).unwrap();
        let [a, b, c, d] = fit.outline;
        // a rectangle on the plane, wound round its normal, as long and wide as the points spread
        for p in fit.outline {
            assert!(dot(sub(p, fit.plane.origin), fit.plane.normal).abs() < 1e-15, "{p:?} is off the plane");
        }
        let (along, across) = (sub(b, a), sub(d, a));
        assert!(dot(along, across).abs() < 1e-15 && distance(c, add(b, across)) < 1e-15, "{:?}", fit.outline);
        assert!(dot(cross(along, across), fit.plane.normal) > 0.0);
        let (long, wide) = (dot(along, along).sqrt(), dot(across, across).sqrt());
        let (short, far) = (long.min(wide), long.max(wide));
        assert!((far - 40.0 * MM).abs() < 0.5 * MM && (short - 30.0 * MM).abs() < 0.5 * MM, "{long} by {wide}");
        // every point, seen on the plane, is inside it and the sides touch the points
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for &p in &pts {
            let t = [dot(sub(p, a), along) / (long * long), dot(sub(p, a), across) / (wide * wide)];
            for k in 0..2 {
                (lo[k], hi[k]) = (lo[k].min(t[k]), hi[k].max(t[k]));
            }
        }
        assert!(lo.iter().all(|l| l.abs() < 1e-12) && hi.iter().all(|h| (h - 1.0).abs() < 1e-12), "{lo:?} {hi:?}");
        // a face of the model, facing the plane's way
        let mut model = Model::new();
        let face = model.add_polygon(&fit.outline).unwrap();
        assert!(dot(model.mesh().face_normal(face), fit.plane.normal) > 1.0 - 1e-12);
    }

    #[test]
    fn a_plane_needs_three_points_off_a_line() {
        let three = [[0.0, 0.0, 1.0], [2.0, 0.0, 1.0], [0.0, 3.0, 1.0]];
        let fit = plane(&PointCloud::new(three.to_vec())).unwrap();
        assert!(fit.rms < 1e-15 && fit.plane.normal == [0.0, 0.0, 1.0] && (fit.plane.origin[2] - 1.0).abs() < 1e-15, "{fit:?}");
        assert_eq!(plane(&PointCloud::new(three[..2].to_vec())), Err(FitError::TooFewPoints { needed: 3, got: 2 }));
        let line = (0..5).map(|i| scale([1.0, 2.0, 3.0], i as f64)).collect();
        assert_eq!(plane(&PointCloud::new(line)), Err(FitError::Collinear));
    }

    /// `count` points on a sphere round `centre` of `radius`, spread evenly within `cap` degrees of the direction `towards`,
    /// off it by `noise` (a standard deviation).
    fn on_sphere(centre: V, radius: f64, towards: V, cap: f64, count: usize, noise: f64, g: &mut Lcg) -> Vec<V> {
        let k = unit(towards).unwrap();
        let (u, v) = across(k);
        (0..count)
            .map(|_| {
                // even over the cap: its height along `towards` drawn evenly
                let z = 1.0 - uniform(g) * (1.0 - cap.to_radians().cos());
                let (s, a) = ((1.0 - z * z).sqrt(), TAU * uniform(g));
                let dir = add(scale(k, z), add(scale(u, s * a.cos()), scale(v, s * a.sin())));
                add(centre, scale(dir, radius + noise * gauss(g)))
            })
            .collect()
    }

    #[test]
    fn a_sphere_is_found_from_a_cap_of_it() {
        let (centre, radius) = (scale([5.0, -3.0, 12.0], MM), 20.0 * MM);
        let noise = 0.01 * MM;
        let fit = sphere(&PointCloud::new(on_sphere(centre, radius, [0.3, -0.2, 1.0], 70.0, 1000, noise, &mut Lcg(4)))).unwrap();
        assert!(distance(fit.centre, centre) < 0.01 * MM, "centre {:?}", fit.centre);
        assert!((fit.radius - radius).abs() < 0.01 * MM, "radius {}", fit.radius);
        assert!((fit.rms / noise - 1.0).abs() < 0.15, "RMS {}", fit.rms);
        // four points on it, exactly: exactly it
        let fit = sphere(&PointCloud::new(on_sphere(centre, radius, [1.0, 0.0, 0.0], 90.0, 4, 0.0, &mut Lcg(5)))).unwrap();
        assert!(distance(fit.centre, centre) < 1e-12 && (fit.radius - radius).abs() < 1e-12 && fit.rms < 1e-12, "{fit:?}");
    }

    #[test]
    fn a_sphere_needs_four_points_not_in_a_plane() {
        let ring: Vec<V> = (0..12).map(|i| TAU * i as f64 / 12.0).map(|a| [a.cos(), a.sin(), 0.5]).collect();
        assert_eq!(sphere(&PointCloud::new(ring[..3].to_vec())), Err(FitError::TooFewPoints { needed: 4, got: 3 }));
        assert_eq!(sphere(&PointCloud::new(ring)), Err(FitError::Flat));
        let line = (0..6).map(|i| [i as f64, 0.0, 0.0]).collect();
        assert_eq!(sphere(&PointCloud::new(line)), Err(FitError::Collinear));
    }

    /// The side of a cylinder, or the part of it a scan saw: round the axis through `base` along the unit `axis`, `length`
    /// long from `base`, over `arc` degrees of its round.
    struct Tube {
        base: V,
        axis: V,
        radius: f64,
        length: f64,
        arc: f64,
    }

    impl Tube {
        /// `count` points spread evenly over it, off it by `noise` (a standard deviation).
        fn sample(&self, count: usize, noise: f64, g: &mut Lcg) -> PointCloud {
            let (u, v) = across(self.axis);
            let positions = (0..count)
                .map(|_| {
                    let (a, h) = (self.arc.to_radians() * uniform(g), self.length * uniform(g));
                    let out = add(scale(u, a.cos()), scale(v, a.sin()));
                    add(add(self.base, scale(self.axis, h)), scale(out, self.radius + noise * gauss(g)))
                })
                .collect();
            PointCloud::new(positions)
        }

        fn middle(&self) -> V {
            add(self.base, scale(self.axis, self.length / 2.0))
        }
    }

    #[test]
    fn a_cylinder_is_found_from_part_of_its_side() {
        // each with how far its axis may turn out off, degrees
        let tubes = [
            // half round a pin 24 mm across and 30 mm long: it spreads almost as far along it as across
            (
                Tube {
                    base: scale([10.0, 5.0, 0.0], MM),
                    axis: unit([1.0, 1.0, 3.0]).unwrap(),
                    radius: 12.0 * MM,
                    length: 30.0 * MM,
                    arc: 180.0,
                },
                0.02,
            ),
            // all round a ring 80 mm across and 5 mm high: it spreads least along its axis
            (
                Tube {
                    base: scale([0.0, 0.0, 50.0], MM),
                    axis: unit([0.2, -0.1, 1.0]).unwrap(),
                    radius: 40.0 * MM,
                    length: 5.0 * MM,
                    arc: 360.0,
                },
                0.1,
            ),
            // a third of the way round a rod 16 mm across, lying along x
            (Tube { base: scale([-20.0, 3.0, 8.0], MM), axis: [1.0, 0.0, 0.0], radius: 8.0 * MM, length: 20.0 * MM, arc: 120.0 }, 0.05),
        ];
        let noise = 0.01 * MM;
        for (i, (tube, degrees)) in tubes.iter().enumerate() {
            let fit = cylinder(&tube.sample(1000, noise, &mut Lcg(40 + i as u64))).expect("a cylinder");
            let turned = angle(fit.axis, tube.axis);
            assert!(turned < *degrees, "tube {i}: the axis {turned} degrees off");
            assert!((fit.radius - tube.radius).abs() < 0.01 * MM, "tube {i}: radius {}", fit.radius);
            let off = off_line(tube.middle(), fit.centre, fit.axis);
            assert!(off < 0.01 * MM, "tube {i}: the axis {off} m off its middle");
            assert!((fit.rms / noise - 1.0).abs() < 0.15, "tube {i}: RMS {}", fit.rms);
            // the points run from end to end of it, and the centre is their middle along it
            assert!((fit.length - tube.length).abs() < 0.25 * MM, "tube {i}: length {}", fit.length);
            let along = dot(sub(fit.centre, tube.middle()), fit.axis);
            assert!(along.abs() < 0.1 * MM, "tube {i}: the centre {along} m along from its middle");
            // with no noise, exactly it
            let fit = cylinder(&tube.sample(50, 0.0, &mut Lcg(70 + i as u64))).unwrap();
            assert!(angle(fit.axis, tube.axis) < 1e-9 && (fit.radius - tube.radius).abs() < 1e-12 && fit.rms < 1e-12, "tube {i}: {fit:?}");
            assert!(off_line(tube.middle(), fit.centre, fit.axis) < 1e-12, "tube {i}: {fit:?}");
        }
    }

    #[test]
    fn a_cylinder_is_found_from_as_few_as_six_points_on_it() {
        // so few points also lie near other cylinders, whose sums of squares are small but not nothing: the fit must not
        // stop at one of those
        let tubes = [
            Tube { base: scale([3.0, -2.0, 0.0], MM), axis: [0.0, 0.0, 1.0], radius: 10.0 * MM, length: 20.0 * MM, arc: 360.0 },
            Tube {
                base: scale([10.0, 5.0, 0.0], MM),
                axis: unit([1.0, 1.0, 3.0]).unwrap(),
                radius: 12.0 * MM,
                length: 30.0 * MM,
                arc: 180.0,
            },
        ];
        for (i, tube) in tubes.iter().enumerate() {
            for count in 6..=10 {
                for seed in 0..20 {
                    let fit = cylinder(&tube.sample(count, 0.0, &mut Lcg(seed))).unwrap();
                    let turned = angle(fit.axis, tube.axis);
                    assert!(
                        turned < 1e-6 && (fit.radius - tube.radius).abs() < 1e-9 && fit.rms < 1e-12,
                        "tube {i}, {count} points from {seed}: the axis {turned} degrees off, {fit:?}"
                    );
                }
            }
        }
    }

    /// The volume of a frustum of a pyramid `height` high whose ends are alike polygons of areas `a` and `b` (a pyramid
    /// when `b` is 0).
    fn frustum(height: f64, a: f64, b: f64) -> f64 {
        height / 3.0 * (a + b + (a * b).sqrt())
    }

    /// The area of a regular polygon of `sides` sides round a circle of `radius`.
    fn polygon(sides: u32, radius: f64) -> f64 {
        sides as f64 / 2.0 * radius * radius * (TAU / sides as f64).sin()
    }

    #[test]
    fn a_fitted_cylinder_makes_a_closed_solid() {
        let (centre, axis, radius, length) = (scale([10.0, 5.0, 20.0], MM), unit([1.0, 1.0, 3.0]).unwrap(), 12.0 * MM, 30.0 * MM);
        let fitted = Cylinder { centre, axis, radius, length, rms: 0.0 };
        let mesh = fitted.solid(24).unwrap();
        let solid = HalfEdgeMesh::from_mesh(&mesh).unwrap();
        assert!(solid.is_closed() && solid.euler_characteristic() == 2);
        let volume = frustum(length, polygon(24, radius), polygon(24, radius));
        assert!((solid.signed_volume() / volume - 1.0).abs() < 1e-12, "volume {}", solid.signed_volume());
        for &p in &mesh.positions {
            assert!((off_line(p, centre, axis) - radius).abs() < 1e-15, "{p:?} is off its side");
            assert!((dot(sub(p, centre), axis).abs() - length / 2.0).abs() < 1e-15, "{p:?} is off its ends");
        }
        // the edges along its side are soft, the rims of its ends are not
        assert_eq!(mesh.seams.len(), 24);
        assert!(mesh.seams.iter().all(|&[a, b]| distance(mesh.positions[a as usize], mesh.positions[b as usize]) > length - 1e-15));
        // a group of the model
        let mut model = Model::new();
        model.place_group(&mesh, false).unwrap();
        assert!((crate::inspect::signed_volume(&model.flatten()) / volume - 1.0).abs() < 1e-12);
        assert_eq!(fitted.solid(2), None);
        assert_eq!(Cylinder { length: 0.0, ..fitted }.solid(24), None);
    }

    #[test]
    fn a_fitted_sphere_makes_a_closed_solid() {
        let (centre, radius) = (scale([5.0, -3.0, 12.0], MM), 20.0 * MM);
        let fitted = Sphere { centre, radius, rms: 0.0 };
        let mesh = fitted.solid(24).unwrap();
        let solid = HalfEdgeMesh::from_mesh(&mesh).unwrap();
        assert!(solid.is_closed() && solid.euler_characteristic() == 2);
        assert_eq!((mesh.positions.len(), mesh.faces.len()), (2 + 11 * 24, 12 * 24));
        // twelve bands from pole to pole, each a frustum of a pyramid on 24-sided rings
        let ring = |i: u32| (PI * i as f64 / 12.0).sin() * radius;
        let height = |i: u32| radius * ((PI * i as f64 / 12.0).cos() - (PI * (i + 1) as f64 / 12.0).cos());
        let volume: f64 = (0..12).map(|i| frustum(height(i), polygon(24, ring(i)), polygon(24, ring(i + 1)))).sum();
        assert!((solid.signed_volume() / volume - 1.0).abs() < 1e-12, "volume {}", solid.signed_volume());
        assert!(mesh.positions.iter().all(|&p| (distance(p, centre) - radius).abs() < 1e-15));
        // every edge soft
        assert_eq!(mesh.seams.len(), mesh.edges().len());
        let mut model = Model::new();
        model.place_group(&mesh, false).unwrap();
        assert!((crate::inspect::signed_volume(&model.flatten()) / volume - 1.0).abs() < 1e-12);
        assert_eq!(fitted.solid(3), None);
    }

    #[test]
    fn a_cylinder_needs_six_points_off_a_line() {
        let tube = Tube { base: [0.0; 3], axis: [0.0, 0.0, 1.0], radius: 0.01, length: 0.02, arc: 360.0 };
        assert_eq!(cylinder(&tube.sample(5, 0.0, &mut Lcg(1))), Err(FitError::TooFewPoints { needed: 6, got: 5 }));
        let line = (0..8).map(|i| [0.0, i as f64 * MM, 0.0]).collect();
        assert_eq!(cylinder(&PointCloud::new(line)), Err(FitError::Collinear));
    }
}
