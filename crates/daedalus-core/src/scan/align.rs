//! Lining a scan up with a model: first roughly, from three or more points picked on the scan and the matching points on
//! the model ([`from_pairs`]: the closed form of Horn 1987, with unit quaternions), then closely, by pairing each point of
//! the scan with the nearest point of the model again and again ([`refine`]: the iterative closest point algorithm, point to
//! plane, as Chen and Medioni 1991). Both give the motion that takes the scan onto the model: a turn and a move, never a
//! mirror or a change of size.

use super::surface::{Closest, Surface};
use super::{add, cross, dot, normal_equations, on_a_line, scale, spread, sub, symmetric_eigen, unit, PointCloud, V};
use crate::scene::Xform;
use crate::Mesh;
use std::fmt;

/// Why a scan could not be lined up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignError {
    /// Fewer than three pairs of points.
    TooFewPairs,
    /// The points on the scan, or those on the model, lie on one line (or are one point): the turn about it is not fixed.
    Collinear,
    /// The model has no faces to line the scan up with.
    NoSurface,
    /// Fewer than six of the scan's points lie within reach of the model: too few to fix a motion.
    TooFewNear,
}

impl fmt::Display for AlignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AlignError::TooFewPairs => write!(f, "choose at least three points on the scan and the matching points on the model"),
            AlignError::Collinear => write!(f, "the chosen points are all on one line"),
            AlignError::NoSurface => write!(f, "the model has no faces"),
            AlignError::TooFewNear => write!(f, "too few of the scan's points are close to the model"),
        }
    }
}

impl std::error::Error for AlignError {}

/// The motion that takes each point picked on the scan as near its match on the model as it can (the least sum of the
/// squared distances), from `pairs` of (a point on the scan, the matching point on the model): Horn's closed form (1987).
/// The turn is the unit quaternion that is the eigenvector of the largest eigenvalue of a 4 x 4 matrix of sums over the
/// pairs about their centroids, so it is always a turn, never a mirror, even for points that match better mirrored; the
/// move takes the scan's centroid onto the model's. Refused for fewer than three pairs, and when the points on either side
/// lie on one line.
pub fn from_pairs(pairs: &[(V, V)]) -> Result<Xform, AlignError> {
    if pairs.len() < 3 {
        return Err(AlignError::TooFewPairs);
    }
    let (scan, model): (Vec<V>, Vec<V>) = pairs.iter().copied().unzip();
    let ((from, scan_spread, _), (to, model_spread, _)) = (spread(&scan), spread(&model));
    if on_a_line(scan_spread) || on_a_line(model_spread) {
        return Err(AlignError::Collinear);
    }
    // s[j][k]: the sum of the scan's coordinate j times the model's coordinate k, about their centroids
    let mut s = [[0.0; 3]; 3];
    for (&a, &b) in scan.iter().zip(&model) {
        let (a, b) = (sub(a, from), sub(b, to));
        for (row, &aj) in s.iter_mut().zip(&a) {
            for (cell, &bk) in row.iter_mut().zip(&b) {
                *cell += aj * bk;
            }
        }
    }
    let [[xx, xy, xz], [yx, yy, yz], [zx, zy, zz]] = s;
    let n = [
        [xx + yy + zz, yz - zy, zx - xz, xy - yx],
        [yz - zy, xx - yy - zz, xy + yx, zx + xz],
        [zx - xz, xy + yx, -xx + yy - zz, yz + zy],
        [xy - yx, zx + xz, yz + zy, -xx - yy + zz],
    ];
    let (values, vectors) = symmetric_eigen(n);
    let k = (0..4).max_by(|&a, &b| values[a].total_cmp(&values[b])).unwrap_or(0);
    let r = quaternion_turn([0, 1, 2, 3].map(|i| vectors[i][k]));
    Ok(rigid(r, sub(to, turn(&r, from))))
}

/// The scan lined up closely with the model by [`refine`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    /// The motion that takes the scan onto the model.
    pub transform: Xform,
    /// The root mean square of the distances from the scan's points paired with the model to the model, after the motion.
    pub rms: f64,
    /// How many of the scan's points were paired: those within reach of the model after the motion.
    pub paired: usize,
    /// How many steps were taken.
    pub iterations: usize,
    /// Whether it stopped because the steps had come to nothing (otherwise it stopped at the limit on steps).
    pub converged: bool,
}

/// [`refine`] stops when a step moves no paired point further than this share of how far they spread from their middle...
const SETTLED: f64 = 1e-7;
/// ... or after this many steps.
const MAX_ITERATIONS: usize = 100;
/// A step leaves alone the ways of moving that the pairs hold this little against the way they hold best (an eigenvalue this
/// small against the largest): sliding along a flat face, or turning about a round one.
const LOOSE: f64 = 1e-9;

/// The scan lined up closely with the model, from the motion `start` (from [`from_pairs`], or the identity for a scan that
/// is near the model already): the iterative closest point algorithm with Chen and Medioni's point-to-plane distance (1991).
/// Each step pairs every point of the scan, as the motion so far puts it, with the nearest point of the model's faces (found
/// through a tree of boxes round its triangles), leaves out the pairs farther apart than `reach` (points of the scan the
/// model does not have: what is left of the table, a fixture, a stray point; and at first the points the start puts too far
/// off), and then turns and moves the scan to bring each point nearest the plane of the triangle it is paired with: the
/// least squares solution for a small turn, made a true turn about the points' middle. It stops when a step has come to
/// nothing (it moves no point further than a ten-millionth of the points' spread) or after 100 steps. Refused for a model
/// without faces, and when fewer than six points lie within reach.
pub fn refine(scan: &PointCloud, model: &Mesh, start: &Xform, reach: f64) -> Result<Alignment, AlignError> {
    let surface = Surface::new(model);
    if surface.is_empty() {
        return Err(AlignError::NoSurface);
    }
    let pairs = |transform: &Xform| -> Result<Vec<(V, Closest)>, AlignError> {
        let found: Vec<(V, Closest)> = scan
            .positions
            .iter()
            .filter_map(|&p| {
                let at = transform.apply(p);
                surface.closest(at, reach).map(|c| (at, c))
            })
            .collect();
        if found.len() < 6 {
            return Err(AlignError::TooFewNear);
        }
        Ok(found)
    };
    let (mut transform, mut iterations, mut converged) = (*start, 0, false);
    while iterations < MAX_ITERATIONS && !converged {
        let (towards, settled) = step(&pairs(&transform)?);
        transform = towards.after(&transform);
        iterations += 1;
        converged = settled;
    }
    let last = pairs(&transform)?;
    let rms = (last.iter().map(|(_, c)| c.distance * c.distance).sum::<f64>() / last.len() as f64).sqrt();
    Ok(Alignment { transform, rms, paired: last.len(), iterations, converged })
}

/// One step of [`refine`]: the motion that brings each pair's point of the scan nearest the plane of its match on the model,
/// linearised for a small turn and solved by least squares, and whether it has come to nothing. Each pair gives the equation
/// w . (r x n) + t . n = (c - p) . n for the turn w about the points' middle and the move t, where p is the point, c its match
/// on the model, n the normal there and r the point from the middle. The turn's three unknowns are taken times the points'
/// spread, so that all six are lengths alike in size, and the normal equations are solved through their eigenvectors,
/// leaving out the ways they barely hold (see [`LOOSE`]).
fn step(pairs: &[(V, Closest)]) -> (Xform, bool) {
    let middle = scale(pairs.iter().fold([0.0; 3], |s, (p, _)| add(s, *p)), 1.0 / pairs.len() as f64);
    let size = pairs.iter().map(|(p, _)| dot(sub(*p, middle), sub(*p, middle)).sqrt()).fold(0.0, f64::max).max(f64::MIN_POSITIVE);
    let (h, b) = normal_equations(pairs.iter().map(|(p, c)| {
        let n = c.normal;
        let arm = scale(cross(sub(*p, middle), n), 1.0 / size);
        ([arm[0], arm[1], arm[2], n[0], n[1], n[2]], dot(sub(c.point, *p), n))
    }));
    let (values, vectors) = symmetric_eigen(h);
    let top = values.iter().fold(0.0f64, |m, &v| m.max(v));
    let mut x = [0.0; 6];
    for k in (0..6).filter(|&k| values[k] > LOOSE * top) {
        let along = (0..6).map(|i| vectors[i][k] * b[i]).sum::<f64>() / values[k];
        for (xi, row) in x.iter_mut().zip(&vectors) {
            *xi += along * row[k];
        }
    }
    let (w, t) = (scale([x[0], x[1], x[2]], 1.0 / size), [x[3], x[4], x[5]]);
    let r = rotation(w);
    // turned about the middle, then moved: p goes to r (p - middle) + middle + t
    let moved = dot(t, t).sqrt() + dot(w, w).sqrt() * size;
    (rigid(r, sub(add(middle, t), turn(&r, middle))), moved <= SETTLED * size)
}

/// The turn by the angle `|w|` (radians) about the axis along `w` (Rodrigues' formula).
fn rotation(w: V) -> [[f64; 3]; 3] {
    let Some(k) = unit(w) else { return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
    let (s, c) = dot(w, w).sqrt().sin_cos();
    let t = 1.0 - c;
    [
        [c + t * k[0] * k[0], t * k[0] * k[1] - s * k[2], t * k[0] * k[2] + s * k[1]],
        [t * k[1] * k[0] + s * k[2], c + t * k[1] * k[1], t * k[1] * k[2] - s * k[0]],
        [t * k[2] * k[0] - s * k[1], t * k[2] * k[1] + s * k[0], c + t * k[2] * k[2]],
    ]
}

/// The turn the unit quaternion `w + x i + y j + z k` stands for.
fn quaternion_turn([w, x, y, z]: [f64; 4]) -> [[f64; 3]; 3] {
    [
        [w * w + x * x - y * y - z * z, 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (y * x + w * z), w * w - x * x + y * y - z * z, 2.0 * (y * z - w * x)],
        [2.0 * (z * x - w * y), 2.0 * (z * y + w * x), w * w - x * x - y * y + z * z],
    ]
}

fn turn(r: &[[f64; 3]; 3], p: V) -> V {
    r.map(|row| dot(row, p))
}

/// The turn `r` and then the move `t`, as a transform.
fn rigid(r: [[f64; 3]; 3], t: V) -> Xform {
    Xform([0, 1, 2].map(|i| [r[i][0], r[i][1], r[i][2], t[i]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::synthetic::{cuboid, gauss, sample, uniform, MM};
    use crate::scan::{dist2, Lcg};

    /// A turn by `degrees` about `axis` (Rodrigues' formula), then a move by `offset` millimetres.
    fn motion(axis: V, degrees: f64, offset: V) -> Xform {
        let k = unit(axis).unwrap();
        let (s, c) = degrees.to_radians().sin_cos();
        Xform::from_fn(|p| add(add(add(scale(p, c), scale(cross(k, p), s)), scale(k, dot(k, p) * (1.0 - c))), scale(offset, MM)))
    }

    /// How far `back` is from undoing `moved`: the farthest it puts a corner of `model` from where that was.
    fn worst(back: &Xform, moved: &Xform, model: &Mesh) -> f64 {
        model.positions.iter().map(|&p| dist2(back.apply(moved.apply(p)), p).sqrt()).fold(0.0, f64::max)
    }

    /// The part scanned: a box 40 x 30 x 20 mm.
    fn part() -> Mesh {
        cuboid([0.0; 3], [40.0 * MM, 30.0 * MM, 20.0 * MM])
    }

    /// `count` points over the part's sides and top (the scanner does not see the bottom it stands on), off the surface along
    /// its normal by `noise` (a standard deviation).
    fn scanned(count: usize, noise: f64, g: &mut Lcg) -> Vec<V> {
        let mut seen = part();
        seen.faces.remove(0);
        sample(&seen, count, g).into_iter().map(|(p, n)| add(p, scale(n, noise * gauss(g)))).collect()
    }

    #[test]
    fn three_matching_points_give_the_motion_between_them() {
        let picked = [[0.0, 0.0, 0.0], [40.0, 0.0, 0.0], [0.0, 30.0, 20.0]].map(|p| scale(p, MM));
        let motions = [
            ([0.0, 0.0, 1.0], 30.0, [100.0, -50.0, 3.0]),
            ([1.0, 2.0, 3.0], 180.0, [0.0, 0.0, 0.0]),
            ([-1.0, 0.5, 0.2], 97.0, [-20.0, 7.0, 1000.0]),
            ([0.0, 1.0, 0.0], 0.0, [5.0, 5.0, 5.0]),
        ];
        for (axis, degrees, offset) in motions {
            let moved = motion(axis, degrees, offset);
            let pairs: Vec<(V, V)> = picked.iter().map(|&q| (moved.apply(q), q)).collect();
            let back = from_pairs(&pairs).expect("three points off a line");
            assert!((back.det() - 1.0).abs() < 1e-12, "a turn: {}", back.det());
            // it undoes the motion everywhere, not only at the points
            for q in picked.iter().chain(&[[1.0, -2.0, 0.5], [0.0; 3]]) {
                let d = dist2(back.apply(moved.apply(*q)), *q).sqrt();
                assert!(d < 1e-12, "{degrees} degrees about {axis:?}: {d} m off at {q:?}");
            }
        }
    }

    #[test]
    fn more_pairs_than_three_are_matched_by_least_squares() {
        // the part's eight corners, each picked on the scan 0.1 mm off
        let model = part();
        let moved = motion([0.3, -1.0, 0.4], 40.0, [12.0, 30.0, -8.0]);
        let mut g = Lcg(7);
        let pairs: Vec<(V, V)> =
            model.positions.iter().map(|&q| (add(moved.apply(q), [0, 1, 2].map(|_| 0.1 * MM * gauss(&mut g))), q)).collect();
        let back = from_pairs(&pairs).unwrap();
        let squares = |x: &Xform| pairs.iter().map(|&(p, q)| dist2(x.apply(p), q)).sum::<f64>();
        // no small turn or move from it matches the pairs better
        let best = squares(&back);
        for k in 0..3 {
            for sign in [-1.0, 1.0] {
                let mut axis = [0.0; 3];
                axis[k] = 1.0;
                for nudge in [motion(axis, sign * 0.01, [0.0; 3]), Xform::translation(scale(axis, sign * 0.001 * MM))] {
                    assert!(squares(&nudge.after(&back)) > best, "axis {k}, {sign}");
                }
            }
        }
        // and it is as near the true motion as the picks allow
        let off = worst(&back, &moved, &model);
        assert!(off < 0.2 * MM, "{off} m off");
    }

    #[test]
    fn a_mirror_image_is_matched_by_a_turn_never_a_mirror() {
        let model = [[10.0, 0.0, 0.0], [0.0, 20.0, 0.0], [0.0, 0.0, 30.0], [10.0, 20.0, 30.0]].map(|p| scale(p, MM));
        let pairs: Vec<(V, V)> = model.iter().map(|&q| ([-q[0], q[1], q[2]], q)).collect();
        let back = from_pairs(&pairs).unwrap();
        assert!((back.det() - 1.0).abs() < 1e-12, "{}", back.det());
    }

    #[test]
    fn too_few_pairs_or_pairs_on_a_line_are_refused() {
        let corner = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]].map(|p| scale(p, MM));
        let line = [0.0, 1.1, 2.7].map(|t| scale([t, 2.0 * t, 3.0 * t], 10.0 * MM));
        let zip = |a: &[V; 3], b: &[V; 3]| -> Vec<(V, V)> { a.iter().copied().zip(b.iter().copied()).collect() };
        assert_eq!(from_pairs(&zip(&corner, &corner)[..2]), Err(AlignError::TooFewPairs));
        assert_eq!(from_pairs(&zip(&line, &corner)), Err(AlignError::Collinear), "on a line on the scan");
        assert_eq!(from_pairs(&zip(&corner, &line)), Err(AlignError::Collinear), "on a line on the model");
        assert_eq!(from_pairs(&[(corner[1], corner[1]); 4]), Err(AlignError::Collinear), "one point four times");
        // a hundredth of a millimetre off the line is enough
        let mut bent = line;
        bent[1][0] += 0.01 * MM;
        assert!(from_pairs(&zip(&bent, &corner)).is_ok());
    }

    #[test]
    fn a_scan_lined_up_by_three_picked_corners_is_refined_onto_the_part() {
        let model = part();
        let mut g = Lcg(2026);
        let noise = 0.02 * MM;
        let mut points = scanned(3000, noise, &mut g);
        // and 40 stray points in the air, at least 10 mm off the part
        let (lo, hi) = model.bounds().unwrap();
        while points.len() < 3040 {
            let p = [0, 1, 2].map(|_| (100.0 * uniform(&mut g) - 30.0) * MM);
            let off = (0..3).map(|a| (lo[a] - p[a]).max(p[a] - hi[a]).max(0.0).powi(2)).sum::<f64>().sqrt();
            if off >= 10.0 * MM {
                points.push(p);
            }
        }
        let moved = motion([1.0, -2.0, 0.5], 35.0, [120.0, -40.0, 15.0]);
        let scan = PointCloud::new(points.iter().map(|&p| moved.apply(p)).collect());
        // three corners of the top picked on the scan, each 0.3 mm off, and on the model
        let corners = [[0.0, 0.0, 20.0], [40.0, 0.0, 20.0], [40.0, 30.0, 20.0]].map(|p| scale(p, MM));
        let pairs: Vec<(V, V)> = corners
            .iter()
            .map(|&c| {
                let off = unit([gauss(&mut g), gauss(&mut g), gauss(&mut g)]).unwrap();
                (add(moved.apply(c), scale(off, 0.3 * MM)), c)
            })
            .collect();
        let start = from_pairs(&pairs).unwrap();
        let before = worst(&start, &moved, &model);
        assert!(before > 0.1 * MM && before < 2.0 * MM, "the picks alone put it {before} m off");
        let fit = refine(&scan, &model, &start, 2.0 * MM).unwrap();
        assert!(fit.converged, "{fit:?}");
        assert_eq!(fit.paired, 3000, "every point of the part and none of the stray ones");
        // within half the noise of the true motion at every corner: 3000 points pin it down far better than any one of them
        let after = worst(&fit.transform, &moved, &model);
        assert!(after < 0.01 * MM, "{after} m off");
        assert!((fit.rms / noise - 1.0).abs() < 0.1, "RMS {} for noise {noise}", fit.rms);
    }

    #[test]
    fn a_scan_a_little_off_is_brought_onto_the_part_from_where_it_lies() {
        // with no noise the motion is found exactly
        let model = part();
        let moved = motion([0.2, 1.0, -0.3], 2.0, [1.0, -0.5, 0.3]);
        let scan = PointCloud::new(scanned(2000, 0.0, &mut Lcg(5)).iter().map(|&p| moved.apply(p)).collect());
        let fit = refine(&scan, &model, &Xform::IDENTITY, 5.0 * MM).unwrap();
        assert!(fit.converged && fit.paired == 2000, "{fit:?}");
        let off = worst(&fit.transform, &moved, &model);
        assert!(off < 1e-9, "{off} m off");
        assert!(fit.rms < 1e-9, "RMS {}", fit.rms);
    }

    #[test]
    fn refining_needs_a_model_with_faces_and_a_scan_within_reach_of_it() {
        let scan = PointCloud::new(scanned(200, 0.0, &mut Lcg(9)));
        assert_eq!(refine(&scan, &Mesh::new(), &Xform::IDENTITY, MM), Err(AlignError::NoSurface));
        assert_eq!(refine(&scan, &part(), &Xform::translation([0.1, 0.0, 0.0]), MM), Err(AlignError::TooFewNear));
        assert_eq!(refine(&PointCloud::default(), &part(), &Xform::IDENTITY, MM), Err(AlignError::TooFewNear));
    }
}
