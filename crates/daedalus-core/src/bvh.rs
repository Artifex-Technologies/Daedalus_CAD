//! Triangles in a tree of boxes (a bounding volume hierarchy), each box round the triangles under it: to find the first
//! triangle a ray meets, the triangles near a point, or the nearest one, without trying them all. The print check casts its
//! rays through one; a scan finds the model's surface nearest each of its points through one.

use crate::halfedge::ray_triangle;
use crate::inspect::{cross, dot};

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn along(a: V, d: V, t: f64) -> V {
    [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]
}

/// The tree. It holds the triangles' numbers only: each query is given the triangles it was built over.
pub(crate) struct Bvh {
    nodes: Vec<Node>,
    /// The triangles' numbers, each node's a run of them.
    order: Vec<usize>,
}

struct Node {
    lo: V,
    hi: V,
    /// Its run in `order`.
    from: usize,
    to: usize,
    /// Its two halves (none for a leaf).
    halves: Option<(usize, usize)>,
}

/// A leaf holds this many triangles at most.
const LEAF: usize = 4;

/// Where on a triangle the point nearest another lies: at a corner, along an edge (edge `i` runs from corner `i` to the next),
/// or inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feature {
    Corner(usize),
    Edge(usize),
    Inside,
}

/// The nearest triangle to a point: its number, the point on it nearest, where that lies on it, and the squared distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Nearest {
    pub triangle: usize,
    pub point: V,
    pub feature: Feature,
    pub distance2: f64,
}

impl Bvh {
    pub(crate) fn new(tris: &[[V; 3]]) -> Bvh {
        let mut bvh = Bvh { nodes: Vec::new(), order: (0..tris.len()).collect() };
        if !tris.is_empty() {
            let middles: Vec<V> = tris.iter().map(|t| [0, 1, 2].map(|a| (t[0][a] + t[1][a] + t[2][a]) / 3.0)).collect();
            bvh.build(tris, &middles, 0, tris.len());
        }
        bvh
    }

    /// The node over triangles `order[from..to]`, its halves the two halves of them along the longest side of their middles'
    /// box.
    fn build(&mut self, tris: &[[V; 3]], middles: &[V], from: usize, to: usize) -> usize {
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let (mut mlo, mut mhi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for &k in &self.order[from..to] {
            for p in tris[k] {
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
            }
            for a in 0..3 {
                mlo[a] = mlo[a].min(middles[k][a]);
                mhi[a] = mhi[a].max(middles[k][a]);
            }
        }
        // a hair larger, so a ray along a face's plane still meets its box
        let pad = 1e-9 * (1.0 + lo.iter().chain(&hi).fold(0.0f64, |m, c| m.max(c.abs())));
        let at = self.nodes.len();
        self.nodes.push(Node { lo: lo.map(|c| c - pad), hi: hi.map(|c| c + pad), from, to, halves: None });
        if to - from > LEAF {
            let axis = (0..3).max_by(|&a, &b| (mhi[a] - mlo[a]).total_cmp(&(mhi[b] - mlo[b]))).unwrap_or(0);
            let mid = (from + to) / 2;
            self.order[from..to].select_nth_unstable_by(mid - from, |&i, &j| middles[i][axis].total_cmp(&middles[j][axis]));
            let first = self.build(tris, middles, from, mid);
            let second = self.build(tris, middles, mid, to);
            self.nodes[at].halves = Some((first, second));
        }
        at
    }

    /// How far along the ray from `origin` in the (unit) direction `dir` the first triangle it meets is, within `reach`;
    /// triangles `skip` says are left out.
    pub(crate) fn first_hit(&self, tris: &[[V; 3]], origin: V, dir: V, reach: f64, skip: impl Fn(usize) -> bool) -> Option<f64> {
        let mut best: Option<f64> = None;
        let mut stack = if self.nodes.is_empty() { Vec::new() } else { vec![0] };
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if !meets(n, origin, dir, best.unwrap_or(reach)) {
                continue;
            }
            match n.halves {
                Some((a, b)) => stack.extend([a, b]),
                None => {
                    for &k in &self.order[n.from..n.to] {
                        if skip(k) {
                            continue;
                        }
                        if let Some(t) = ray_triangle(origin, dir, tris[k]) {
                            if t <= best.unwrap_or(reach) {
                                best = Some(t);
                            }
                        }
                    }
                }
            }
        }
        best
    }

    /// Whether `hit` says yes to a triangle whose box is within `tol` of point `p`.
    pub(crate) fn any_near(&self, p: V, tol: f64, hit: impl Fn(usize) -> bool) -> bool {
        let mut stack = if self.nodes.is_empty() { Vec::new() } else { vec![0] };
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if (0..3).any(|a| p[a] < n.lo[a] - tol || p[a] > n.hi[a] + tol) {
                continue;
            }
            match n.halves {
                Some((a, b)) => stack.extend([a, b]),
                None => {
                    if self.order[n.from..n.to].iter().any(|&k| hit(k)) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The triangle nearest point `p`, no further from it than `reach`; of two as near, the one met first. None when no
    /// triangle is that near.
    pub(crate) fn nearest(&self, tris: &[[V; 3]], p: V, reach: f64) -> Option<Nearest> {
        let mut best: Option<Nearest> = None;
        let limit = |best: &Option<Nearest>| best.map_or(reach * reach, |b| b.distance2);
        // the nearer half is looked in first, so the farther one is mostly passed over
        let mut stack = if self.nodes.is_empty() { Vec::new() } else { vec![(0, box_distance2(&self.nodes[0], p))] };
        while let Some((i, d2)) = stack.pop() {
            if d2 > limit(&best) {
                continue;
            }
            let n = &self.nodes[i];
            match n.halves {
                Some((a, b)) => {
                    let (da, db) = (box_distance2(&self.nodes[a], p), box_distance2(&self.nodes[b], p));
                    if da <= db {
                        stack.extend([(b, db), (a, da)]);
                    } else {
                        stack.extend([(a, da), (b, db)]);
                    }
                }
                None => {
                    for &k in &self.order[n.from..n.to] {
                        let (point, feature) = closest_on_triangle(p, tris[k]);
                        let d = sub(p, point);
                        let distance2 = dot(d, d);
                        if distance2 <= reach * reach && best.is_none_or(|b| distance2 < b.distance2) {
                            best = Some(Nearest { triangle: k, point, feature, distance2 });
                        }
                    }
                }
            }
        }
        best
    }
}

/// Whether the ray from `origin` in `dir` passes through the node's box within `reach` (the slab test).
fn meets(n: &Node, origin: V, dir: V, reach: f64) -> bool {
    let (mut near, mut far) = (0.0f64, reach);
    for a in 0..3 {
        if dir[a] == 0.0 {
            if origin[a] < n.lo[a] || origin[a] > n.hi[a] {
                return false;
            }
            continue;
        }
        let (t0, t1) = ((n.lo[a] - origin[a]) / dir[a], (n.hi[a] - origin[a]) / dir[a]);
        near = near.max(t0.min(t1));
        far = far.min(t0.max(t1));
        if near > far {
            return false;
        }
    }
    true
}

/// The squared distance from `p` to the node's box (0 inside it).
fn box_distance2(n: &Node, p: V) -> f64 {
    (0..3).map(|a| (n.lo[a] - p[a]).max(p[a] - n.hi[a]).max(0.0).powi(2)).sum()
}

/// The point of triangle `t` nearest `p`, and where on the triangle it lies: by the regions of the triangle's corners, edges
/// and inside that `p` can be in, as Ericson (Real-Time Collision Detection, 2005, 5.1.5) sorts them. The triangle must
/// have an area.
pub(crate) fn closest_on_triangle(p: V, t: [V; 3]) -> (V, Feature) {
    let [a, b, c] = t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, Feature::Corner(0));
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return (b, Feature::Corner(1));
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return (along(a, ab, d1 / (d1 - d3)), Feature::Edge(0));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return (c, Feature::Corner(2));
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return (along(a, ac, d2 / (d2 - d6)), Feature::Edge(2));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return (along(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))), Feature::Edge(1));
    }
    // inside: from its barycentric coordinates
    let sum = va + vb + vc;
    (along(along(a, ab, vb / sum), ac, vc / sum), Feature::Inside)
}

/// Whether a triangle has an area: its sides do not lie along one line.
pub(crate) fn has_area(t: &[V; 3]) -> bool {
    let (u, v) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let w = cross(u, v);
    dot(w, w) > 1e-24 * dot(u, u) * dot(v, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist2(a: V, b: V) -> f64 {
        let d = sub(a, b);
        dot(d, d)
    }

    #[test]
    fn the_nearest_point_of_a_triangle_is_found_at_its_corners_edges_and_inside() {
        let t = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 3.0, 0.0]];
        let cases = [
            ([-1.0, -1.0, 2.0], [0.0, 0.0, 0.0], Feature::Corner(0)),
            ([6.0, -1.0, 0.0], [4.0, 0.0, 0.0], Feature::Corner(1)),
            ([-0.5, 5.0, -1.0], [0.0, 3.0, 0.0], Feature::Corner(2)),
            ([2.0, -2.0, 1.0], [2.0, 0.0, 0.0], Feature::Edge(0)),
            // past the long side, square to it: (4, 0) to (0, 3) is 5 long, its outward normal (3, 4) / 5
            ([2.0 + 3.0, 1.5 + 4.0, 7.0], [2.0, 1.5, 0.0], Feature::Edge(1)),
            ([-3.0, 1.0, 0.0], [0.0, 1.0, 0.0], Feature::Edge(2)),
            ([1.0, 1.0, -5.0], [1.0, 1.0, 0.0], Feature::Inside),
        ];
        for (p, want, feature) in cases {
            let (got, f) = closest_on_triangle(p, t);
            assert!(dist2(got, want) < 1e-24, "{p:?}: {got:?} for {want:?}");
            assert_eq!(f, feature, "{p:?}");
        }
    }

    #[test]
    fn the_tree_finds_the_nearest_triangle_a_search_of_every_one_finds() {
        // 300 triangles of all sizes and slants through a 10 m cube, and points in and around it
        let at = |i: usize, k: usize| ((i * 7 + k * 13) as f64 * 0.731).sin() * 5.0 + ((i * 3 + k) as f64 * 1.37).cos() * 2.0;
        let tris: Vec<[V; 3]> = (0..300)
            .map(|i| {
                let c = [at(i, 0), at(i, 1), at(i, 2)];
                let s = 0.1 + (i % 7) as f64 * 0.3;
                [c, [c[0] + s * at(i, 3).cos(), c[1] + s, c[2]], [c[0], c[1] + s * at(i, 4).sin(), c[2] + s]]
            })
            .filter(has_area)
            .collect();
        assert!(tris.len() > 250);
        let bvh = Bvh::new(&tris);
        for j in 0..200 {
            let p = [at(j + 1000, 5) * 1.5, at(j + 1000, 6) * 1.5, at(j + 1000, 7) * 1.5];
            let brute = (0..tris.len()).map(|k| dist2(p, closest_on_triangle(p, tris[k]).0)).fold(f64::INFINITY, f64::min);
            let found = bvh.nearest(&tris, p, f64::INFINITY).expect("a triangle");
            assert_eq!(found.distance2, brute, "point {j}");
            assert_eq!(found.distance2, dist2(p, found.point));
            assert_eq!((found.point, found.feature), closest_on_triangle(p, tris[found.triangle]));
            // within a reach short of it, none
            assert_eq!(bvh.nearest(&tris, p, 0.99 * brute.sqrt()), None, "point {j}");
            assert!(bvh.nearest(&tris, p, 1.01 * brute.sqrt()).is_some(), "point {j}");
        }
        assert_eq!(Bvh::new(&[]).nearest(&[], [0.0; 3], f64::INFINITY), None);
    }
}
