//! A face's holes joined to its outline, so the face is one outline for ear clipping (see [`bridged`]).

use super::{cross_2d, dominant_axis, in_triangle, newell, signed_area_2d, speck, Cells};
use std::cmp::Ordering;
use std::collections::HashMap;

/// The outline of a face with holes with every hole joined to it (see [`super::triangulate_with_holes`]), and its points
/// flattened (counter-clockwise). Each hole is bridged from its corner furthest along x to a corner that one sees, as
/// Eberly's "Triangulation by Ear Clipping" describes, the hole reaching furthest first; a hole touching the outline as it
/// is so far at a corner is joined there.
pub(super) fn bridged(positions: &[[f64; 3]], outer: &[u32], holes: &[Vec<u32>]) -> (Vec<u32>, Vec<[f64; 2]>) {
    bridged_by(positions, outer, holes, holes.len() >= FAST_FROM)
}

/// Faces with at least this many holes are bridged on a [`Joined`] outline, whose searches look only at the corners and
/// edges near where they look; fewer on a [`Plain`] one, whose searches look at them all (quicker for them). Both make the
/// same outline.
const FAST_FROM: usize = 100;

/// [`bridged`], on a [`Joined`] outline when `fast` (and the points fit [`Cells`]), on a [`Plain`] one when not.
fn bridged_by(positions: &[[f64; 3]], outer: &[u32], holes: &[Vec<u32>], fast: bool) -> (Vec<u32>, Vec<[f64; 2]>) {
    let (ax, ay) = match dominant_axis(newell(positions, outer)) {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    let flat = |v: u32| {
        let p = positions[v as usize];
        [p[ax], p[ay]]
    };
    let area = |r: &[u32]| signed_area_2d(&r.iter().map(|&v| flat(v)).collect::<Vec<_>>());
    // worked with the outline counter-clockwise (x mirrored if it is not) and every hole clockwise
    let mirror = if area(outer) < 0.0 { -1.0 } else { 1.0 };
    let pt = |v: u32| {
        let q = flat(v);
        [q[0] * mirror, q[1]]
    };
    let mut hs: Vec<Vec<u32>> = holes
        .iter()
        .filter(|h| h.len() >= 3)
        .map(|h| {
            let mut h = h.clone();
            if area(&h) * mirror > 0.0 {
                h.reverse();
            }
            h
        })
        .collect();
    let reach = |h: &Vec<u32>| h.iter().map(|&v| pt(v)[0]).fold(f64::MIN, f64::max);
    hs.sort_by(|a, b| reach(b).total_cmp(&reach(a)));
    // the holes through each vertex that two loops share (holes touching each other or the outline at a corner), and the
    // vertices the loops pass more than once
    let mut through: Vec<(u32, usize)> =
        outer.iter().map(|&v| (v, usize::MAX)).chain(hs.iter().enumerate().flat_map(|(i, h)| h.iter().map(move |&v| (v, i)))).collect();
    through.sort_unstable();
    let repeated: Vec<u32> = through.chunk_by(|a, b| a.0 == b.0).filter(|w| w.len() > 1).map(|w| w[0].0).collect();
    through.dedup();
    let touching: HashMap<u32, Vec<usize>> = through
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|w| w.len() > 1)
        .map(|w| (w[0].0, w.iter().filter(|e| e.1 != usize::MAX).map(|e| e.1).collect()))
        .collect();
    let cells = if fast { Cells::new(&outer.iter().chain(hs.iter().flatten()).map(|&v| pt(v)).collect::<Vec<_>>()) } else { None };
    let mut joining = Joining { done: vec![false; hs.len()], fresh: if touching.is_empty() { Vec::new() } else { vec![None] }, next: 0 };
    let mut ring = match cells {
        Some(cells) => {
            let places = outer.len() + hs.iter().map(|h| h.len() + 2).sum::<usize>();
            let mut ring = Joined::new(outer, &pt, &repeated, cells, places);
            if join_all(&mut ring, &mut joining, outer, &hs, &touching, &pt) {
                return ring.parts();
            }
            // crowded: the rest joined on the plain outline, which gives what the cells would have
            let (ring, at) = ring.parts();
            Plain { ring, at }
        }
        None => Plain { ring: outer.to_vec(), at: outer.iter().map(|&v| pt(v)).collect() },
    };
    join_all(&mut ring, &mut joining, outer, &hs, &touching, &pt);
    ring.parts()
}

/// How far [`join_all`] has got: the holes joined, the loops just joined (None: the outline), whose shared corners may hold
/// holes still to join, and the hole to bridge next unless it is joined already.
struct Joining {
    done: Vec<bool>,
    fresh: Vec<Option<usize>>,
    next: usize,
}

/// Joins the holes `hs` (clockwise, the one reaching furthest along x first) to `ring`, the outline `outer` (its points from
/// `pt`), the holes through each vertex two loops share in `touching`, going on from `joining`. False, the holes not yet
/// joined left in `joining`, when the ring is [`Outline::crowded`] first.
fn join_all(
    ring: &mut impl Outline,
    joining: &mut Joining,
    outer: &[u32],
    hs: &[Vec<u32>],
    touching: &HashMap<u32, Vec<usize>>,
    pt: &impl Fn(u32) -> [f64; 2],
) -> bool {
    let Joining { done, fresh, next } = joining;
    loop {
        if ring.crowded() {
            return false;
        }
        // a hole touching the outline as it is so far (a corner both run through) is joined there, with no bridge: bridged
        // elsewhere, the outline would pass that corner once along each loop, and the face's two corners there would overlap
        while let Some(l) = fresh.pop() {
            for &v in l.map_or(outer, |i| hs[i].as_slice()) {
                for &j in touching.get(&v).map_or(&[][..], Vec::as_slice) {
                    if !done[j] && join_at(ring, &hs[j], v, pt) {
                        done[j] = true;
                        fresh.push(Some(j));
                    }
                }
            }
        }
        // then the hole reaching furthest along x of those left, bridged
        while *next < hs.len() && done[*next] {
            *next += 1;
        }
        let Some(h) = hs.get(*next) else { return true };
        done[*next] = true;
        if !touching.is_empty() {
            fresh.push(Some(*next));
        }
        // M: the hole's corner furthest along x
        let mi = (0..h.len()).max_by(|&a, &b| pt(h[a])[0].total_cmp(&pt(h[b])[0])).expect("three corners");
        let p = bridge_end(ring, pt(h[mi]));
        // the hole from M round to M again, between the bridge's two sides
        let walk: Vec<u32> = h[mi..].iter().chain(&h[..mi]).copied().chain([h[mi]]).collect();
        ring.insert(p, &walk, pt);
    }
}

/// The outline as holes join it, as [`join_all`] and its searches ask for it: a ring of places, each a corner of the outline
/// or of a hole (a corner comes again where a bridge leaves it or a hole joins at it), running counter-clockwise.
trait Outline {
    /// A place's point and vertex.
    fn at(&self, k: usize) -> [f64; 2];
    fn vert(&self, k: usize) -> u32;
    /// The places after and before a place.
    fn next(&self, k: usize) -> usize;
    fn prev(&self, k: usize) -> usize;
    /// Whether place `a` comes before or after place `b` along the ring from its first place.
    fn order(&self, a: usize, b: usize) -> Ordering;
    /// The places along the ring from its first.
    fn along(&self) -> impl Iterator<Item = usize> + '_;
    /// The places of the vertex at place `p`.
    fn copies(&self, p: usize) -> impl Iterator<Item = usize> + '_;
    /// The places of `v`, a vertex the loops pass more than once.
    fn shared(&self, v: u32) -> impl Iterator<Item = usize> + '_;
    /// The places, with their points, round triangle `a`, `b`, `c`: every one inside it or on its sides, and maybe more.
    fn corners_near(&self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> impl Iterator<Item = (usize, [f64; 2])> + '_;
    /// The edges (each place's point and the next place's) round triangle `a`, `b`, `c`: every one meeting it, and maybe more.
    fn edges_near(&self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_;
    /// The nearest edge the ray from `m` along +x meets, as where it meets it and the edge's place (of edges meeting it at
    /// the same x, the first along the ring).
    fn ray(&self, m: [f64; 2]) -> Option<(f64, usize)> {
        let mut hit = None;
        for i in self.along() {
            meets(&mut hit, m, i, self.at(i), self.at(self.next(i)), |a, b| self.order(a, b));
        }
        hit
    }
    /// Puts a copy of place `p` and then the corners `walk` (their points from `pt`) just before `p`.
    fn insert(&mut self, p: usize, walk: &[u32], pt: &impl Fn(u32) -> [f64; 2]);
    /// Whether its searches have come to cost more than a [`Plain`] outline's, which then joins the rest.
    fn crowded(&self) -> bool;
    /// The vertices and points along the ring from its first place.
    fn parts(self) -> (Vec<u32>, Vec<[f64; 2]>);
}

/// Takes the edge from `a` to `b` (place `i`) as `hit`, the nearest edge met by the ray from `m` along +x so far, if the ray
/// meets it nearer, or as near and the edge comes first along the ring (`order`).
fn meets(hit: &mut Option<(f64, usize)>, m: [f64; 2], i: usize, a: [f64; 2], b: [f64; 2], order: impl Fn(usize, usize) -> Ordering) {
    if (a[1] - m[1]) * (b[1] - m[1]) > 0.0 || a[1] == b[1] {
        return;
    }
    let x = a[0] + (m[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
    if x >= m[0] && hit.is_none_or(|(bx, bi)| x < bx || (x == bx && order(i, bi) == Ordering::Less)) {
        *hit = Some((x, i));
    }
}

/// Whether `b` lies in the open corner at place `k` (see [`in_cone`]).
fn holds(ring: &impl Outline, k: usize, b: [f64; 2]) -> bool {
    in_cone(ring.at(ring.prev(k)), ring.at(k), ring.at(ring.next(k)), b)
}

/// Joins `hole` (clockwise, its points from `pt`) into the outline at vertex `v`, which both run through: at the place of `v`
/// (the first along the ring) whose corner holds the hole's corner there, the hole is walked from `v` round to `v` again.
/// False, and nothing changed, when no place of `v` holds it.
fn join_at(ring: &mut impl Outline, hole: &[u32], v: u32, pt: &impl Fn(u32) -> [f64; 2]) -> bool {
    let m = hole.len();
    let mut places: Vec<usize> = ring.shared(v).collect();
    places.sort_by(|&a, &b| ring.order(a, b));
    let place = places.into_iter().find_map(|k| {
        let fits = |j: usize| holds(ring, k, pt(hole[(j + 1) % m])) && holds(ring, k, pt(hole[(j + m - 1) % m]));
        (0..m).find(|&j| hole[j] == v && fits(j)).map(|j| (k, j))
    });
    let Some((k, j)) = place else { return false };
    let walk: Vec<u32> = hole[j + 1..].iter().chain(&hole[..j]).copied().collect();
    ring.insert(k, &walk, pt);
    true
}

/// The place a bridge from M (at `m`, a hole's corner furthest along x) goes to: a corner M sees.
fn bridge_end(ring: &impl Outline, m: [f64; 2]) -> usize {
    let dist = |k: usize| (ring.at(k)[0] - m[0]).powi(2) + (ring.at(k)[1] - m[1]).powi(2);
    // the nearest edge of the outline (holes joined so far included) met by a ray from M along +x
    let p = match ring.ray(m) {
        // the ray meets the edge at its end: that corner itself (the triangle M, I, P has no area, and the corners further
        // along the ray would all count as blocking it)
        Some((_, i)) if ring.at(i)[1] == m[1] => i,
        Some((_, i)) if ring.at(ring.next(i))[1] == m[1] => ring.next(i),
        Some((x, i)) => {
            let j = ring.next(i);
            // the end of that edge further along x, unless another corner inside the triangle M, I, P would block the
            // bridge: then the one of those at the smallest angle from the ray
            let p = if ring.at(i)[0] >= ring.at(j)[0] { i } else { j };
            blocking(ring, m, [x, m[1]], p).unwrap_or(p)
        }
        // nothing to the right (a hole touching the outline): the nearest corner
        None => ring.along().min_by(|&a, &b| dist(a).total_cmp(&dist(b))).expect("an outline"),
    };
    // the corner may be on the outline twice (a bridge to an earlier hole left from it): the copy whose corner opens toward
    // M, or the new bridge would cross the old one
    let p = ring.copies(p).filter(|&k| holds(ring, k, m)).min_by(|&a, &b| ring.order(a, b)).unwrap_or(p);
    if clear(ring, m, p) {
        return p;
    }
    // where two edges meet the ray within rounding of each other (a hole a hair from another), the rounded meeting points
    // can pick the wrong one: a bridge that is not clear goes to the nearest corner right of M that is
    let mut right: Vec<usize> = ring.along().filter(|&k| ring.at(k)[0] > m[0]).collect();
    right.sort_by(|&a, &b| dist(a).total_cmp(&dist(b)).then(ring.order(a, b)));
    right.into_iter().find(|&k| clear(ring, m, k)).unwrap_or(p)
}

/// Of the corners inside the triangle M, I, P (at `m`, `i` and place `p`) right of M, other than P's vertex, the one at the
/// smallest angle from the ray: the nearest of those at the same angle, the first along the ring of those at the same place.
fn blocking(ring: &impl Outline, m: [f64; 2], i: [f64; 2], p: usize) -> Option<usize> {
    let pp = ring.at(p);
    let angle = |q: [f64; 2]| ((q[1] - m[1]).abs() / (q[0] - m[0]), (q[0] - m[0]).powi(2) + (q[1] - m[1]).powi(2));
    let inside = |&(k, q): &(usize, [f64; 2])| q[0] > m[0] && ring.vert(k) != ring.vert(p) && in_triangle(q, m, i, pp);
    let first = |a: (usize, [f64; 2]), b: (usize, [f64; 2])| match angle(a.1)
        .partial_cmp(&angle(b.1))
        .unwrap_or(Ordering::Equal)
        .then(ring.order(a.0, b.0))
    {
        Ordering::Greater => b,
        _ => a,
    };
    // a triangle with no area (I at M: the edge met runs through M) holds the whole line through it
    let found = if cross_2d(m, i, pp) == 0.0 {
        ring.along().map(|k| (k, ring.at(k))).filter(inside).reduce(first)
    } else {
        ring.corners_near(m, i, pp).filter(inside).reduce(first)
    };
    found.map(|(k, _)| k)
}

/// Whether a bridge from M (at `m`) to place `p` is clear: it leaves that corner into the face (M lies in the corner, unless
/// the two are one point: a hole touching the outline there through a vertex of its own), and it crosses no edge of the
/// outline and runs through no other corner of it.
fn clear(ring: &impl Outline, m: [f64; 2], p: usize) -> bool {
    let q = ring.at(p);
    if q == m {
        return true;
    }
    if !holds(ring, p, m) {
        return false;
    }
    let (lo, hi) = ([m[0].min(q[0]), m[1].min(q[1])], [m[0].max(q[0]), m[1].max(q[1])]);
    let apart = |x: f64, y: f64| (x > 0.0 && y < 0.0) || (x < 0.0 && y > 0.0);
    let ahead =
        |c: [f64; 2], from: [f64; 2], to: [f64; 2]| (c[0] - from[0]) * (to[0] - from[0]) + (c[1] - from[1]) * (to[1] - from[1]) > 0.0;
    ring.edges_near(m, q, q).all(|(a, b)| {
        // an edge clear of the bridge's box cannot meet it
        if a[0].max(b[0]) < lo[0] || a[0].min(b[0]) > hi[0] || a[1].max(b[1]) < lo[1] || a[1].min(b[1]) > hi[1] {
            return true;
        }
        let (sa, sb) = (cross_2d(m, q, a), cross_2d(m, q, b));
        let on_bridge = sa == 0.0 && a != m && a != q && ahead(a, m, q) && ahead(a, q, m);
        !on_bridge && !(apart(sa, sb) && apart(cross_2d(a, b, m), cross_2d(a, b, q)))
    })
}

/// Whether point `b` lies in the open corner at `a` between its neighbours `prev` and `next`, the outline running
/// counter-clockwise (O'Rourke's InCone).
fn in_cone(prev: [f64; 2], a: [f64; 2], next: [f64; 2], b: [f64; 2]) -> bool {
    let left = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| cross_2d(p, q, r) > 0.0;
    let left_on = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| cross_2d(p, q, r) >= 0.0;
    if left_on(a, next, prev) {
        left(a, b, prev) && left(b, a, next)
    } else {
        !(left_on(a, b, next) && left_on(b, a, prev))
    }
}

/// The outline kept as its vertices and points in order, its places their numbers there: each join makes the lists again
/// and each search looks at every corner or edge, which costs as many steps as the holes times the corners.
struct Plain {
    ring: Vec<u32>,
    at: Vec<[f64; 2]>,
}

impl Outline for Plain {
    fn at(&self, k: usize) -> [f64; 2] {
        self.at[k]
    }

    fn vert(&self, k: usize) -> u32 {
        self.ring[k]
    }

    fn next(&self, k: usize) -> usize {
        if k + 1 == self.ring.len() {
            0
        } else {
            k + 1
        }
    }

    fn prev(&self, k: usize) -> usize {
        if k == 0 {
            self.ring.len() - 1
        } else {
            k - 1
        }
    }

    fn order(&self, a: usize, b: usize) -> Ordering {
        a.cmp(&b)
    }

    fn along(&self) -> impl Iterator<Item = usize> + '_ {
        0..self.ring.len()
    }

    fn copies(&self, p: usize) -> impl Iterator<Item = usize> + '_ {
        self.shared(self.ring[p])
    }

    fn shared(&self, v: u32) -> impl Iterator<Item = usize> + '_ {
        (0..self.ring.len()).filter(move |&k| self.ring[k] == v)
    }

    fn corners_near(&self, _: [f64; 2], _: [f64; 2], _: [f64; 2]) -> impl Iterator<Item = (usize, [f64; 2])> + '_ {
        self.at.iter().copied().enumerate()
    }

    fn edges_near(&self, _: [f64; 2], _: [f64; 2], _: [f64; 2]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
        self.at.iter().copied().zip(self.at.iter().copied().cycle().skip(1))
    }

    fn insert(&mut self, p: usize, walk: &[u32], pt: &impl Fn(u32) -> [f64; 2]) {
        let (v, q) = (self.ring[p], self.at[p]);
        self.ring.splice(p..p, std::iter::once(v).chain(walk.iter().copied()));
        self.at.splice(p..p, std::iter::once(q).chain(walk.iter().map(|&w| pt(w))));
    }

    fn crowded(&self) -> bool {
        false
    }

    fn parts(self) -> (Vec<u32>, Vec<[f64; 2]>) {
        (self.ring, self.at)
    }
}

/// Order numbers lie between 0 (before the first place) and this (after the last).
const TOP: u64 = 1 << 62;

/// The outline as a ring of places linked both ways round, its corners and edges filed in [`Cells`], so a search looks
/// only at those in the cells round where it looks. Places only ever come in just before one already there, a copy of that
/// one first, so the edge from each place to the next keeps its two points, and the cells it is filed under stay right.
struct Joined {
    places: Vec<Place>,
    /// The first place.
    head: usize,
    /// A place of each vertex the loops pass more than once ([`NO_PLACE`] until it has one). Another vertex comes again
    /// only as a copy [`Outline::insert`] makes, which it links to the place it copies.
    first: HashMap<u32, usize>,
    /// Each place is filed under the cell its point lies in (`corners`) and under the cells its edge passes through
    /// (`edges`), its entries in `filed`.
    cells: Cells,
    corners: Lists,
    edges: Lists,
    filed: Vec<Filed>,
    /// The places room is made for, and how many entries the searches have looked at so far (see [`Outline::crowded`]).
    room: usize,
    looked: std::cell::Cell<usize>,
}

/// The entries filed and looked at for each place room is made for, past which the cells cost more than they save: a long
/// bridge is filed under every cell it passes and looked at by each search near it, so a fan of bridges into one corner,
/// as from a column, a diagonal or a circle of holes, costs as many as the holes squared, in memory too, and holes crowded
/// into a few cells of a large outline are looked at by every search. Evenly spread holes take 3 to 6.
const SPEND: usize = 16;

/// A list of entries in [`Joined::filed`] for each cell: where it starts ([`NONE`] for none), and how long it is.
struct Lists {
    first: Vec<u32>,
    count: Vec<u32>,
}

impl Lists {
    fn new(cells: usize) -> Lists {
        Lists { first: vec![NONE; cells], count: vec![0; cells] }
    }

    /// Puts `entry` at the start of `cell`'s list.
    fn file(&mut self, filed: &mut Vec<Filed>, cell: usize, entry: Filed) {
        filed.push(Filed { next: self.first[cell], ..entry });
        self.first[cell] = (filed.len() - 1) as u32;
        self.count[cell] += 1;
    }
}

/// A place in the [`Joined`] ring.
struct Place {
    at: [f64; 2],
    vert: u32,
    /// The places after and before it.
    next: usize,
    prev: usize,
    /// The next place of the same vertex (a loop through each vertex's places).
    same: usize,
    /// A number growing along the ring from its head, which tells which of two places comes first (see [`Joined::number`]).
    order: u64,
}

/// No place yet (see [`Joined::first`]).
const NO_PLACE: usize = usize::MAX;

/// An entry in a cell's list of corners or edges: the place, its point and the next place's (its edge's ends, which never
/// change; a corner's point twice), kept here to be read with it, and where the list goes on.
struct Filed {
    place: u32,
    next: u32,
    from: [f64; 2],
    to: [f64; 2],
}

/// The end of a list in [`Joined::filed`].
const NONE: u32 = u32::MAX;

impl Joined {
    /// The outline `outer` (its points from `pt`; the vertices the loops pass more than once `repeated`) in `cells`, room
    /// made for `places` places.
    fn new(outer: &[u32], pt: &impl Fn(u32) -> [f64; 2], repeated: &[u32], cells: Cells, places: usize) -> Joined {
        let size = cells.cols * cells.rows;
        let mut ring = Joined {
            places: Vec::with_capacity(places),
            head: 0,
            first: repeated.iter().map(|&v| (v, NO_PLACE)).collect(),
            cells,
            corners: Lists::new(size),
            edges: Lists::new(size),
            filed: Vec::new(),
            room: places,
            looked: std::cell::Cell::new(0),
        };
        let n = outer.len();
        for (k, &v) in outer.iter().enumerate() {
            ring.add(v, pt(v), None);
            let place = &mut ring.places[k];
            (place.next, place.prev, place.order) = ((k + 1) % n, (k + n - 1) % n, (k as u64 + 1) * (TOP / (n as u64 + 1)));
        }
        for k in 0..n {
            ring.file_edge(k);
        }
        ring
    }

    /// A new place of vertex `v` at `p` (a copy of place `like`, if given), not yet linked in, its corner filed.
    fn add(&mut self, v: u32, p: [f64; 2], like: Option<usize>) -> usize {
        let k = self.places.len();
        let mut same = k;
        if let Some(l) = like {
            same = std::mem::replace(&mut self.places[l].same, k);
        } else if let Some(f) = self.first.get_mut(&v) {
            if *f == NO_PLACE {
                *f = k;
            } else {
                same = std::mem::replace(&mut self.places[*f].same, k);
            }
        }
        self.places.push(Place { at: p, vert: v, next: k, prev: k, same, order: 0 });
        let cell = self.cells.row(p[1]) * self.cells.cols + self.cells.col(p[0]);
        self.corners.file(&mut self.filed, cell, Filed { place: k as u32, next: NONE, from: p, to: p });
        k
    }

    /// Files place `k`'s edge (to the place after it) under the cells it passes through: a short edge, or one along a row
    /// or a column, under every cell of its box, a long one row by row (see [`Cells::spans`]: a search's cells reach a cell
    /// more each way, so no more are needed here).
    fn file_edge(&mut self, k: usize) {
        let c = &self.cells;
        let (a, b) = (self.places[k].at, self.places[self.places[k].next].at);
        let grow = c.loose;
        let (c0, c1) = (c.col(a[0].min(b[0]) - grow), c.col(a[0].max(b[0]) + grow));
        let (r0, r1) = (c.row(a[1].min(b[1]) - grow), c.row(a[1].max(b[1]) + grow));
        let spans: Box<dyn Iterator<Item = (usize, usize, usize)>> = if r0 == r1 || c0 == c1 || (r1 - r0 + 1) * (c1 - c0 + 1) <= 4 {
            Box::new((r0..=r1).map(|row| (row, c0, c1)))
        } else {
            Box::new(c.spans(a, b, b, 0))
        };
        for (row, from, to) in spans {
            for cell in row * c.cols + from..=row * c.cols + to {
                self.edges.file(&mut self.filed, cell, Filed { place: k as u32, next: NONE, from: a, to: b });
            }
        }
    }

    /// Links the new place `k` in just before place `p`, and numbers it.
    fn link(&mut self, k: usize, p: usize) {
        let a = self.places[p].prev;
        (self.places[a].next, self.places[k].prev, self.places[k].next, self.places[p].prev) = (k, a, p, k);
        if self.head == p {
            self.head = k;
        }
        self.number(k);
    }

    /// Gives the place `k`, just linked in, an order number between those of the places either side of it. When there is
    /// none between them, the places round it are numbered again, as few as will do (Bender and others' order maintenance,
    /// 2002): the smallest range of 2^i numbers round the one before it that holds at most 1.5^i places, spread evenly over
    /// it. A place costs about as many renumberings as the logarithm of how many there are.
    fn number(&mut self, k: usize) {
        let ps = &mut self.places;
        let below = if k == self.head { 0 } else { ps[ps[k].prev].order };
        let above = if ps[k].next == self.head { TOP } else { ps[ps[k].next].order };
        if above - below >= 2 {
            ps[k].order = below + (above - below) / 2;
            return;
        }
        // the places in the range, from `first` to `last`, `count` of them besides k
        let (mut first, mut last, mut count) = (k, k, 0u64);
        for i in 1..=62 {
            let lo = below & !((1u64 << i) - 1);
            let hi = lo + (1u64 << i);
            while first != self.head && ps[ps[first].prev].order >= lo {
                first = ps[first].prev;
                count += 1;
            }
            while ps[last].next != self.head && ps[ps[last].next].order < hi {
                last = ps[last].next;
                count += 1;
            }
            if (count + 1) as f64 <= 1.5f64.powi(i) || i == 62 {
                let step = (1u64 << i) / (count + 2);
                let (mut at, mut number) = (first, lo);
                loop {
                    number += step;
                    ps[at].order = number;
                    if at == last {
                        return;
                    }
                    at = ps[at].next;
                }
            }
        }
    }

    /// The entries in the list (of `lists`: corners or edges) from `cell`.
    fn filed<'a>(&'a self, lists: &Lists, cell: usize) -> impl Iterator<Item = &'a Filed> + 'a {
        std::iter::successors(Some(lists.first[cell]).filter(|&e| e != NONE).map(|e| &self.filed[e as usize]), |f| {
            Some(f.next).filter(|&e| e != NONE).map(|e| &self.filed[e as usize])
        })
    }

    /// The entries in `lists` (corners or edges) in the cells round triangle `a`, `b`, `c` (see [`Cells::spans`], a cell
    /// more each way; an edge may come more than once) as each place, its point and the next place's; or every place, along
    /// the ring, when the triangle is a speck or those cells hold more entries than there are places (an edge is filed
    /// under every cell it passes: a long bridge among many reaching one corner, as from a column of holes against a long
    /// side, passes cells that hold all the others).
    fn near<'a>(
        &'a self,
        lists: &'a Lists,
        a: [f64; 2],
        b: [f64; 2],
        c: [f64; 2],
    ) -> Box<dyn Iterator<Item = (usize, [f64; 2], [f64; 2])> + 'a> {
        let cols = self.cells.cols;
        let cells = move |(row, from, to): (usize, usize, usize)| row * cols + from..=row * cols + to;
        let filed = if speck(a, b, c) {
            usize::MAX
        } else {
            self.cells.spans(a, b, c, 1).flat_map(cells).map(|cell| lists.count[cell] as usize).sum()
        };
        self.looked.set(self.looked.get() + filed.min(self.places.len()));
        if filed > self.places.len() {
            return Box::new(self.along().map(|k| (k, self.places[k].at, self.places[self.places[k].next].at)));
        }
        Box::new(
            self.cells.spans(a, b, c, 1).flat_map(cells).flat_map(|cell| self.filed(lists, cell).map(|f| (f.place as usize, f.from, f.to))),
        )
    }
}

impl Outline for Joined {
    fn at(&self, k: usize) -> [f64; 2] {
        self.places[k].at
    }

    fn vert(&self, k: usize) -> u32 {
        self.places[k].vert
    }

    fn next(&self, k: usize) -> usize {
        self.places[k].next
    }

    fn prev(&self, k: usize) -> usize {
        self.places[k].prev
    }

    fn order(&self, a: usize, b: usize) -> Ordering {
        self.places[a].order.cmp(&self.places[b].order)
    }

    fn along(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(self.head), |&k| Some(self.places[k].next).filter(|&n| n != self.head))
    }

    fn copies(&self, p: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(p), move |&k| Some(self.places[k].same).filter(|&s| s != p))
    }

    fn shared(&self, v: u32) -> impl Iterator<Item = usize> + '_ {
        self.first.get(&v).filter(|&&f| f != NO_PLACE).into_iter().flat_map(|&f| self.copies(f))
    }

    fn corners_near(&self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> impl Iterator<Item = (usize, [f64; 2])> + '_ {
        self.near(&self.corners, a, b, c).map(|(k, p, _)| (k, p))
    }

    fn edges_near(&self, a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
        self.near(&self.edges, a, b, c).map(|(_, p, q)| (p, q))
    }

    fn ray(&self, m: [f64; 2]) -> Option<(f64, usize)> {
        // along the ray's row from M: an edge meeting the ray at x is filed under the cell x lies in, so the cells past the
        // nearest meeting point's can hold none nearer
        let c = &self.cells;
        let row = c.row(m[1]) * c.cols;
        let mut hit = None;
        for col in c.col(m[0])..c.cols {
            self.looked.set(self.looked.get() + self.edges.count[row + col] as usize);
            for f in self.filed(&self.edges, row + col) {
                meets(&mut hit, m, f.place as usize, f.from, f.to, |a, b| self.order(a, b));
            }
            if hit.is_some_and(|(x, _)| col >= c.col(x)) {
                break;
            }
        }
        hit
    }

    fn insert(&mut self, p: usize, walk: &[u32], pt: &impl Fn(u32) -> [f64; 2]) {
        let copy = self.add(self.places[p].vert, self.places[p].at, Some(p));
        self.link(copy, p);
        let mut last = copy;
        for (i, &v) in walk.iter().enumerate() {
            // a walk ending at its first corner again (a bridge's, at M) ends at a copy of it
            let again = (i > 0 && i + 1 == walk.len() && v == walk[0]).then_some(copy + 1);
            let k = self.add(v, pt(v), again);
            self.link(k, p);
            self.file_edge(last);
            last = k;
        }
        self.file_edge(last);
    }

    fn crowded(&self) -> bool {
        self.filed.len() + self.looked.get() > SPEND * self.room
    }

    fn parts(self) -> (Vec<u32>, Vec<[f64; 2]>) {
        self.along().map(|k| (self.places[k].vert, self.places[k].at)).unzip()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triangulate::tests::{star, Rng};
    use crate::triangulate::triangulate_with_holes;

    /// [`bridged`] as it was before the outline was kept in cells, word for word but for the names: what it must match.
    fn old_bridged(positions: &[[f64; 3]], outer: &[u32], holes: &[Vec<u32>]) -> (Vec<u32>, Vec<[f64; 2]>) {
        let (ax, ay) = match dominant_axis(newell(positions, outer)) {
            0 => (1, 2),
            1 => (2, 0),
            _ => (0, 1),
        };
        let flat = |v: u32| {
            let p = positions[v as usize];
            [p[ax], p[ay]]
        };
        let area = |r: &[u32]| signed_area_2d(&r.iter().map(|&v| flat(v)).collect::<Vec<_>>());
        // worked with the outline counter-clockwise (x mirrored if it is not) and every hole clockwise
        let mirror = if area(outer) < 0.0 { -1.0 } else { 1.0 };
        let pt = |v: u32| {
            let q = flat(v);
            [q[0] * mirror, q[1]]
        };
        // the outline as it grows, and its points
        let mut ring: Vec<u32> = outer.to_vec();
        let mut at: Vec<[f64; 2]> = ring.iter().map(|&v| pt(v)).collect();
        let mut hs: Vec<Vec<u32>> = holes
            .iter()
            .filter(|h| h.len() >= 3)
            .map(|h| {
                let mut h = h.clone();
                if area(&h) * mirror > 0.0 {
                    h.reverse();
                }
                h
            })
            .collect();
        let reach = |h: &Vec<u32>| h.iter().map(|&v| pt(v)[0]).fold(f64::MIN, f64::max);
        hs.sort_by(|a, b| reach(b).total_cmp(&reach(a)));
        // the holes through each vertex that two loops share (holes touching each other or the outline at a corner)
        let mut through: Vec<(u32, usize)> =
            outer.iter().map(|&v| (v, usize::MAX)).chain(hs.iter().enumerate().flat_map(|(i, h)| h.iter().map(move |&v| (v, i)))).collect();
        through.sort_unstable();
        through.dedup();
        let touching: std::collections::HashMap<u32, Vec<usize>> = through
            .chunk_by(|a, b| a.0 == b.0)
            .filter(|w| w.len() > 1)
            .map(|w| (w[0].0, w.iter().filter(|e| e.1 != usize::MAX).map(|e| e.1).collect()))
            .collect();
        let mut done = vec![false; hs.len()];
        // the loops just joined (None: the outline), whose shared corners may hold holes still to join
        let mut fresh: Vec<Option<usize>> = if touching.is_empty() { Vec::new() } else { vec![None] };
        let mut next = 0;
        loop {
            // a hole touching the outline as it is so far (a corner both run through) is joined there, with no bridge: bridged
            // elsewhere, the outline would pass that corner once along each loop, and the face's two corners there would overlap
            while let Some(l) = fresh.pop() {
                for &v in l.map_or(outer, |i| hs[i].as_slice()) {
                    for &j in touching.get(&v).map_or(&[][..], Vec::as_slice) {
                        if !done[j] && old_join_at(&mut ring, &mut at, &hs[j], v, &pt) {
                            done[j] = true;
                            fresh.push(Some(j));
                        }
                    }
                }
            }
            // then the hole reaching furthest along x of those left, bridged
            while next < hs.len() && done[next] {
                next += 1;
            }
            let Some(h) = hs.get(next) else { break };
            done[next] = true;
            if !touching.is_empty() {
                fresh.push(Some(next));
            }
            // M: the hole's corner furthest along x
            let mi = (0..h.len()).max_by(|&a, &b| pt(h[a])[0].total_cmp(&pt(h[b])[0])).expect("three corners");
            let m = pt(h[mi]);
            let n = ring.len();
            // the nearest edge of the outline (holes joined so far included) met by a ray from M along +x
            let mut hit: Option<(f64, usize)> = None;
            for (i, (&a, &b)) in at.iter().zip(at.iter().cycle().skip(1)).enumerate() {
                if (a[1] - m[1]) * (b[1] - m[1]) > 0.0 || a[1] == b[1] {
                    continue;
                }
                let x = a[0] + (m[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                if x >= m[0] && hit.is_none_or(|(bx, _)| x < bx) {
                    hit = Some((x, i));
                }
            }
            let pi = match hit {
                // the ray meets the edge at its end: that corner itself (the triangle M, I, P has no area, and the corners
                // further along the ray would all count as blocking it)
                Some((_, i)) if at[i][1] == m[1] => i,
                Some((_, i)) if at[(i + 1) % n][1] == m[1] => (i + 1) % n,
                Some((x, i)) => {
                    let j = (i + 1) % n;
                    // the end of that edge further along x, unless another corner inside the triangle M, I, P would block the
                    // bridge: then the one of those at the smallest angle from the ray
                    let p = if at[i][0] >= at[j][0] { i } else { j };
                    let (pp, ip) = (at[p], [x, m[1]]);
                    let blocking = (0..n)
                        .filter(|&k| k != p && ring[k] != ring[p] && at[k][0] > m[0] && in_triangle(at[k], m, ip, pp))
                        .min_by(|&a, &b| {
                            let ang = |k: usize| {
                                let q = at[k];
                                ((q[1] - m[1]).abs() / (q[0] - m[0]), (q[0] - m[0]).powi(2) + (q[1] - m[1]).powi(2))
                            };
                            ang(a).partial_cmp(&ang(b)).unwrap_or(std::cmp::Ordering::Equal)
                        });
                    blocking.unwrap_or(p)
                }
                // nothing to the right (a hole touching the outline): the nearest corner
                None => (0..n)
                    .min_by(|&a, &b| {
                        let d = |k: usize| (at[k][0] - m[0]).powi(2) + (at[k][1] - m[1]).powi(2);
                        d(a).total_cmp(&d(b))
                    })
                    .expect("an outline"),
            };
            // the corner may be on the outline twice (a bridge to an earlier hole left from it): the copy whose corner opens
            // toward M, or the new bridge would cross the old one
            let pi = {
                let v = ring[pi];
                let copies: Vec<usize> = (0..n).filter(|&k| ring[k] == v).collect();
                copies.iter().copied().find(|&k| in_cone(at[(k + n - 1) % n], at[k], at[(k + 1) % n], m)).unwrap_or(pi)
            };
            // where two edges meet the ray within rounding of each other (a hole a hair from another), the rounded meeting points
            // can pick the wrong one: a bridge that is not clear goes to the nearest corner right of M that is
            let pi = if old_clear(&at, m, pi) {
                pi
            } else {
                let d = |k: usize| (at[k][0] - m[0]).powi(2) + (at[k][1] - m[1]).powi(2);
                let mut right: Vec<usize> = (0..n).filter(|&k| at[k][0] > m[0]).collect();
                right.sort_by(|&a, &b| d(a).total_cmp(&d(b)).then(a.cmp(&b)));
                right.into_iter().find(|&k| old_clear(&at, m, k)).unwrap_or(pi)
            };
            // the hole from M round to M again, between the bridge's two sides
            let walk: Vec<u32> = h[mi..].iter().chain(&h[..mi]).copied().chain([h[mi]]).collect();
            let mut joined = Vec::with_capacity(n + walk.len());
            joined.extend_from_slice(&ring[..=pi]);
            joined.extend_from_slice(&walk);
            joined.extend_from_slice(&ring[pi..]);
            let mut joined_at = Vec::with_capacity(joined.len());
            joined_at.extend_from_slice(&at[..=pi]);
            joined_at.extend(walk.iter().map(|&v| pt(v)));
            joined_at.extend_from_slice(&at[pi..]);
            (ring, at) = (joined, joined_at);
        }
        (ring, at)
    }

    /// `join_at` as it was.
    fn old_join_at(ring: &mut Vec<u32>, at: &mut Vec<[f64; 2]>, hole: &[u32], v: u32, pt: &impl Fn(u32) -> [f64; 2]) -> bool {
        let (n, m) = (ring.len(), hole.len());
        let place = (0..n).filter(|&k| ring[k] == v).find_map(|k| {
            let (prev, here, next) = (at[(k + n - 1) % n], at[k], at[(k + 1) % n]);
            let holds = |j: usize| in_cone(prev, here, next, pt(hole[(j + 1) % m])) && in_cone(prev, here, next, pt(hole[(j + m - 1) % m]));
            (0..m).find(|&j| hole[j] == v && holds(j)).map(|j| (k, j))
        });
        let Some((k, j)) = place else { return false };
        let walk: Vec<u32> = hole[j + 1..].iter().chain(&hole[..j]).copied().chain([v]).collect();
        at.splice(k + 1..k + 1, walk.iter().map(|&w| pt(w)));
        ring.splice(k + 1..k + 1, walk);
        true
    }

    /// `clear` as it was.
    fn old_clear(at: &[[f64; 2]], m: [f64; 2], p: usize) -> bool {
        let n = at.len();
        let q = at[p];
        if q == m {
            return true;
        }
        if !in_cone(at[(p + n - 1) % n], q, at[(p + 1) % n], m) {
            return false;
        }
        let (lo, hi) = ([m[0].min(q[0]), m[1].min(q[1])], [m[0].max(q[0]), m[1].max(q[1])]);
        let apart = |x: f64, y: f64| (x > 0.0 && y < 0.0) || (x < 0.0 && y > 0.0);
        let ahead =
            |c: [f64; 2], from: [f64; 2], to: [f64; 2]| (c[0] - from[0]) * (to[0] - from[0]) + (c[1] - from[1]) * (to[1] - from[1]) > 0.0;
        at.iter().zip(at.iter().cycle().skip(1)).all(|(&a, &b)| {
            // an edge clear of the bridge's box cannot meet it
            if a[0].max(b[0]) < lo[0] || a[0].min(b[0]) > hi[0] || a[1].max(b[1]) < lo[1] || a[1].min(b[1]) > hi[1] {
                return true;
            }
            let (sa, sb) = (cross_2d(m, q, a), cross_2d(m, q, b));
            let on_bridge = sa == 0.0 && a != m && a != q && ahead(a, m, q) && ahead(a, q, m);
            !on_bridge && !(apart(sa, sb) && apart(cross_2d(a, b, m), cross_2d(a, b, q)))
        })
    }

    /// A face: its corners in space, its outline and its holes.
    type Face = (Vec<[f64; 3]>, Vec<u32>, Vec<Vec<u32>>);

    /// The vertex at `p`: the one already there, or a new one.
    fn vertex(flat: &mut Vec<[f64; 2]>, index: &mut HashMap<[u64; 2], u32>, p: [f64; 2]) -> u32 {
        *index.entry(p.map(f64::to_bits)).or_insert_with(|| {
            flat.push(p);
            flat.len() as u32 - 1
        })
    }

    /// A plate of `cols` x `rows` cells 8 x 8, a hole in most cells, every corner on a 1/256 grid (so areas add up exactly):
    /// holes round, jagged, or touching their cell's sides and corners at the points between them, where the hole in the
    /// next cell or the outline may touch it too (sharing the vertex there). A hole lies inside its cell but for those
    /// points, so holes meet only there; and no touch closes a chain of loops touching (a hole touching the outline twice, or
    /// two holes touching at two points, would cut the plate in pieces held together at points, which no face is). The
    /// outline runs counter-clockwise through the plate's corners, every point a hole touches it at and some more points on
    /// its sides (corners in a row); the holes run clockwise, in a random order, each from a random corner. Returns the
    /// corners and the loops.
    fn perforated(rng: &mut Rng, cols: usize, rows: usize) -> (Vec<[f64; 2]>, Vec<u32>, Vec<Vec<u32>>) {
        const SIZE: f64 = 8.0;
        let tau = std::f64::consts::TAU;
        let grid = |v: f64| (v * 256.0).round() / 256.0;
        let (mut flat, mut index) = (Vec::new(), HashMap::new());
        let mut holes: Vec<Vec<u32>> = Vec::new();
        let (w, h, half) = (cols as f64 * SIZE, rows as f64 * SIZE, SIZE / 2.0);
        // the loops and the points they touch at, joined as they touch: 0 the outline, which every point on the plate's
        // side touches
        let mut joined: Vec<usize> = vec![0];
        let mut points: HashMap<[u64; 2], usize> = HashMap::new();
        fn root(joined: &mut [usize], mut k: usize) -> usize {
            while joined[k] != k {
                joined[k] = joined[joined[k]];
                k = joined[k];
            }
            k
        }
        for j in 0..rows {
            for i in 0..cols {
                if rng.below(8) == 0 {
                    continue;
                }
                let c = [(i as f64 + 0.5) * SIZE, (j as f64 + 0.5) * SIZE];
                let kind = rng.below(3);
                let hole = joined.len();
                joined.push(hole);
                let corners: Vec<[f64; 2]> = if kind == 0 {
                    let (n, r, turn) = (8 + 4 * rng.below(5), SIZE / 2.0 * (0.3 + 0.6 * rng.unit()), rng.unit());
                    (0..n)
                        .map(|k| {
                            let a = (k as f64 + turn) / n as f64 * tau;
                            [grid(c[0] + r * a.cos()), grid(c[1] + r * a.sin())]
                        })
                        .collect()
                } else {
                    // in each eighth of a turn one or two corners inside the cell, and (touching) maybe the point of the
                    // cell's side or corner where it starts
                    let rim = [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [-1.0, 1.0], [-1.0, 0.0], [-1.0, -1.0], [0.0, -1.0], [1.0, -1.0]];
                    let mut out = Vec::new();
                    for (k, d) in rim.iter().enumerate() {
                        if kind == 2 && rng.below(5) < 2 {
                            let p = [c[0] + d[0] * half, c[1] + d[1] * half];
                            let point = *points.entry(p.map(f64::to_bits)).or_insert_with(|| {
                                joined.push(if p[0] == 0.0 || p[0] == w || p[1] == 0.0 || p[1] == h { 0 } else { joined.len() });
                                joined.len() - 1
                            });
                            let (a, b) = (root(&mut joined, point), root(&mut joined, hole));
                            if a != b {
                                joined[a] = b;
                                out.push(p);
                            }
                        }
                        let n = 1 + rng.below(2);
                        for q in 0..n {
                            let a = (k as f64 + (q as f64 + 0.1 + 0.8 * rng.unit()) / n as f64) * tau / 8.0;
                            let r = SIZE / 2.0 / a.cos().abs().max(a.sin().abs()) * (0.3 + 0.55 * rng.unit());
                            out.push([grid(c[0] + r * a.cos()), grid(c[1] + r * a.sin())]);
                        }
                    }
                    out
                };
                let mut ring: Vec<u32> = corners.iter().rev().map(|&p| vertex(&mut flat, &mut index, p)).collect();
                let start = rng.below(ring.len());
                ring.rotate_left(start);
                holes.push(ring);
            }
        }
        let sides = (0..2 * cols)
            .map(|k| [k as f64 * half, 0.0])
            .chain((0..2 * rows).map(|k| [w, k as f64 * half]))
            .chain((0..2 * cols).map(|k| [w - k as f64 * half, h]))
            .chain((0..2 * rows).map(|k| [0.0, h - k as f64 * half]));
        let mut outer = Vec::new();
        for p in sides {
            let corner = (p[0] == 0.0 || p[0] == w) && (p[1] == 0.0 || p[1] == h);
            if corner || index.contains_key(&p.map(f64::to_bits)) || rng.below(5) == 0 {
                outer.push(vertex(&mut flat, &mut index, p));
            }
        }
        let start = rng.below(outer.len());
        outer.rotate_left(start);
        for k in (1..holes.len()).rev() {
            holes.swap(k, rng.below(k + 1));
        }
        (flat, outer, holes)
    }

    /// Where a face is laid: on the ground, upright (in XZ) and sloping (z = x), all exactly.
    const PLACES: [fn([f64; 2]) -> [f64; 3]; 3] = [|[x, y]| [x, y, 0.0], |[x, y]| [x, 0.0, y], |[x, y]| [x, y, x]];

    /// The face with corners `flat` laid by `place`, turned over (every loop the other way round) if `over`.
    fn laid(flat: &[[f64; 2]], outer: &[u32], holes: &[Vec<u32>], over: bool, place: fn([f64; 2]) -> [f64; 3]) -> Face {
        let turn = |r: &[u32]| if over { r.iter().rev().copied().collect() } else { r.to_vec() };
        (flat.iter().map(|&p| place(p)).collect(), turn(outer), holes.iter().map(|h| turn(h)).collect())
    }

    /// A plate `cols` x `rows` units with a hole of `sides` corners (4: a square, lying square) in each unit, every hole in
    /// line with the ones beside it, so rays from one meet the next one's corners and edges exactly.
    fn in_line(cols: usize, rows: usize, sides: usize) -> Face {
        let (w, h) = (cols as f64, rows as f64);
        let mut positions = vec![[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
        let turn = if sides == 4 { std::f64::consts::FRAC_PI_4 } else { 0.0 };
        let mut holes = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                let from = positions.len() as u32;
                positions.extend((0..sides).rev().map(|k| {
                    let a = turn + k as f64 / sides as f64 * std::f64::consts::TAU;
                    [i as f64 + 0.5 + 0.25 * a.cos(), j as f64 + 0.5 + 0.25 * a.sin(), 0.0]
                }));
                holes.push((from..positions.len() as u32).collect());
            }
        }
        (positions, vec![0, 1, 2, 3], holes)
    }

    #[test]
    fn holes_are_bridged_as_they_were_with_or_without_cells() {
        let mut rng = Rng(0x0DAE_0104);
        let mut faces: Vec<Face> = Vec::new();
        for case in 0..120 {
            let (cols, rows) = (1 + rng.below(8), 1 + rng.below(8));
            let (flat, outer, holes) = perforated(&mut rng, cols, rows);
            // also at a scale where rounding blurs which side of a line a corner lies, far from the origin, and tiny
            let (k, off) = [(1.0, 0.0), (37.3, 0.0), (1.0, 3.0e6), (1e-9, 0.0)][case % 4];
            let moved: Vec<[f64; 2]> = flat.iter().map(|p| [p[0] * k + off, p[1] * k - off]).collect();
            faces.push(laid(&moved, &outer, &holes, rng.below(2) == 0, PLACES[rng.below(3)]));
        }
        for (cols, rows) in [(1, 1), (3, 2), (7, 5), (12, 9)] {
            faces.push(in_line(cols, rows, 24));
            faces.push(in_line(cols, rows, 4));
        }
        // fans of bridges into one corner, which the cells hand to the plain search part way
        faces.push(in_line(1, 300, 8));
        faces.push(in_line(2, 150, 8));
        // loops that make no proper face: holes overlapping each other, crossing the outline or outside it
        for _ in 0..60 {
            let n = 5 + rng.below(40);
            let mut positions: Vec<[f64; 3]> = star(&mut rng, n, 0.5).into_iter().map(|p| [p[0], p[1], 0.0]).collect();
            let outer: Vec<u32> = (0..positions.len() as u32).collect();
            let mut holes = Vec::new();
            for _ in 0..1 + rng.below(12) {
                let (c, r) = ([rng.unit() * 2.4 - 1.2, rng.unit() * 2.4 - 1.2], 0.05 + 0.4 * rng.unit());
                let from = positions.len() as u32;
                let n = 3 + rng.below(12);
                positions.extend(star(&mut rng, n, 0.6).into_iter().rev().map(|p| [c[0] + r * p[0], c[1] + r * p[1], 0.0]));
                holes.push((from..positions.len() as u32).collect());
            }
            faces.push((positions, outer, holes));
        }
        // corners that are not numbers or infinitely far (on every axis, so on the plane the face is worked on too), and a
        // face far below the smallest size the cells take: every corner looked at
        let unfit = faces.len();
        let (mut positions, outer, holes) = faces[0].clone();
        positions[holes[0][1] as usize] = [f64::NAN; 3];
        faces.push((positions, outer, holes));
        let (mut positions, outer, holes) = faces[1].clone();
        positions[holes[0][0] as usize] = [f64::INFINITY; 3];
        faces.push((positions, outer, holes));
        let (positions, outer, holes) = faces[2].clone();
        faces.push((positions.iter().map(|p| p.map(|v| v * 1e-120)).collect(), outer, holes));
        // a hole whose corner lies the smallest step right of another's tip, a hair below its level
        faces.push((
            [[0.0, -2.0], [6.0, -2.0], [6.0, 2.0], [0.0, 2.0], [3.0, 0.0], [2.0, -0.5], [1.0, 0.0], [2.0, 0.5]]
                .into_iter()
                .chain([[3.0000000000000004, -1e-20], [3.2, 1.5], [5.0, 0.25]])
                .map(|[x, y]| [x, y, 0.0])
                .collect(),
            vec![0, 1, 2, 3],
            vec![vec![4, 5, 6, 7], vec![8, 9, 10]],
        ));
        let bits = |p: &[[f64; 2]]| p.iter().map(|q| q.map(f64::to_bits)).collect::<Vec<_>>();
        for (n, (positions, outer, holes)) in faces.iter().enumerate() {
            let (old_ring, old_pts) = old_bridged(positions, outer, holes);
            if (unfit..unfit + 2).contains(&n) {
                assert!(old_pts.iter().flatten().any(|v| !v.is_finite()), "face {n} has a corner that is not a finite number");
            }
            for fast in [false, true] {
                let (ring, pts) = bridged_by(positions, outer, holes, fast);
                assert_eq!(ring, old_ring, "face {n}, in cells {fast}");
                assert_eq!(bits(&pts), bits(&old_pts), "face {n}, in cells {fast}");
            }
        }
    }

    /// Twice the area of a loop of `flat`'s corners, exactly for corners on a 1/256 grid.
    fn area2(flat: &[[f64; 2]], r: &[u32]) -> f64 {
        (0..r.len())
            .map(|i| {
                let (a, b) = (flat[r[i] as usize], flat[r[(i + 1) % r.len()] as usize]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum()
    }

    /// Whether `p` lies inside the loop `r` of `flat`'s corners (it winds round `p`).
    fn inside(flat: &[[f64; 2]], r: &[u32], p: [f64; 2]) -> bool {
        let mut winding = 0;
        for i in 0..r.len() {
            let (a, b) = (flat[r[i] as usize], flat[r[(i + 1) % r.len()] as usize]);
            if a[1] <= p[1] && b[1] > p[1] && cross_2d(a, b, p) > 0.0 {
                winding += 1;
            } else if a[1] > p[1] && b[1] <= p[1] && cross_2d(a, b, p) < 0.0 {
                winding -= 1;
            }
        }
        winding != 0
    }

    #[test]
    fn perforated_plates_split_into_triangles_covering_the_plate_but_its_holes() {
        let mut rng = Rng(0x0104_0DAE);
        let mut many = 0;
        for case in 0..250 {
            // some with enough holes to be bridged on cells: a large plate, or a column (bridges fanning into one corner)
            let (cols, rows) = match case % 10 {
                0 => (12 + rng.below(6), 12 + rng.below(6)),
                5 => (1, 130 + rng.below(30)),
                _ => (1 + rng.below(8), 1 + rng.below(8)),
            };
            let (flat, outer, holes) = perforated(&mut rng, cols, rows);
            if holes.len() >= FAST_FROM {
                many += 1;
            }
            let (over, k) = (rng.below(2) == 0, rng.below(3));
            let (positions, outer, holes) = laid(&flat, &outer, &holes, over, PLACES[k]);
            let how = format!("case {case}: {cols} x {rows}, {} holes, turned over {over}, place {k}", holes.len());
            let tris = triangulate_with_holes(&positions, &outer, &holes);
            // the triangles' area is the plate's less its holes', exactly
            let want = area2(&flat, &outer) + holes.iter().map(|h| area2(&flat, h)).sum::<f64>();
            assert_eq!(tris.iter().map(|t| area2(&flat, t)).sum::<f64>(), want, "{how}");
            // every triangle turns the plate's way
            let way = area2(&flat, &outer).signum();
            for t in &tris {
                assert!(cross_2d(flat[t[0] as usize], flat[t[1] as usize], flat[t[2] as usize]) * way > 0.0, "{how}: {t:?}");
            }
            // each edge of the outline and the holes is a side of one triangle running its way, and every other side is
            // shared by two triangles running opposite ways: with every triangle turning one way, they cover the plate once
            // and the holes not at all
            let mut sides: HashMap<(u32, u32), i32> = HashMap::new();
            for t in &tris {
                for i in 0..3 {
                    *sides.entry((t[i], t[(i + 1) % 3])).or_default() += 1;
                    *sides.entry((t[(i + 1) % 3], t[i])).or_default() -= 1;
                }
            }
            for r in std::iter::once(&outer).chain(&holes) {
                for i in 0..r.len() {
                    let e = (r[i], r[(i + 1) % r.len()]);
                    assert_eq!(sides.remove(&e), Some(1), "{how}: the edge {e:?} is a side of one triangle running its way");
                    sides.remove(&(e.1, e.0));
                }
            }
            assert!(sides.values().all(|&n| n == 0), "{how}: inner sides shared by triangles running opposite ways");
            // and no triangle's middle lies in a hole
            let boxes: Vec<([f64; 2], [f64; 2])> = holes
                .iter()
                .map(|h| {
                    h.iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), &v| {
                        let q = flat[v as usize];
                        ([lo[0].min(q[0]), lo[1].min(q[1])], [hi[0].max(q[0]), hi[1].max(q[1])])
                    })
                })
                .collect();
            for t in &tris {
                let [a, b, c] = t.map(|v| flat[v as usize]);
                let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
                let near = |(lo, hi): &([f64; 2], [f64; 2])| (0..2).all(|k| lo[k] <= mid[k] && mid[k] <= hi[k]);
                assert!(!holes.iter().zip(&boxes).any(|(h, b)| near(b) && inside(&flat, h, mid)), "{how}: {t:?} lies in a hole");
            }
        }
        assert!(many >= 40, "{many} plates with enough holes to be bridged on cells");
    }

    /// Bridges the holes of `face` (lying flat, its outline counter-clockwise, its holes clockwise and touching nothing) on a
    /// [`Joined`] outline: whether they are all joined on it, and how many entries its cells then hold for each place.
    fn on_cells((positions, outer, holes): &Face) -> (bool, f64) {
        let pt = |v: u32| [positions[v as usize][0], positions[v as usize][1]];
        let reach = |h: &Vec<u32>| h.iter().map(|&v| pt(v)[0]).fold(f64::MIN, f64::max);
        let mut hs = holes.clone();
        hs.sort_by(|a, b| reach(b).total_cmp(&reach(a)));
        let cells = Cells::new(&outer.iter().chain(hs.iter().flatten()).map(|&v| pt(v)).collect::<Vec<_>>()).expect("cells");
        let room = outer.len() + hs.iter().map(|h| h.len() + 2).sum::<usize>();
        let mut ring = Joined::new(outer, &pt, &[], cells, room);
        let mut joining = Joining { done: vec![false; hs.len()], fresh: Vec::new(), next: 0 };
        let whole = join_all(&mut ring, &mut joining, outer, &hs, &HashMap::new(), &pt);
        (whole, ring.filed.len() as f64 / room as f64)
    }

    #[test]
    fn evenly_spread_holes_are_bridged_on_cells_and_a_fan_of_bridges_is_handed_to_the_plain_search() {
        // a grid and a row of holes: each bridge short, each search looking at a few cells
        for face in [in_line(20, 20, 8), in_line(400, 1, 8), in_line(25, 16, 4)] {
            let (whole, filed) = on_cells(&face);
            assert!(whole && filed < 4.0, "{} holes: all joined on cells {whole}, {filed} entries a place", face.2.len());
        }
        // a column of holes beside one long side bridges every hole to the same corner, each bridge filed under every cell
        // it passes: kept on cells, the entries grow as the holes squared (hundreds a place at 400 holes, gigabytes at
        // ten thousand); handed over, they stay a few a place
        for face in [in_line(1, 400, 8), in_line(2, 200, 8)] {
            let (whole, filed) = on_cells(&face);
            assert!(!whole, "{} holes in a column handed to the plain search", face.2.len());
            assert!(filed <= SPEND as f64, "{} holes: {filed} entries a place", face.2.len());
        }
    }
}
