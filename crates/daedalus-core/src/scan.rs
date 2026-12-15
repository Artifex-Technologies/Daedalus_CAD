//! Scans: point clouds from a 3D scanner, the steps that clean one up, and a surface made of one.
//!
//! A [`PointCloud`] is points with, when the scanner gives them, a colour and a normal each. Every step is a pure function
//! that returns a new cloud (or a mesh) and leaves its input as it was:
//! - [`crop`] keeps what lies in a box;
//! - [`remove_base`] finds the table or turntable the object stood on, the plane holding the most points (RANSAC, Fischler
//!   and Bolles 1981), and drops it with what lies under it;
//! - [`remove_outliers`] drops points far from their neighbours (statistical: a point whose mean distance to its k nearest
//!   neighbours is more than n standard deviations above the mean of that distance over the cloud);
//! - [`thin`] keeps one point per cell of a voxel grid, the average of the points in it;
//! - [`estimate_normals`] gives each point the normal of the plane through its nearest neighbours (principal component
//!   analysis), turned so that they agree across the surface (Hoppe, DeRose, Duchamp, McDonald and Stuetzle 1992);
//! - [`ball_pivot`] makes a mesh of the points: the ball-pivoting algorithm of Bernardini, Mittleman, Rushmeier, Silva and
//!   Taubin (1999), with a ball whose size [`ball_radius`] takes from the spacing of the points.
//!
//! Neighbours are found with a k-d tree. Everything is deterministic: RANSAC draws its points from a fixed linear
//! congruential generator, and no result depends on the order of a hash map.
//!
//! A scan and a model: [`align`] lines the scan up with the model, [`deviation`] measures how far it lies from it, and
//! [`fit`] fits a plane, a sphere or a cylinder to points chosen on it, to start a model from.

use crate::{Mesh, Paint, Plane};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::f64::consts::TAU;

pub mod align;
pub mod deviation;
pub mod fit;
mod surface;
#[cfg(test)]
mod synthetic;

type V = [f64; 3];

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
fn dist2(a: V, b: V) -> f64 {
    let d = sub(a, b);
    dot(d, d)
}
fn unit(a: V) -> Option<V> {
    let l = dot(a, a).sqrt();
    (l > 0.0 && l.is_finite()).then(|| scale(a, 1.0 / l))
}

/// A scan's points, with a colour and a normal for each when the scan has them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PointCloud {
    pub positions: Vec<[f64; 3]>,
    /// One per point, when the scan has colours.
    pub colours: Option<Vec<[u8; 3]>>,
    /// One per point, of unit length, when the scan has normals (or after [`estimate_normals`]).
    pub normals: Option<Vec<[f64; 3]>>,
}

impl PointCloud {
    /// Points with no colours or normals.
    pub fn new(positions: Vec<[f64; 3]>) -> PointCloud {
        PointCloud { positions, colours: None, normals: None }
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// The points numbered in `keep`, in that order, with their colours and normals.
    pub fn subset(&self, keep: &[usize]) -> PointCloud {
        PointCloud {
            positions: keep.iter().map(|&i| self.positions[i]).collect(),
            colours: self.colours.as_ref().map(|c| keep.iter().map(|&i| c[i]).collect()),
            normals: self.normals.as_ref().map(|n| keep.iter().map(|&i| n[i]).collect()),
        }
    }

    /// The points for which `keep` holds, in their order.
    fn filtered(&self, keep: impl Fn(usize) -> bool) -> PointCloud {
        self.subset(&(0..self.len()).filter(|&i| keep(i)).collect::<Vec<_>>())
    }
}

/// The points inside the box from `lo` to `hi` (its faces included).
pub fn crop(cloud: &PointCloud, lo: [f64; 3], hi: [f64; 3]) -> PointCloud {
    cloud.filtered(|i| {
        let p = cloud.positions[i];
        (0..3).all(|k| p[k] >= lo[k] && p[k] <= hi[k])
    })
}

/// RANSAC's first state: the same draws on every run.
const RANSAC_SEED: u64 = 0x5eed;
/// How sure RANSAC is to have drawn three points of the largest plane at least once before it stops.
const RANSAC_CONFIDENCE: f64 = 0.999;
const RANSAC_MAX_DRAWS: usize = 2000;

/// The plane holding the most points within `distance` of it (RANSAC: planes through three points drawn at random, as many
/// draws as it takes to have drawn three points of a plane that large 999 times in 1000, as Hartley and Zisserman count
/// them), fitted again by least squares through the points near it, and facing the side most of the other points lie on
/// (the object standing on it). None when the cloud has fewer than three points or they all lie on a line.
pub fn fit_plane(cloud: &PointCloud, distance: f64) -> Option<Plane> {
    let pts = &cloud.positions;
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let near = |o: V, normal: V| pts.iter().filter(move |&&p| dot(sub(p, o), normal).abs() <= distance);
    let mut rng = Lcg(RANSAC_SEED);
    let (mut best, mut best_count) = (None, 0);
    let (mut draws, mut needed) = (0, RANSAC_MAX_DRAWS);
    while draws < needed {
        draws += 1;
        let [a, b, c] = [rng.below(n), rng.below(n), rng.below(n)].map(|i| pts[i]);
        let (u, v) = (sub(b, a), sub(c, a));
        let w = cross(u, v);
        // three points on a line (or two the same) make no plane
        if dot(w, w) <= 1e-24 * dot(u, u) * dot(v, v) {
            continue;
        }
        let Some(normal) = unit(w) else { continue };
        let count = near(a, normal).count();
        if count > best_count {
            (best, best_count) = (Some((a, normal)), count);
            let miss = 1.0 - (count as f64 / n as f64).powi(3);
            needed =
                if miss <= 0.0 { draws } else { ((1.0 - RANSAC_CONFIDENCE).ln() / miss.ln()).ceil().min(RANSAC_MAX_DRAWS as f64) as usize };
        }
    }
    let (o, normal) = best?;
    let on: Vec<V> = near(o, normal).copied().collect();
    let (o, normal) = if on.len() >= 3 { least_squares_plane(&on) } else { (o, normal) };
    let side: i64 = pts.iter().map(|&p| dot(sub(p, o), normal)).filter(|d| d.abs() > distance).map(|d| d.signum() as i64).sum();
    Plane::from_point_normal(o, if side < 0 { scale(normal, -1.0) } else { normal })
}

/// The cloud without its base: the plane [`fit_plane`] finds and every point within `distance` of it or under it (on the
/// side away from most of the points), as a scan of an object standing on a table is cleaned. Also the plane. None when no
/// plane is found.
pub fn remove_base(cloud: &PointCloud, distance: f64) -> Option<(PointCloud, Plane)> {
    let plane = fit_plane(cloud, distance)?;
    Some((cloud.filtered(|i| dot(sub(cloud.positions[i], plane.origin), plane.normal) > distance), plane))
}

/// The cloud without its outliers: a point goes when its mean distance to its `k` nearest neighbours is more than
/// `std_ratio` standard deviations over the mean of that distance across the cloud.
pub fn remove_outliers(cloud: &PointCloud, k: usize, std_ratio: f64) -> PointCloud {
    let n = cloud.len();
    let k = k.min(n.saturating_sub(1));
    if k == 0 {
        return cloud.clone();
    }
    let tree = KdTree::new(&cloud.positions);
    let mean: Vec<f64> =
        (0..n).map(|i| tree.nearest(cloud.positions[i], k, Some(i)).iter().map(|&(d2, _)| d2.sqrt()).sum::<f64>() / k as f64).collect();
    let mu = mean.iter().sum::<f64>() / n as f64;
    let sigma = (mean.iter().map(|d| (d - mu).powi(2)).sum::<f64>() / n as f64).sqrt();
    cloud.filtered(|i| mean[i] <= mu + std_ratio * sigma)
}

/// The cloud thinned to one point per cell of a grid of cubes `cell` wide (cells from the origin): the average of the
/// points in the cell, their colours and their normals (a normal that averages out to nothing is the first point's), in the
/// order the cells are first met. A cell size that is not above 0 leaves the cloud as it is.
pub fn thin(cloud: &PointCloud, cell: f64) -> PointCloud {
    if cell.is_nan() || cell <= 0.0 {
        return cloud.clone();
    }
    let mut slot: HashMap<[i64; 3], usize> = HashMap::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (i, p) in cloud.positions.iter().enumerate() {
        let s = *slot.entry(p.map(|c| (c / cell).floor() as i64)).or_insert_with(|| {
            members.push(Vec::new());
            members.len() - 1
        });
        members[s].push(i);
    }
    let mean = |m: &[usize], at: &dyn Fn(usize) -> V| scale(m.iter().fold([0.0; 3], |s, &i| add(s, at(i))), 1.0 / m.len() as f64);
    PointCloud {
        positions: members.iter().map(|m| mean(m, &|i| cloud.positions[i])).collect(),
        colours: cloud
            .colours
            .as_ref()
            .map(|c| members.iter().map(|m| mean(m, &|i| c[i].map(f64::from)).map(|x| x.round() as u8)).collect()),
        normals: cloud.normals.as_ref().map(|n| members.iter().map(|m| unit(mean(m, &|i| n[i])).unwrap_or(n[m[0]])).collect()),
    }
}

/// The cloud with a normal for each point, across the plane that fits it and its `k` nearest neighbours best (the way they
/// spread least), and turned so that neighbours agree, as Hoppe et al. (1992) do it: in each piece of the cloud (points
/// joined through their neighbours), along a minimum spanning tree of the neighbours where the cost of a step is how far
/// their normals differ, so the turn is passed on where the surface is flattest first. Then each piece faces out, away from
/// its middle, when its points clearly say which way that is: their distances out from the middle along their normals,
/// summed, come to more than half of the same distances summed without their signs (three parts facing out to one facing
/// in). A piece with no clear outside, such as a flat or a wavy one, faces the way of the largest part of its normals' sum
/// (z before y before x on a tie): one lying flat faces up (+z), however its noise falls.
pub fn estimate_normals(cloud: &PointCloud, k: usize) -> PointCloud {
    let n = cloud.len();
    let pts = &cloud.positions;
    if n < 3 {
        return PointCloud { normals: Some(vec![[0.0, 0.0, 1.0]; n]), ..cloud.clone() };
    }
    let k = k.clamp(2, n - 1);
    let tree = KdTree::new(pts);
    let neighbours: Vec<Vec<usize>> = (0..n).map(|i| tree.nearest(pts[i], k, Some(i)).into_iter().map(|(_, j)| j).collect()).collect();
    let mut normals: Vec<V> = (0..n)
        .map(|i| {
            let around: Vec<V> = std::iter::once(i).chain(neighbours[i].iter().copied()).map(|j| pts[j]).collect();
            least_squares_plane(&around).1
        })
        .collect();
    // the neighbours both ways
    let mut graph = neighbours.clone();
    for (i, near) in neighbours.iter().enumerate() {
        for &j in near {
            if !neighbours[j].contains(&i) {
                graph[j].push(i);
            }
        }
    }
    let mut reached = vec![false; n];
    let mut done = vec![false; n];
    for start in 0..n {
        if reached[start] {
            continue;
        }
        reached[start] = true;
        let mut piece = vec![start];
        let mut next = 0;
        while next < piece.len() {
            for &j in &graph[piece[next]] {
                if !reached[j] {
                    reached[j] = true;
                    piece.push(j);
                }
            }
            next += 1;
        }
        // Prim's tree from the piece's first point; a step's cost is 1 - |cos| of the angle between the normals, ordered by
        // its bits (a number that is not negative orders as its bits do)
        let cost = |a: V, b: V| (1.0 - dot(a, b).abs()).max(0.0).to_bits();
        done[start] = true;
        let mut heap = BinaryHeap::new();
        for &j in &graph[start] {
            heap.push(Reverse((cost(normals[start], normals[j]), j, start)));
        }
        while let Some(Reverse((_, j, from))) = heap.pop() {
            if done[j] {
                continue;
            }
            done[j] = true;
            if dot(normals[from], normals[j]) < 0.0 {
                normals[j] = scale(normals[j], -1.0);
            }
            for &l in &graph[j] {
                if !done[l] {
                    heap.push(Reverse((cost(normals[j], normals[l]), l, j)));
                }
            }
        }
        let middle = scale(piece.iter().fold([0.0; 3], |s, &i| add(s, pts[i])), 1.0 / piece.len() as f64);
        let out: Vec<f64> = piece.iter().map(|&i| dot(normals[i], sub(pts[i], middle))).collect();
        let (outward, spread) = (out.iter().sum::<f64>(), out.iter().map(|d| d.abs()).sum::<f64>());
        let inward = if outward.abs() > 0.5 * spread {
            outward < 0.0
        } else {
            let sum = piece.iter().fold([0.0; 3], |s, &i| add(s, normals[i]));
            // the last of equal parts is taken: z before y before x
            let most = (0..3).max_by(|&a, &b| sum[a].abs().total_cmp(&sum[b].abs())).unwrap_or(2);
            sum[most] < 0.0
        };
        if inward {
            for &i in &piece {
                normals[i] = scale(normals[i], -1.0);
            }
        }
    }
    PointCloud { normals: Some(normals), ..cloud.clone() }
}

/// The ball's radius for [`ball_pivot`] in mean distances from a point to its nearest neighbour, measured on 200 synthetic
/// scans of a cylinder with noise, thinned on a 4 mm grid: with 2, 44 % of the meshes had holes (up to five), as the ball
/// fell through the gaps the grid leaves; with 2.5, 9 % had one, where the noise folds the surface; 3 left a few fewer
/// (5 %) but rolls over more of a scan's fine detail.
const BALL_SPACINGS: f64 = 2.5;
/// How many neighbours [`ball_pivot`] fits a normal to when the cloud has none.
const NORMAL_NEIGHBOURS: usize = 12;

/// A ball radius for [`ball_pivot`] from the spacing of the points: 2.5 times the mean distance from a point to its nearest
/// neighbour. 0 for fewer than two points.
pub fn ball_radius(cloud: &PointCloud) -> f64 {
    let n = cloud.len();
    if n < 2 {
        return 0.0;
    }
    let tree = KdTree::new(&cloud.positions);
    let sum: f64 = (0..n).map(|i| tree.nearest(cloud.positions[i], 1, Some(i))[0].0.sqrt()).sum();
    BALL_SPACINGS * sum / n as f64
}

/// A mesh of the cloud's points by ball pivoting (Bernardini, Mittleman, Rushmeier, Silva and Taubin 1999). A ball of
/// `radius` is set on three points it touches with no point inside it (a seed triangle), then rolled over each edge of the
/// mesh as it grows until it touches another point, which makes the next triangle; an edge it rolls over without touching
/// one in reach is left as a border. When no edge is left to roll over, a new seed is looked for among the points not used
/// yet. The ball rolls on the side the normals point to: a triangle is made only where it faces the way its corners'
/// normals do, from a point not used yet or on the mesh's border, and never so that two triangles wind an edge the same way
/// (an edge has one or two triangles). Triangles are wound counter-clockwise seen from that side; the mesh holds only the
/// points used, in their order, and its faces are painted the mean colour of their corners when the cloud has colours.
/// Points without normals get them from [`estimate_normals`] first.
pub fn ball_pivot(cloud: &PointCloud, radius: f64) -> Mesh {
    let estimated;
    let cloud = if cloud.normals.is_some() {
        cloud
    } else {
        estimated = estimate_normals(cloud, NORMAL_NEIGHBOURS);
        &estimated
    };
    let n = cloud.len();
    if radius.is_nan() || radius <= 0.0 || n < 3 {
        return Mesh::new();
    }
    let mut ball = Pivoting {
        points: &cloud.positions,
        normals: cloud.normals.as_deref().unwrap_or_default(),
        tree: KdTree::new(&cloud.positions),
        radius,
        triangles: Vec::new(),
        edges: HashSet::new(),
        front: HashMap::new(),
        queue: VecDeque::new(),
        used: vec![false; n],
        on_front: vec![0; n],
    };
    let mut next_seed = 0;
    loop {
        while let Some(e) = ball.queue.pop_front() {
            // an edge closed since it was queued has its two triangles
            let Some(&edge) = ball.front.get(&e) else { continue };
            // one the ball touches nothing it may take from stays on the front, a border
            if let Some((k, centre)) = ball.pivot(e, edge).filter(|&(k, _)| ball.may_take(e, k)) {
                ball.add([e.1, e.0, k], centre);
            }
        }
        match ball.seed(&mut next_seed) {
            Some((t, centre)) => ball.add(t, centre),
            None => break,
        }
    }
    let mut index = vec![u32::MAX; n];
    let mut mesh = Mesh::new();
    for i in (0..n).filter(|&i| ball.used[i]) {
        index[i] = mesh.add_vertex(cloud.positions[i]);
    }
    for t in &ball.triangles {
        mesh.add_face(t.iter().map(|&i| index[i]).collect());
    }
    if let Some(c) = &cloud.colours {
        paint_faces(&mut mesh, &(0..n).filter(|&i| ball.used[i]).map(|i| c[i]).collect::<Vec<_>>());
    }
    mesh
}

/// Paints each face of `mesh` the mean colour of its corners, `colours` holding one per vertex (a scan made a mesh).
pub fn paint_faces(mesh: &mut Mesh, colours: &[[u8; 3]]) {
    for f in 0..mesh.faces.len() {
        let corners = &mesh.faces[f];
        let n = corners.len() as u64;
        let sum = corners.iter().fold([0u64; 3], |s, &v| {
            let c = colours[v as usize];
            [s[0] + u64::from(c[0]), s[1] + u64::from(c[1]), s[2] + u64::from(c[2])]
        });
        mesh.set_color(f, Some(Paint::from(sum.map(|s| ((s + n / 2) / n) as u8))));
    }
}

/// An edge of the front (the border of the mesh made so far), as its triangle winds it: the triangle's third corner, and
/// the centre of the ball that made it.
#[derive(Clone, Copy)]
struct FrontEdge {
    opposite: usize,
    centre: V,
}

/// Ball pivoting under way.
struct Pivoting<'a> {
    points: &'a [V],
    normals: &'a [V],
    tree: KdTree<'a>,
    radius: f64,
    triangles: Vec<[usize; 3]>,
    /// The triangles' edges, each as its triangle winds it.
    edges: HashSet<(usize, usize)>,
    /// The edges with one triangle.
    front: HashMap<(usize, usize), FrontEdge>,
    /// The front's edges to roll over, in the order they were made.
    queue: VecDeque<(usize, usize)>,
    used: Vec<bool>,
    /// How many front edges each point is on.
    on_front: Vec<u32>,
}

impl Pivoting<'_> {
    /// The centre of the ball that touches `a`, `b` and `c` on the side their winding faces, if it is large enough to touch
    /// all three and they are not on a line.
    fn centre(&self, [a, b, c]: [usize; 3]) -> Option<V> {
        let (a, u, v) = (self.points[a], sub(self.points[b], self.points[a]), sub(self.points[c], self.points[a]));
        let w = cross(u, v);
        let ww = dot(w, w);
        if ww <= 1e-24 * dot(u, u) * dot(v, v) {
            return None;
        }
        // from a to the centre of the circle through the three
        let to_circle = scale(add(scale(cross(v, w), dot(u, u)), scale(cross(w, u), dot(v, v))), 0.5 / ww);
        let rise = self.radius * self.radius - dot(to_circle, to_circle);
        (rise >= 0.0).then(|| add(add(a, to_circle), scale(w, (rise / ww).sqrt())))
    }

    /// Whether triangle `t`, as wound, faces the side its corners' normals point to.
    fn faces_out(&self, t: [usize; 3]) -> bool {
        let [a, b, c] = t.map(|i| self.points[i]);
        let w = cross(sub(b, a), sub(c, a));
        t.iter().all(|&i| dot(w, self.normals[i]) > 0.0)
    }

    /// Whether no point but `corners` lies inside the ball at `centre` (one on its surface may).
    fn empty(&self, centre: V, corners: [usize; 3]) -> bool {
        self.tree.within(centre, self.radius * (1.0 - 1e-7)).iter().all(|i| corners.contains(i))
    }

    /// Rolls the ball over the front edge `a`-`b`, away from its triangle: the first point it touches that makes a triangle
    /// facing the way the normals do, and the ball's centre there, if the ball is empty there.
    fn pivot(&self, (a, b): (usize, usize), edge: FrontEdge) -> Option<(usize, V)> {
        let (pa, pb) = (self.points[a], self.points[b]);
        let mid = scale(add(pa, pb), 0.5);
        let axis = unit(sub(pb, pa))?;
        // the ball's centre turns about the edge, from where it made the triangle; the angle is measured from there
        let start = sub(edge.centre, mid);
        let u = unit(sub(start, scale(axis, dot(start, axis))))?;
        let v = cross(axis, u);
        let mut first: Option<(f64, usize, V)> = None;
        // the centre stays within the radius of the edge's middle, so whatever it touches is within twice the radius
        for x in self.tree.within(mid, 2.0 * self.radius) {
            // the new triangle lies across the edge from the old one and winds it the other way
            let t = [b, a, x];
            if x == a || x == b || x == edge.opposite || !self.faces_out(t) {
                continue;
            }
            let Some(c) = self.centre(t) else { continue };
            let w = sub(c, mid);
            let mut angle = dot(w, v).atan2(dot(w, u));
            if angle < 0.0 {
                angle += TAU;
            }
            // a point on the ball where it starts (four points on one sphere, as on a grid) is touched at once
            if angle > TAU - 1e-9 {
                angle = 0.0;
            }
            if first.is_none_or(|(f, y, _)| (angle, x) < (f, y)) {
                first = Some((angle, x, c));
            }
        }
        let (_, x, c) = first?;
        self.empty(c, [a, b, x]).then_some((x, c))
    }

    /// Whether the triangle `b`, `a`, `k` may be made on the front edge `a`-`b`: `k` is not used yet or is on the front (not
    /// inside the mesh), and no triangle winds either new edge the same way already.
    fn may_take(&self, (a, b): (usize, usize), k: usize) -> bool {
        (!self.used[k] || self.on_front[k] > 0) && !self.edges.contains(&(a, k)) && !self.edges.contains(&(k, b))
    }

    /// Makes triangle `t`: each of its edges either closes a front edge wound the other way (which then has its two
    /// triangles) or becomes a front edge to roll over.
    fn add(&mut self, t: [usize; 3], centre: V) {
        self.triangles.push(t);
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            self.used[a] = true;
            self.edges.insert((a, b));
            if self.front.remove(&(b, a)).is_some() {
                self.on_front[a] -= 1;
                self.on_front[b] -= 1;
            } else {
                self.front.insert((a, b), FrontEdge { opposite: t[(k + 2) % 3], centre });
                self.on_front[a] += 1;
                self.on_front[b] += 1;
                self.queue.push_back((a, b));
            }
        }
    }

    /// A seed triangle of points not used yet, the first from point `*next` on: the nearest pair around a point (by their
    /// distances to it) that makes a triangle facing the way their normals do, with an empty ball on it. `*next` moves past
    /// the points tried.
    fn seed(&self, next: &mut usize) -> Option<([usize; 3], V)> {
        while *next < self.points.len() {
            let s = *next;
            *next += 1;
            if self.used[s] {
                continue;
            }
            let ps = self.points[s];
            let mut near: Vec<(f64, usize)> = self
                .tree
                .within(ps, 2.0 * self.radius)
                .into_iter()
                .filter(|&i| i != s && !self.used[i])
                .map(|i| (dist2(ps, self.points[i]), i))
                .collect();
            near.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
            for (i, &(_, x)) in near.iter().enumerate() {
                for &(_, y) in &near[i + 1..] {
                    let t = [s, x, y];
                    let t = if self.faces_out(t) { t } else { [s, y, x] };
                    if !self.faces_out(t) {
                        continue;
                    }
                    if let Some(c) = self.centre(t).filter(|&c| self.empty(c, t)) {
                        return Some((t, c));
                    }
                }
            }
        }
        None
    }
}

/// The centroid of `points` and the way they spread least (the eigenvector of the smallest eigenvalue of their
/// covariance): the plane that fits them best by least squares.
fn least_squares_plane(points: &[V]) -> (V, V) {
    let (middle, _, directions) = spread(points);
    (middle, directions[0])
}

/// The centroid of `points` and how they spread about it (principal component analysis): the eigenvalues of their scatter
/// matrix (the sums of the products of their coordinates about the centroid), smallest first, and the matching directions.
fn spread(points: &[V]) -> (V, [f64; 3], [V; 3]) {
    let middle = scale(points.iter().fold([0.0; 3], |s, &p| add(s, p)), 1.0 / points.len() as f64);
    let mut m = [[0.0; 3]; 3];
    for &p in points {
        let d = sub(p, middle);
        for (row, &dr) in m.iter_mut().zip(&d) {
            for (cell, &ds) in row.iter_mut().zip(&d) {
                *cell += dr * ds;
            }
        }
    }
    let (values, v) = symmetric_eigen(m);
    let mut order = [0, 1, 2];
    order.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
    (middle, order.map(|k| values[k]), order.map(|k| [v[0][k], v[1][k], v[2][k]]))
}

/// The normal equations (A^T A x = A^T b) of the least squares problem whose equations are `rows`, each (a, b) for a . x = b.
fn normal_equations<const N: usize>(rows: impl IntoIterator<Item = ([f64; N], f64)>) -> ([[f64; N]; N], [f64; N]) {
    let (mut m, mut r) = ([[0.0; N]; N], [0.0; N]);
    for (a, b) in rows {
        for ((row, ri), &ai) in m.iter_mut().zip(&mut r).zip(&a) {
            *ri += ai * b;
            for (cell, &aj) in row.iter_mut().zip(&a) {
                *cell += ai * aj;
            }
        }
    }
    (m, r)
}

/// How far across their widest direction points may spread, against how far they spread along it, and still count as lying
/// on one line (or across their two widest directions, in one plane): a millionth, too little to fix a turn about the line
/// or a shape across the plane that could be trusted.
const FLAT: f64 = 1e-6;

/// Whether points that spread as `spread` says (from [`spread`]) lie on one line, or are all one point.
fn on_a_line(spread: [f64; 3]) -> bool {
    spread[1] <= FLAT * FLAT * spread[2]
}

/// Whether points that spread as `spread` says (from [`spread`]) lie in one plane.
fn in_a_plane(spread: [f64; 3]) -> bool {
    spread[0] <= FLAT * FLAT * spread[2]
}

/// The eigenvalues of the symmetric matrix `a` and its eigenvectors, of unit length, as the columns of the second matrix
/// (column `k` goes with value `k`): cyclic Jacobi rotations, as Golub and Van Loan give them.
fn symmetric_eigen<const N: usize>(mut a: [[f64; N]; N]) -> ([f64; N], [[f64; N]; N]) {
    let mut v = [[0.0; N]; N];
    for (k, row) in v.iter_mut().enumerate() {
        row[k] = 1.0;
    }
    for _ in 0..32 {
        let (mut off, mut diagonal) = (0.0, 0.0);
        for (p, row) in a.iter().enumerate() {
            diagonal += row[p].powi(2);
            for x in &row[p + 1..] {
                off += x.powi(2);
            }
        }
        if off <= 1e-30 * diagonal {
            break;
        }
        for p in 0..N {
            for q in p + 1..N {
                let apq = a[p][q];
                if apq == 0.0 {
                    continue;
                }
                // the rotation in the p-q plane that clears a[p][q]
                let theta = (a[q][q] - a[p][p]) / (2.0 * apq);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                a[p][p] -= t * apq;
                a[q][q] += t * apq;
                a[p][q] = 0.0;
                a[q][p] = 0.0;
                for r in (0..N).filter(|&r| r != p && r != q) {
                    let (arp, arq) = (a[r][p], a[r][q]);
                    a[r][p] = c * arp - s * arq;
                    a[p][r] = a[r][p];
                    a[r][q] = s * arp + c * arq;
                    a[q][r] = a[r][q];
                }
                for row in &mut v {
                    let (vp, vq) = (row[p], row[q]);
                    row[p] = c * vp - s * vq;
                    row[q] = s * vp + c * vq;
                }
            }
        }
    }
    (std::array::from_fn(|k| a[k][k]), v)
}

/// A linear congruential generator (Knuth's MMIX constants): the same draws on every run.
struct Lcg(u64);

impl Lcg {
    /// The next 31 bits (the high ones, which are the most random).
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// A number from 0 up to `n` (not included).
    fn below(&mut self, n: usize) -> usize {
        (((self.next() << 31) | self.next()) % n as u64) as usize
    }
}

/// A k-d tree over points (Bentley 1975), for the nearest neighbours of a point and the points within a distance of one:
/// the points' numbers in one array, each range split at its median along its widest side, the median at the middle.
struct KdTree<'a> {
    points: &'a [V],
    order: Vec<usize>,
    /// The side the range whose middle is here is split along.
    axis: Vec<u8>,
}

impl<'a> KdTree<'a> {
    fn new(points: &'a [V]) -> KdTree<'a> {
        let mut tree = KdTree { points, order: (0..points.len()).collect(), axis: vec![0; points.len()] };
        tree.build(0, points.len());
        tree
    }

    fn build(&mut self, lo: usize, hi: usize) {
        if hi - lo < 2 {
            return;
        }
        let first = self.points[self.order[lo]];
        let (min, max) = self.order[lo..hi].iter().fold((first, first), |(min, max), &i| {
            let p = self.points[i];
            ([min[0].min(p[0]), min[1].min(p[1]), min[2].min(p[2])], [max[0].max(p[0]), max[1].max(p[1]), max[2].max(p[2])])
        });
        let size = sub(max, min);
        let a = if size[0] >= size[1] && size[0] >= size[2] {
            0
        } else if size[1] >= size[2] {
            1
        } else {
            2
        };
        let mid = (lo + hi) / 2;
        let points = self.points;
        self.order[lo..hi].select_nth_unstable_by(mid - lo, |&i, &j| points[i][a].total_cmp(&points[j][a]).then(i.cmp(&j)));
        self.axis[mid] = a as u8;
        self.build(lo, mid);
        self.build(mid + 1, hi);
    }

    /// The `k` points nearest `p`, nearest first, as (squared distance, number); ties go to the lower number. Point `skip` is
    /// left out.
    fn nearest(&self, p: V, k: usize, skip: Option<usize>) -> Vec<(f64, usize)> {
        let mut best = Vec::with_capacity(k + 1);
        if k > 0 {
            self.nearest_in(0, self.order.len(), p, k, skip, &mut best);
        }
        best
    }

    fn nearest_in(&self, lo: usize, hi: usize, p: V, k: usize, skip: Option<usize>, best: &mut Vec<(f64, usize)>) {
        if lo >= hi {
            return;
        }
        let mid = (lo + hi) / 2;
        let i = self.order[mid];
        let q = self.points[i];
        if skip != Some(i) {
            let d = (dist2(p, q), i);
            if best.len() < k || d < best[k - 1] {
                let at = best.partition_point(|b| *b < d);
                best.insert(at, d);
                best.truncate(k);
            }
        }
        let a = self.axis[mid] as usize;
        let across = p[a] - q[a];
        let (near, far) = if across < 0.0 { ((lo, mid), (mid + 1, hi)) } else { ((mid + 1, hi), (lo, mid)) };
        self.nearest_in(near.0, near.1, p, k, skip, best);
        if best.len() < k || across * across <= best[k - 1].0 {
            self.nearest_in(far.0, far.1, p, k, skip, best);
        }
    }

    /// The points within `r` of `p` (as far as `r` too), in the tree's order.
    fn within(&self, p: V, r: f64) -> Vec<usize> {
        let mut out = Vec::new();
        self.within_in(0, self.order.len(), p, r * r, &mut out);
        out
    }

    fn within_in(&self, lo: usize, hi: usize, p: V, r2: f64, out: &mut Vec<usize>) {
        if lo >= hi {
            return;
        }
        let mid = (lo + hi) / 2;
        let i = self.order[mid];
        let q = self.points[i];
        if dist2(p, q) <= r2 {
            out.push(i);
        }
        let a = self.axis[mid] as usize;
        let across = p[a] - q[a];
        if across <= 0.0 || across * across <= r2 {
            self.within_in(lo, mid, p, r2, out);
        }
        if across >= 0.0 || across * across <= r2 {
            self.within_in(mid + 1, hi, p, r2, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::synthetic::{gauss, uniform};
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::f64::consts::{PI, TAU};
    use std::ops::Range;

    /// The scanned cylinder's radius and height, in metres, and the scanner's noise (a standard deviation).
    const R: f64 = 0.05;
    const H: f64 = 0.12;
    const NOISE: f64 = 0.0002;
    const SIDE_RED: [u8; 3] = [200, 40, 40];
    const TABLE_GREY: [u8; 3] = [128, 128, 128];
    /// The box the scan is cropped to: the table and the air around the cylinder, not what is far away.
    const BOX: ([f64; 3], [f64; 3]) = ([-0.15, -0.15, -0.05], [0.15, 0.15, 0.25]);
    /// How far from the table's plane a point is taken as part of it.
    const BASE: f64 = 0.002;

    /// A synthetic scan and which of its points are what, by their numbers.
    struct Scan {
        cloud: PointCloud,
        side: Range<usize>,
        table: Range<usize>,
        /// Outliers in the air around the cylinder, at least 10 mm from the side and the table.
        air: Range<usize>,
        /// Points far away, outside the box.
        far: Range<usize>,
    }

    /// The first state of the random numbers the synthetic scan is made of, in the tests that take one scan.
    const SEED: u64 = 2026;

    /// A synthetic scan of a known cylinder: 6000 points on the side of an open cylinder of radius R and height H standing
    /// on a table (the plane z = 0), 5100 on the table around it as densely (none under the cylinder, where the scanner cannot
    /// see), all with NOISE across the surface; then 60 outliers in the air around it and 20 far away. The side is red, the
    /// table grey, the outliers any colour. Each `seed` gives the same scan with other noise.
    fn scan(seed: u64) -> Scan {
        let mut g = Lcg(seed);
        let (mut pts, mut colours) = (Vec::new(), Vec::new());
        for _ in 0..6000 {
            let (a, z) = (TAU * uniform(&mut g), H * uniform(&mut g));
            let r = R + NOISE * gauss(&mut g);
            pts.push([r * a.cos(), r * a.sin(), z]);
            colours.push(SIDE_RED);
        }
        let side = 0..pts.len();
        while pts.len() < side.end + 5100 {
            let (x, y) = (0.2 * uniform(&mut g) - 0.1, 0.2 * uniform(&mut g) - 0.1);
            if x.hypot(y) > R {
                pts.push([x, y, NOISE * gauss(&mut g)]);
                colours.push(TABLE_GREY);
            }
        }
        let table = side.end..pts.len();
        while pts.len() < table.end + 60 {
            let p = [0.2 * uniform(&mut g) - 0.1, 0.2 * uniform(&mut g) - 0.1, 0.2 * uniform(&mut g) - 0.03];
            let near_side = (p[0].hypot(p[1]) - R).abs() < 0.01 && p[2] > -0.01 && p[2] < H + 0.01;
            if p[2].abs() > 0.01 && !near_side {
                pts.push(p);
                colours.push([0, 1, 2].map(|_| (uniform(&mut g) * 256.0) as u8));
            }
        }
        let air = table.end..pts.len();
        for _ in 0..20 {
            pts.push([0.3 + uniform(&mut g), uniform(&mut g) - 0.5, uniform(&mut g)]);
            colours.push([0, 0, 255]);
        }
        let far = air.end..pts.len();
        Scan { cloud: PointCloud { positions: pts, colours: Some(colours), normals: None }, side, table, air, far }
    }

    fn cropped(seed: u64) -> PointCloud {
        crop(&scan(seed).cloud, BOX.0, BOX.1)
    }

    /// The cropped scan without its outliers and its table. The outliers go first, while the table's many points keep the
    /// spread of the distances to the neighbours small, so that every outlier stands out from it (the other way round, one of
    /// the outliers at least 10 mm from the side stayed in 18 of 200 scans).
    fn cleaned(seed: u64) -> PointCloud {
        let cloud = remove_outliers(&cropped(seed), 8, 2.0);
        remove_base(&cloud, BASE).expect("the table is found").0
    }

    fn bits(p: &[f64; 3]) -> [u64; 3] {
        p.map(f64::to_bits)
    }

    /// A triangle's corners and its normal by its winding, the length of which is twice its area.
    fn triangle(mesh: &Mesh, face: &[u32]) -> ([[f64; 3]; 3], [f64; 3]) {
        let [a, b, c] = [face[0], face[1], face[2]].map(|i| mesh.positions[i as usize]);
        ([a, b, c], cross(sub(b, a), sub(c, a)))
    }

    fn area(mesh: &Mesh) -> f64 {
        mesh.faces
            .iter()
            .map(|f| {
                let n = triangle(mesh, f).1;
                0.5 * dot(n, n).sqrt()
            })
            .sum()
    }

    /// Checks that a mesh of triangles is an orientable surface (no edge wound the same way by two triangles, so no edge has
    /// more than two) and gives its Euler characteristic (vertices - edges + faces) and the number of edges on its border.
    fn surface(mesh: &Mesh) -> (i64, usize) {
        let mut directed = HashSet::new();
        for f in &mesh.faces {
            assert_eq!(f.len(), 3);
            for k in 0..3 {
                assert!(directed.insert((f[k], f[(k + 1) % 3])), "two triangles wind the edge {}-{} the same way", f[k], f[(k + 1) % 3]);
            }
        }
        let border = directed.iter().filter(|&&(a, b)| !directed.contains(&(b, a))).count();
        let edges = (directed.len() + border) / 2;
        (mesh.positions.len() as i64 - edges as i64 + mesh.faces.len() as i64, border)
    }

    /// How many pieces a mesh is in: vertices joined through faces.
    fn pieces(mesh: &Mesh) -> usize {
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut parent: Vec<usize> = (0..mesh.positions.len()).collect();
        for f in &mesh.faces {
            for &v in &f[1..] {
                let (a, b) = (root(&mut parent, f[0] as usize), root(&mut parent, v as usize));
                parent[a] = b;
            }
        }
        (0..parent.len()).filter(|&i| root(&mut parent, i) == i).count()
    }

    #[test]
    fn the_tree_finds_what_a_search_of_every_point_finds() {
        let s = scan(SEED);
        // with some points twice, so that distances tie
        let mut pts = s.cloud.positions[..2000].to_vec();
        pts.extend_from_within(..30);
        let tree = KdTree::new(&pts);
        for (i, &p) in pts.iter().enumerate().step_by(23) {
            let mut all: Vec<(f64, usize)> = (0..pts.len()).filter(|&j| j != i).map(|j| (dist2(p, pts[j]), j)).collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            assert_eq!(tree.nearest(p, 10, Some(i)), all[..10], "point {i}");
            let mut within = tree.within(p, 0.01);
            within.sort_unstable();
            let brute: Vec<usize> = (0..pts.len()).filter(|&j| dist2(p, pts[j]) <= 0.01 * 0.01).collect();
            assert_eq!(within, brute, "point {i}");
        }
    }

    #[test]
    fn a_box_keeps_the_points_inside_it_and_drops_the_rest() {
        let s = scan(SEED);
        let kept = crop(&s.cloud, BOX.0, BOX.1);
        // the far points come last; everything before them is inside
        assert_eq!(kept.positions[..], s.cloud.positions[..s.far.start]);
        assert_eq!(kept.colours.as_deref(), s.cloud.colours.as_ref().map(|c| &c[..s.far.start]));
        assert_eq!(kept.normals, None);
        // a box's faces are inside it
        let edge = PointCloud::new(vec![[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0 + 1e-9], [0.5, -1e-9, 0.5]]);
        assert_eq!(crop(&edge, [0.0; 3], [1.0; 3]).positions, edge.positions[..2]);
    }

    #[test]
    fn the_table_is_found_and_dropped_with_what_lies_under_it() {
        let s = scan(SEED);
        let cloud = crop(&s.cloud, BOX.0, BOX.1);
        let plane = fit_plane(&cloud, BASE).expect("a plane");
        assert!(plane.normal[2] > 0.9999, "the table, facing up toward the cylinder: {:?}", plane.normal);
        assert!(plane.origin[2].abs() < 0.0001, "through z = 0: {:?}", plane.origin);
        let (kept, base) = remove_base(&cloud, BASE).expect("the table is found");
        assert_eq!(base, plane);
        // nothing of the table is left, nor the outliers under it; the side over the cut is all there
        assert!(kept.positions.iter().all(|p| p[2] > 0.0019), "nothing within 2 mm of the table or under it");
        let colours = kept.colours.as_ref().unwrap();
        assert!(!colours.contains(&TABLE_GREY));
        let red = colours.iter().filter(|&&c| c == SIDE_RED).count();
        let over = |z: f64| s.side.clone().filter(|&i| s.cloud.positions[i][2] > z).count();
        assert!(red >= over(0.0025) && red <= over(0.0015), "{red} of the side's points are left");
        assert!(s.air.clone().filter(|&i| s.cloud.positions[i][2] < 0.0).count() > 3, "some outliers were under the table");
    }

    #[test]
    fn points_far_from_their_neighbours_are_dropped() {
        let s = scan(SEED);
        let cloud = crop(&s.cloud, BOX.0, BOX.1);
        let kept: HashSet<[u64; 3]> = remove_outliers(&cloud, 8, 2.0).positions.iter().map(bits).collect();
        let pts = &s.cloud.positions;
        assert!(s.air.clone().all(|i| !kept.contains(&bits(&pts[i]))), "every outlier in the air goes");
        let surface = s.side.start..s.table.end;
        let stay = surface.clone().filter(|&i| kept.contains(&bits(&pts[i]))).count();
        assert!(stay as f64 >= 0.99 * surface.len() as f64, "{stay} of {} points on the cylinder and the table stay", surface.len());
    }

    #[test]
    fn an_outlier_is_a_point_whose_neighbours_are_farther_than_the_mean_by_n_deviations() {
        // five points 1 apart on a line and one 96 past them: their distances to the nearest neighbour are 1, 1, 1, 1, 1 and 96,
        // with a mean of 101 / 6 = 16.83 and a standard deviation of 35.40; two deviations over the mean reach 87.6, which only
        // the far point is past, three reach 123.0, which keeps it
        let line = PointCloud::new([0.0, 1.0, 2.0, 3.0, 4.0, 100.0].map(|x| [x, 0.0, 0.0]).to_vec());
        assert_eq!(remove_outliers(&line, 1, 2.0).positions, line.positions[..5]);
        assert_eq!(remove_outliers(&line, 1, 3.0), line);
    }

    #[test]
    fn a_voxel_grid_keeps_one_averaged_point_per_cell() {
        let cloud = cropped(SEED);
        let cell = 0.004;
        let thinned = thin(&cloud, cell);
        let key = |p: &[f64; 3]| p.map(|c| (c / cell).floor() as i64);
        // the cells in the order they are first met, with the sums of their points' positions and colours
        let mut order = Vec::new();
        let mut sums: HashMap<[i64; 3], ([f64; 3], [f64; 3], usize)> = HashMap::new();
        for (p, c) in cloud.positions.iter().zip(cloud.colours.as_ref().unwrap()) {
            let s = sums.entry(key(p)).or_insert_with(|| {
                order.push(key(p));
                ([0.0; 3], [0.0; 3], 0)
            });
            for k in 0..3 {
                s.0[k] += p[k];
                s.1[k] += c[k] as f64;
            }
            s.2 += 1;
        }
        assert_eq!(thinned.len(), order.len(), "one point per cell");
        assert!(thinned.len() < cloud.len() / 2);
        for (j, (q, c)) in thinned.positions.iter().zip(thinned.colours.as_ref().unwrap()).enumerate() {
            assert_eq!(key(q), order[j], "point {j} stands in its cell");
            let (p, col, n) = sums[&order[j]];
            for k in 0..3 {
                assert!((q[k] - p[k] / n as f64).abs() < 1e-12, "point {j} is its cell's average");
                assert_eq!(c[k], (col[k] / n as f64).round() as u8, "and so is its colour");
            }
        }
        // the side's points are still on the cylinder: off it by no more than the noise (five standard deviations, for a cell
        // of one point) and the bulge of the curve across a cell (a chord of 4 mm on a radius of 50 mm bulges 0.04 mm)
        for (q, c) in thinned.positions.iter().zip(thinned.colours.as_ref().unwrap()) {
            if *c == SIDE_RED {
                assert!((q[0].hypot(q[1]) - R).abs() < 5.0 * NOISE + 0.00004, "{q:?}");
            }
        }
    }

    #[test]
    fn normals_point_out_of_the_cylinder() {
        let cloud = cleaned(SEED);
        let with = estimate_normals(&cloud, 12);
        assert_eq!(with.positions, cloud.positions, "the points stay as they were");
        assert_eq!(with.colours, cloud.colours);
        let normals = with.normals.as_ref().expect("normals");
        let (mut on_side, mut close) = (0, 0);
        for (p, n) in with.positions.iter().zip(normals) {
            assert!((n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 1e-9);
            let rho = p[0].hypot(p[1]);
            if (rho - R).abs() > 0.001 {
                continue;
            }
            on_side += 1;
            let out = n[0] * p[0] / rho + n[1] * p[1] / rho;
            assert!(out > 0.0, "every normal on the side points out of it: {n:?} at {p:?}");
            if out > 10f64.to_radians().cos() {
                close += 1;
            }
        }
        assert!(on_side > 5000);
        assert!(close as f64 >= 0.99 * on_side as f64, "{close} of {on_side} within 10 degrees of the cylinder's normal");
    }

    #[test]
    fn a_flat_piece_faces_up_however_its_noise_falls() {
        // 2000 points on a square metre with 1 mm of noise up and down, and the same standing upright, facing along y
        for seed in 1..=8 {
            let mut g = Lcg(seed);
            let lying: Vec<[f64; 3]> = (0..2000).map(|_| [uniform(&mut g), uniform(&mut g), 0.001 * gauss(&mut g)]).collect();
            let normals = estimate_normals(&PointCloud::new(lying.clone()), 12).normals.unwrap();
            assert!(normals.iter().all(|n| n[2] > 0.9), "noise {seed}: the piece lying flat faces up");
            let upright: Vec<[f64; 3]> = lying.iter().map(|p| [p[0], p[2], p[1]]).collect();
            let normals = estimate_normals(&PointCloud::new(upright), 12).normals.unwrap();
            assert!(normals.iter().all(|n| n[1] > 0.9), "noise {seed}: the piece standing upright faces +y");
        }
        // with no noise at all, every normal is +z
        let grid: Vec<[f64; 3]> = (0..400).map(|i| [(i % 20) as f64 * 0.01, (i / 20) as f64 * 0.01, 0.0]).collect();
        let normals = estimate_normals(&PointCloud::new(grid), 12).normals.unwrap();
        assert!(normals.iter().all(|n| n[2] > 1.0 - 1e-12), "the grid faces up");
    }

    #[test]
    fn a_cells_normals_are_averaged_and_ones_that_cancel_keep_the_first() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let cloud = PointCloud {
            positions: vec![[0.25, 0.25, 0.25], [0.75, 0.75, 0.75], [1.25, 0.25, 0.25], [1.75, 0.75, 0.75]],
            colours: Some(vec![[0, 0, 0], [255, 100, 1], [10, 10, 10], [20, 20, 20]]),
            normals: Some(vec![[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]]),
        };
        let thinned = thin(&cloud, 1.0);
        assert_eq!(thinned.positions, vec![[0.5, 0.5, 0.5], [1.5, 0.5, 0.5]]);
        assert_eq!(thinned.colours, Some(vec![[128, 50, 1], [15, 15, 15]]), "the colours averaged and rounded");
        let normals = thinned.normals.unwrap();
        assert!((normals[0][0] - s).abs() < 1e-12 && normals[0][1] == 0.0 && (normals[0][2] - s).abs() < 1e-12, "{:?}", normals[0]);
        assert_eq!(normals[1], [0.0, 1.0, 0.0], "normals that cancel out keep the first");
    }

    /// Points in rings round a cylinder of radius R and height `h`: `around` to a ring at equal angles, `rings` rings at
    /// equal heights from the bottom to the top, their normals pointing out, coloured by their ring.
    fn rings(around: usize, rings: usize, h: f64) -> PointCloud {
        let (mut positions, mut normals, mut colours) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..rings {
            for j in 0..around {
                let a = TAU * j as f64 / around as f64;
                positions.push([R * a.cos(), R * a.sin(), h * i as f64 / (rings - 1) as f64]);
                normals.push([a.cos(), a.sin(), 0.0]);
                colours.push([(i * 10) as u8, 0, 255 - (i * 10) as u8]);
            }
        }
        PointCloud { positions, colours: Some(colours), normals: Some(normals) }
    }

    #[test]
    fn ball_pivoting_covers_a_cylinder_sampled_in_rings_with_every_quad() {
        let (around, count, h) = (64, 21, 0.1);
        let cloud = rings(around, count, h);
        let radius = ball_radius(&cloud);
        // the spacing is the ring's chord, 2 R sin(pi / 64) = 4.907 mm (the rings are 5 mm apart)
        assert!((radius / 0.004907 - BALL_SPACINGS).abs() < 1e-3, "{radius}");
        let mesh = ball_pivot(&cloud, radius);
        let estimated = ball_pivot(&PointCloud { normals: None, ..cloud.clone() }, radius);
        assert_eq!(estimated, mesh, "points without normals get them by themselves, which make the same mesh");
        // every quad between neighbouring rings is a flat rectangle 2 R sin(pi / 64) wide and h / 20 high, cut in two
        // triangles: 64 * 20 * 2 triangles of 2 R h 64 sin(pi / 64) = 0.0314033 square metres in all (2 pi R h is 0.0314159)
        assert_eq!(mesh.faces.len(), 2 * around * (count - 1));
        assert_eq!(mesh.positions, cloud.positions, "every point is used");
        let expected = 2.0 * R * h * around as f64 * (PI / around as f64).sin();
        assert!((expected - 0.0314033).abs() < 1e-7);
        assert!((area(&mesh) - expected).abs() < 1e-9 * expected, "{} for {expected}", area(&mesh));
        // an open cylinder: Euler characteristic 0, its border the two end rings
        assert_eq!(surface(&mesh), (0, 2 * around));
        let colours = cloud.colours.as_ref().unwrap();
        for (f, face) in mesh.faces.iter().enumerate() {
            let ([a, ..], n) = triangle(&mesh, face);
            assert!(n[0] * a[0] + n[1] * a[1] > 0.0, "face {f} faces out");
            // painted the mean of its corners' colours
            let sum = face.iter().fold([0.0; 3], |s, &v| add(s, colours[v as usize].map(f64::from)));
            assert_eq!(mesh.color_of(f).map(|p| p.rgb), Some(sum.map(|s| (s / 3.0).round() as u8)));
        }
    }

    #[test]
    fn the_cleaned_scan_of_a_cylinder_becomes_a_mesh_of_its_area() {
        // The side left runs from the cut 2 mm over the table to the top at 120 mm. Thinning averages each 4 mm cell, so the
        // lowest row of points stands at 2 to 4 mm, about 3 (the cell from 0 to 4 mm holds the side from 2 to 4 mm), and the
        // highest at 116 to 120 mm, about 118: 2 pi R (0.118 - 0.003) = 0.03613 square metres. Within 2 %: the rims zigzag
        // through their rows (rims at 2 and 120 mm would make it 2.6 % more), the triangles cut across the curve (a chord of
        // 4 mm on a radius of 50 mm loses 0.03 %) and the noise left after averaging is small.
        let expected = TAU * R * (0.118 - 0.003);
        assert!((expected - 0.03613).abs() < 1e-5);
        // The same scan with sixteen kinds of noise. Ball pivoting leaves a hole where the noise folds the surface out of the
        // ball's reach: of 200 such scans, 9 % came out with one hole and none with two (with a ball of 2 spacings, 44 %, up
        // to five).
        let mut whole = 0;
        for seed in SEED..SEED + 16 {
            let cloud = estimate_normals(&thin(&cleaned(seed), 0.004), 12);
            let mesh = ball_pivot(&cloud, ball_radius(&cloud));
            let got = area(&mesh);
            assert!((got - expected).abs() < 0.02 * expected, "scan {seed}: {got} for {expected}");
            // one open cylinder, its border the two rims (about 2 pi R / 4 mm = 79 edges each) and a hole or two at most:
            // its Euler characteristic is 0 less the number of holes
            assert_eq!(pieces(&mesh), 1, "scan {seed}");
            let (euler, border) = surface(&mesh);
            assert!((-2..=0).contains(&euler), "scan {seed}: Euler characteristic {euler}");
            assert!(border < 2 * 79 * 2, "scan {seed}: {border} border edges");
            whole += usize::from(euler == 0);
            // it faces out of the cylinder, but for a sliver the noise may turn on its side
            let (mut out, mut all) = (0.0, 0.0);
            for face in &mesh.faces {
                let ([a, ..], n) = triangle(&mesh, face);
                let size = dot(n, n).sqrt();
                all += size;
                if n[0] * a[0] + n[1] * a[1] > 0.0 {
                    out += size;
                }
            }
            assert!(out > 0.999 * all, "scan {seed}: {} of the area faces out", out / all);
        }
        assert!(whole >= 12, "{whole} of 16 scans came out whole");
    }
}
