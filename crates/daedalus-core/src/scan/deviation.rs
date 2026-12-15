//! How far a scan lies from a model, as a printed or machined part is checked against its design (the scan lined up with
//! the model first, by `align`): each point's distance to the model's surface, signed (out from it is above, into it
//! below); the points sorted into bands by a tolerance and coloured for a map of them; and a report of the deviations.

use super::surface::Surface;
use super::PointCloud;
use crate::Mesh;

/// Each point's signed distance to the nearest point of the model's faces: above 0 outside them (the side they look to:
/// material where the model has none), below 0 inside (material missing). The side is told by the normal of the face the
/// nearest point lies inside, or, where that is an edge or a corner, by the normals of the faces meeting there (angle-weighted
/// pseudo-normals, Bærentzen and Aanæs 2005), which is right however sharp the edge. None for every point when the model has
/// no faces.
pub fn signed_distances(scan: &PointCloud, model: &Mesh) -> Vec<Option<f64>> {
    let surface = Surface::new(model);
    scan.positions.iter().map(|&p| surface.closest(p, f64::INFINITY).map(|c| c.distance)).collect()
}

/// The tolerance a part is checked to, and how far from the model a point can be and still be part of what is checked.
/// Metres, none of them negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bands {
    /// How far under the surface a point may lie and be within tolerance.
    pub below: f64,
    /// How far over it.
    pub above: f64,
    /// Farther than this from the surface either way, a point is out of range: not part of what is checked (a fixture, what
    /// is left of the table) and not in the report.
    pub range: f64,
}

/// Where a deviation falls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    Within,
    /// Over the tolerance: material where the model has none.
    Above,
    /// Under it: material missing.
    Below,
    /// Farther than the range, or with no surface to measure from.
    OutOfRange,
}

/// The map's colours: within tolerance green; over it yellow just past the tolerance, turning red by the end of the range;
/// under it cyan, turning blue; out of range grey.
pub const IN_TOLERANCE: [u8; 3] = [60, 180, 75];
pub const ABOVE: [[u8; 3]; 2] = [[255, 225, 25], [230, 25, 75]];
pub const BELOW: [[u8; 3]; 2] = [[70, 240, 240], [0, 80, 200]];
pub const OUT_OF_RANGE: [u8; 3] = [150, 150, 150];

impl Bands {
    /// The band deviation `d` falls in (an edge of a band is in it).
    pub fn band(&self, d: Option<f64>) -> Band {
        match d {
            Some(d) if d.abs() <= self.range => {
                if d > self.above {
                    Band::Above
                } else if d < -self.below {
                    Band::Below
                } else {
                    Band::Within
                }
            }
            _ => Band::OutOfRange,
        }
    }

    /// Deviation `d`'s colour on the map: its band's, over or under the tolerance mixed by how far it is from the tolerance
    /// to the end of the range.
    pub fn colour(&self, d: Option<f64>) -> [u8; 3] {
        let along = |past: f64, edge: f64| if self.range > edge { ((past - edge) / (self.range - edge)).clamp(0.0, 1.0) } else { 1.0 };
        match (self.band(d), d) {
            (Band::Within, _) => IN_TOLERANCE,
            (Band::Above, Some(d)) => mix(ABOVE, along(d, self.above)),
            (Band::Below, Some(d)) => mix(BELOW, along(-d, self.below)),
            _ => OUT_OF_RANGE,
        }
    }
}

/// The colour `t` of the way from the first of `c` to the second.
fn mix(c: [[u8; 3]; 2], t: f64) -> [u8; 3] {
    [0, 1, 2].map(|k| (f64::from(c[0][k]) + (f64::from(c[1][k]) - f64::from(c[0][k])) * t).round() as u8)
}

/// The scan with each point coloured by its deviation (one in `deviations` per point, from [`signed_distances`]); its
/// positions and normals as they were.
pub fn colour_map(scan: &PointCloud, deviations: &[Option<f64>], bands: &Bands) -> PointCloud {
    PointCloud { colours: Some(deviations.iter().map(|&d| bands.colour(d)).collect()), ..scan.clone() }
}

/// The deviations summed up: of the points within range, how many are in each band and how far they lie from the model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    /// The points within range, which the rest is of.
    pub measured: usize,
    pub within: usize,
    pub above: usize,
    pub below: usize,
    /// The points out of range, left out of the rest.
    pub out_of_range: usize,
    /// The deviation farthest out (the largest) and the one farthest in (the smallest), metres.
    pub max: f64,
    pub min: f64,
    /// The deviations' mean, median (the mean of the middle two for an even number) and root mean square, metres.
    pub mean: f64,
    pub median: f64,
    pub rms: f64,
    /// The share of the points measured that are within tolerance, from 0 to 1.
    pub share_within: f64,
}

/// The report of `deviations` (from [`signed_distances`]) checked to `bands`; None when no point is within range.
pub fn report(deviations: &[Option<f64>], bands: &Bands) -> Option<Report> {
    let (mut within, mut above, mut below) = (0, 0, 0);
    let mut measured: Vec<f64> = Vec::new();
    for d in deviations.iter().flatten().copied() {
        match bands.band(Some(d)) {
            Band::Within => within += 1,
            Band::Above => above += 1,
            Band::Below => below += 1,
            Band::OutOfRange => continue,
        }
        measured.push(d);
    }
    let n = measured.len();
    if n == 0 {
        return None;
    }
    measured.sort_by(f64::total_cmp);
    let median = if n % 2 == 1 { measured[n / 2] } else { (measured[n / 2 - 1] + measured[n / 2]) / 2.0 };
    Some(Report {
        measured: n,
        within,
        above,
        below,
        out_of_range: deviations.len() - n,
        max: measured[n - 1],
        min: measured[0],
        mean: measured.iter().sum::<f64>() / n as f64,
        median,
        rms: (measured.iter().map(|d| d * d).sum::<f64>() / n as f64).sqrt(),
        share_within: within as f64 / n as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::synthetic::{cuboid, gauss, sample, MM};
    use crate::scan::{add, scale, Lcg, V};

    /// The part: a box 40 x 30 x 20 mm.
    fn part() -> Mesh {
        cuboid([0.0; 3], [40.0 * MM, 30.0 * MM, 20.0 * MM])
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// A profile in the x-z plane (mm) pushed 10 mm along y: its two ends, then a side for each edge, faces out.
    fn prism(profile: &[[f64; 2]]) -> Mesh {
        let mut m = Mesh::new();
        let n = profile.len() as u32;
        for y in [0.0, 10.0] {
            for p in profile {
                m.add_vertex([p[0] * MM, y * MM, p[1] * MM]);
            }
        }
        m.add_face((0..n).collect());
        m.add_face((0..n).rev().map(|i| i + n).collect());
        for i in 0..n {
            let j = (i + 1) % n;
            m.add_face(vec![i, i + n, j + n, j]);
        }
        if crate::inspect::signed_volume(&m) < 0.0 {
            m.faces.iter_mut().for_each(|f| f.reverse());
        }
        m
    }

    #[test]
    fn a_scan_two_tenths_of_a_millimetre_proud_reads_two_tenths() {
        let model = part();
        let on = sample(&model, 2000, &mut Lcg(11));
        let proud = PointCloud::new(on.iter().map(|&(p, n)| add(p, scale(n, 0.2 * MM))).collect());
        let d = signed_distances(&proud, &model);
        assert!(d.iter().all(|d| d.is_some_and(|d| close(d, 0.2 * MM, 1e-12))), "every point 0.2 mm out");
        let tight = Bands { below: 0.1 * MM, above: 0.1 * MM, range: MM };
        let r = report(&d, &tight).expect("points measured");
        for (what, v) in [("max", r.max), ("min", r.min), ("mean", r.mean), ("median", r.median), ("RMS", r.rms)] {
            assert!(close(v, 0.2 * MM, 1e-12), "{what} {v}");
        }
        assert_eq!((r.measured, r.within, r.above, r.below, r.out_of_range), (2000, 0, 2000, 0, 0));
        assert_eq!(r.share_within, 0.0);
        let r = report(&d, &Bands { below: 0.25 * MM, above: 0.25 * MM, range: MM }).unwrap();
        assert_eq!((r.within, r.share_within), (2000, 1.0));
        // sunk in as far, it reads -0.2 mm: the points at least that far from their face's edges, where it stays the nearest
        let (lo, hi) = model.bounds().unwrap();
        let away = |p: &V, n: &V| (0..3).filter(|&a| n[a] == 0.0).all(|a| p[a] > lo[a] + 0.25 * MM && p[a] < hi[a] - 0.25 * MM);
        let sunk = PointCloud::new(on.iter().filter(|(p, n)| away(p, n)).map(|&(p, n)| add(p, scale(n, -0.2 * MM))).collect());
        assert!(sunk.len() > 1800, "{}", sunk.len());
        let d = signed_distances(&sunk, &model);
        assert!(d.iter().all(|d| d.is_some_and(|d| close(d, -0.2 * MM, 1e-12))), "every point 0.2 mm in");
        let r = report(&d, &tight).unwrap();
        assert_eq!((r.below, r.measured), (sunk.len(), sunk.len()));
        assert!(close(r.median, -0.2 * MM, 1e-12) && close(r.max, -0.2 * MM, 1e-12), "{r:?}");
    }

    #[test]
    fn noise_spreads_the_deviations_round_the_offset() {
        let model = part();
        let mut g = Lcg(12);
        let noise = 0.02 * MM;
        let on = sample(&model, 4000, &mut g);
        let scan = PointCloud::new(on.iter().map(|&(p, n)| add(p, scale(n, 0.2 * MM + noise * gauss(&mut g)))).collect());
        let r = report(&signed_distances(&scan, &model), &Bands { below: 0.05 * MM, above: 0.25 * MM, range: MM }).unwrap();
        assert!(close(r.median, 0.2 * MM, 0.002 * MM), "median {}", r.median);
        assert!(close(r.mean, 0.2 * MM, 0.002 * MM), "mean {}", r.mean);
        let rms = 0.2f64.hypot(0.02) * MM;
        assert!(close(r.rms, rms, 0.002 * MM), "RMS {} for {rms}", r.rms);
        assert!(r.max > 0.26 * MM && r.min < 0.14 * MM, "max {} min {}", r.max, r.min);
        // 0.05 mm over the offset is two and a half deviations of the noise: 99.4 % lie under it
        assert!(r.share_within > 0.985 && r.share_within < 0.999, "{}", r.share_within);
        assert_eq!((r.below, r.above + r.within), (0, 4000));
    }

    #[test]
    fn each_band_has_its_colour_and_what_is_out_of_range_is_left_out() {
        let bands = Bands { below: 0.1 * MM, above: 0.05 * MM, range: MM };
        let cases = [
            (Some(0.0), Band::Within),
            (Some(0.05 * MM), Band::Within),
            (Some(-0.1 * MM), Band::Within),
            (Some(0.06 * MM), Band::Above),
            (Some(MM), Band::Above),
            (Some(-0.11 * MM), Band::Below),
            (Some(-MM), Band::Below),
            (Some(1.01 * MM), Band::OutOfRange),
            (Some(-1.01 * MM), Band::OutOfRange),
            (None, Band::OutOfRange),
        ];
        for (d, band) in cases {
            assert_eq!(bands.band(d), band, "{d:?}");
        }
        // within is green; over it yellow turning red by the end of the range, under it cyan turning blue; out of range grey
        assert_eq!(bands.colour(Some(0.0)), IN_TOLERANCE);
        assert_eq!(bands.colour(Some(MM)), ABOVE[1]);
        assert_eq!(bands.colour(Some(-MM)), BELOW[1]);
        assert_eq!(bands.colour(Some(2.0 * MM)), OUT_OF_RANGE);
        assert_eq!(bands.colour(None), OUT_OF_RANGE);
        // a colour within one step of `c` (rounding)
        let about = |d: f64, c: [f64; 3]| {
            let got = bands.colour(Some(d));
            (0..3).all(|k| (f64::from(got[k]) - c[k]).abs() <= 1.0)
        };
        let mix = |c: [[u8; 3]; 2], t: f64| [0, 1, 2].map(|k| f64::from(c[0][k]) * (1.0 - t) + f64::from(c[1][k]) * t);
        assert!(about(0.0501 * MM, mix(ABOVE, 0.0)) && about(-0.1001 * MM, mix(BELOW, 0.0)), "just past the band");
        assert!(about(0.525 * MM, mix(ABOVE, 0.5)) && about(-0.55 * MM, mix(BELOW, 0.5)), "halfway to the end of the range");
        // three points within, one over, one under, one out of range and one with no surface near it
        let d = [Some(0.0), Some(0.02 * MM), Some(-0.05 * MM), Some(0.5 * MM), Some(-0.3 * MM), Some(2.0 * MM), None];
        let r = report(&d, &bands).unwrap();
        assert_eq!((r.measured, r.within, r.above, r.below, r.out_of_range), (5, 3, 1, 1, 2));
        assert!(close(r.share_within, 0.6, 1e-15));
        assert_eq!((r.max, r.min, r.median), (0.5 * MM, -0.3 * MM, 0.0));
        assert!(close(r.mean, 0.034 * MM, 1e-15), "{}", r.mean);
        assert!(close(r.rms, (0.3429f64 / 5.0).sqrt() * MM, 1e-15), "{}", r.rms);
        // the map: each point the colour of its deviation, the rest of the scan as it was
        let scan =
            PointCloud { positions: vec![[1.0, 2.0, 3.0]; 7], colours: Some(vec![[9, 9, 9]; 7]), normals: Some(vec![[0.0, 0.0, 1.0]; 7]) };
        let map = colour_map(&scan, &d, &bands);
        assert_eq!((&map.positions, &map.normals), (&scan.positions, &scan.normals));
        assert_eq!(map.colours, Some(d.iter().map(|&d| bands.colour(d)).collect()));
        // an even number's median is the mean of the middle two; nothing measured, no report
        let wide = Bands { below: MM, above: MM, range: 10.0 * MM };
        assert!(close(report(&[Some(3.0 * MM), Some(MM)], &wide).unwrap().median, 2.0 * MM, 1e-18));
        assert_eq!(report(&[None, Some(20.0 * MM)], &wide), None);
    }

    #[test]
    fn a_point_off_a_sharp_edge_is_outside_whichever_face_it_is_nearest() {
        // a wedge 40 mm long and 10 mm high, its point 14 degrees sharp: a point just past the point can lie under the plane of
        // one face meeting there or behind the other's, so neither face alone says which side it is on
        let wedge = prism(&[[0.0, 0.0], [40.0, 0.0], [0.0, 10.0]]);
        let pts = [[41.0, 5.0, 0.5], [41.0, 5.0, -0.9], [39.0, 5.0, 0.1]].map(|p| scale(p, MM));
        let d = signed_distances(&PointCloud::new(pts.to_vec()), &wedge);
        let want = [1.25f64.sqrt(), 1.81f64.sqrt(), -0.1].map(|x| x * MM);
        for k in 0..3 {
            assert!(d[k].is_some_and(|d| close(d, want[k], 1e-12)), "point {k}: {:?} for {}", d[k], want[k]);
        }
        // off a box's corner by the distance to it; just inside it by the distance to the nearest face
        let pts = [[41.0, 32.0, 22.0], [39.5, 29.5, 19.9]].map(|p| scale(p, MM));
        let d = signed_distances(&PointCloud::new(pts.to_vec()), &part());
        assert!(d[0].is_some_and(|d| close(d, 3.0 * MM, 1e-12)) && d[1].is_some_and(|d| close(d, -0.1 * MM, 1e-12)), "{d:?}");
    }

    #[test]
    fn against_a_model_without_faces_every_point_is_out_of_range() {
        let d = signed_distances(&PointCloud::new(vec![[0.0; 3], [1.0, 2.0, 3.0]]), &Mesh::new());
        assert_eq!(d, vec![None, None]);
        assert_eq!(report(&d, &Bands { below: MM, above: MM, range: MM }), None);
    }
}
