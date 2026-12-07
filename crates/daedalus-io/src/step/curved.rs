//! Faces on curved surfaces read from STEP: cylinders, cones, spheres and tori, made into triangles.
//!
//! A face's loops are put on the surface's own (u, v) plane (u the angle about the axis, v along it, or the latitude, or the
//! angle round the tube), where the face is flat: the loops are unwrapped there (an angle must not jump a whole turn between
//! neighbouring corners), a loop that goes once round the axis is closed through the pole or joined to the loop at the other
//! end of a band, a Delaunay triangulation is made of the corners (and, on a sphere or torus, a grid of points inside, as
//! Daedalus draws a sphere), and the triangles whose middle is outside the face or in a hole are dropped. Every triangle's
//! corners lie on the true surface, so a cylinder comes out as the prism a circle drawn in segments makes.
//!
//! No face is guessed: when the loops do not make a face the triangulation can fill (a loop that wraps in the other
//! direction, a boundary edge the triangulation does not keep), the reason is returned and the caller names the face.

use super::{cross, dot, length, plus, sub, times, unit, V3};
use daedalus_core::Mesh;
use std::f64::consts::{PI, TAU};

/// Segments in a whole turn of the grid inside a sphere or torus face: as many as the circle edges are drawn with.
const TURN: f64 = 24.0;

#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Cylinder {
        r: f64,
    },
    /// Radius `r` where v is 0, growing by `tan` for each unit of v along the axis.
    Cone {
        r: f64,
        tan: f64,
    },
    Sphere {
        r: f64,
    },
    Torus {
        major: f64,
        minor: f64,
    },
}

/// A surface of revolution: its axes (`z` the axis) and what it is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Surface {
    pub o: V3,
    pub x: V3,
    pub y: V3,
    pub z: V3,
    pub kind: Kind,
}

impl Surface {
    /// The unit vector away from the axis at angle `u`.
    fn radial(&self, u: f64) -> V3 {
        plus(times(self.x, u.cos()), times(self.y, u.sin()))
    }

    /// The point at (u, v).
    pub fn at(&self, u: f64, v: f64) -> V3 {
        let e = self.radial(u);
        let p = match self.kind {
            Kind::Cylinder { r } => plus(times(e, r), times(self.z, v)),
            Kind::Cone { r, tan } => plus(times(e, r + v * tan), times(self.z, v)),
            Kind::Sphere { r } => plus(times(e, r * v.cos()), times(self.z, r * v.sin())),
            Kind::Torus { major, minor } => plus(times(e, major + minor * v.cos()), times(self.z, minor * v.sin())),
        };
        plus(self.o, p)
    }

    /// Where a point is on the surface: its angle about the axis (None on the axis, where there is none) and v.
    fn param(&self, p: V3, tol: f64) -> (Option<f64>, f64) {
        let d = sub(p, self.o);
        let (a, b, h) = (dot(d, self.x), dot(d, self.y), dot(d, self.z));
        let rho = a.hypot(b);
        let u = (rho > tol).then(|| b.atan2(a));
        let v = match self.kind {
            Kind::Cylinder { .. } | Kind::Cone { .. } => h,
            Kind::Sphere { .. } => h.atan2(rho),
            Kind::Torus { major, .. } => h.atan2(rho - major),
        };
        (u, v)
    }

    /// The surface's normal, P_u x P_v (away from the axis on a cylinder, a sphere and the outside of a torus), at a point.
    pub fn normal(&self, p: V3) -> V3 {
        let d = sub(p, self.o);
        let (a, b) = (dot(d, self.x), dot(d, self.y));
        let e = unit(plus(times(self.x, a), times(self.y, b))).unwrap_or(self.x);
        let n = match self.kind {
            Kind::Cylinder { .. } => e,
            Kind::Cone { tan, .. } => sub(e, times(self.z, tan)),
            Kind::Sphere { .. } => d,
            Kind::Torus { major, .. } => sub(d, times(e, major)),
        };
        unit(n).unwrap_or(e)
    }

    /// The v of the pole the surface has in one direction along v (the apex of a cone, a sphere's poles), if it has.
    fn pole(&self, up: bool) -> Option<f64> {
        match self.kind {
            Kind::Sphere { .. } => Some(if up { PI / 2.0 } else { -PI / 2.0 }),
            Kind::Cone { r, tan } if tan != 0.0 => Some(-r / tan),
            _ => None,
        }
    }

    /// The size of a turn of u and of a unit of v, as lengths near the middle of the face (`v` its middle): to give the
    /// triangulation a plane where distances are right.
    fn metric(&self, v: f64) -> (f64, f64) {
        let (su, sv) = match self.kind {
            Kind::Cylinder { r } => (r, 1.0),
            Kind::Cone { r, tan } => ((r + v * tan).abs(), (1.0 + tan * tan).sqrt()),
            Kind::Sphere { r } => (r * v.cos().abs().max(0.3), r),
            Kind::Torus { major, minor } => ((major + minor * v.cos()).abs(), minor),
        };
        (su.max(1e-9), sv.max(1e-9))
    }

    /// A length the surface is big by, for what counts as the same point.
    fn size(&self) -> f64 {
        match self.kind {
            Kind::Cylinder { r } | Kind::Cone { r, .. } | Kind::Sphere { r } => r,
            Kind::Torus { major, minor } => major + minor,
        }
    }

    fn doubly_curved(&self) -> bool {
        matches!(self.kind, Kind::Sphere { .. } | Kind::Torus { .. })
    }

    /// v wraps round at a whole turn.
    fn v_periodic(&self) -> bool {
        matches!(self.kind, Kind::Torus { .. })
    }
}

/// A loop on the (u, v) plane: its corners in order and the mesh vertex of each.
#[derive(Clone, Debug)]
struct Poly {
    uv: Vec<[f64; 2]>,
    ids: Vec<u32>,
}

/// `a` as an angle within half a turn of zero.
fn wrap(a: f64) -> f64 {
    a - TAU * (a / TAU).round()
}

/// A loop unwrapped onto the plane, with how many turns of u it goes round (in v too, on a torus).
fn unwrap(s: &Surface, ring: &[u32], pos: &[V3], tol: f64) -> Result<(Poly, i32), String> {
    let n = ring.len();
    let param: Vec<(Option<f64>, f64)> = ring.iter().map(|&v| s.param(pos[v as usize], tol)).collect();
    // start at a corner that is not on the axis
    let k0 = param.iter().position(|p| p.0.is_some()).ok_or("a loop on the axis")?;
    let (mut uv, mut ids) = (Vec::with_capacity(n + 2), Vec::with_capacity(n + 2));
    let mut u_now = 0.0;
    let mut v_now = 0.0;
    let mut pending: Option<(u32, f64)> = None;
    let (mut u0, mut v0) = (0.0, 0.0);
    for step in 0..n {
        let i = (k0 + step) % n;
        let (u, v) = param[i];
        match u {
            Some(u) => {
                let (ux, vx) = if step == 0 {
                    (u, v)
                } else {
                    let vx = if s.v_periodic() { v_now + wrap(v - v_now) } else { v };
                    (u_now + wrap(u - u_now), vx)
                };
                if step == 0 {
                    (u0, v0) = (ux, vx);
                }
                if let Some((id, pv)) = pending.take() {
                    uv.push([ux, pv]);
                    ids.push(id);
                }
                uv.push([ux, vx]);
                ids.push(ring[i]);
                (u_now, v_now) = (ux, vx);
            }
            None => {
                // on the axis: one corner for each side it is reached from and left to
                uv.push([u_now, v]);
                ids.push(ring[i]);
                pending = Some((ring[i], v));
            }
        }
    }
    if let Some((id, pv)) = pending {
        // the loop ends on the axis: it leaves again towards its first corner
        let ux = u_now + wrap(u0 - u_now);
        uv.push([ux, pv]);
        ids.push(id);
        u_now = ux;
    }
    let turns_u = ((u_now + wrap(u0 - u_now) - u0) / TAU).round();
    let turns_v = if s.v_periodic() { ((v_now + wrap(v0 - v_now) - v0) / TAU).round() } else { 0.0 };
    if turns_v != 0.0 {
        return Err("a loop that goes round the tube of a torus".into());
    }
    Ok((Poly { uv, ids }, turns_u as i32))
}

fn area(p: &[[f64; 2]]) -> f64 {
    let n = p.len();
    (0..n).map(|i| p[i][0] * p[(i + 1) % n][1] - p[(i + 1) % n][0] * p[i][1]).sum::<f64>() / 2.0
}

fn inside(polys: &[Poly], q: [f64; 2]) -> bool {
    let mut crossings = 0;
    for p in polys {
        let n = p.uv.len();
        for i in 0..n {
            let (a, b) = (p.uv[i], p.uv[(i + 1) % n]);
            if (a[1] > q[1]) != (b[1] > q[1]) {
                let x = a[0] + (q[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                if x > q[0] {
                    crossings += 1;
                }
            }
        }
    }
    crossings % 2 == 1
}

/// How far a point is from the nearest edge of the polygons (in the triangulation's plane, `m` = (su, sv)).
fn near(polys: &[Poly], q: [f64; 2], m: (f64, f64)) -> f64 {
    let mut best = f64::MAX;
    for p in polys {
        let n = p.uv.len();
        for i in 0..n {
            let (a, b) = (p.uv[i], p.uv[(i + 1) % n]);
            let (ax, ay, bx, by, qx, qy) = (a[0] * m.0, a[1] * m.1, b[0] * m.0, b[1] * m.1, q[0] * m.0, q[1] * m.1);
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 { (((qx - ax) * dx + (qy - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            best = best.min((qx - ax - t * dx).hypot(qy - ay - t * dy));
        }
    }
    best
}

/// A Delaunay triangulation of the points (Bowyer-Watson), counter-clockwise triangles of indices.
fn delaunay(pts: &[[f64; 2]]) -> Vec<[usize; 3]> {
    let n = pts.len();
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in pts {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-12);
    let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    // a tiny steady shift tells apart the points a regular grid would leave on one circle; it decides only the triangulation
    let mut p: Vec<[f64; 2]> = pts
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let (a, b) = ((h >> 11) as f64 / (1u64 << 53) as f64, ((h << 7) >> 11) as f64 / (1u64 << 53) as f64);
            [q[0] + (a - 0.5) * 2e-7 * size, q[1] + (b - 0.5) * 2e-7 * size]
        })
        .collect();
    let far = 30.0 * size;
    p.push([mid[0] - far, mid[1] - far]);
    p.push([mid[0] + far, mid[1] - far]);
    p.push([mid[0], mid[1] + far]);
    let incircle = |t: &[usize; 3], d: [f64; 2]| {
        let (a, b, c) = (p[t[0]], p[t[1]], p[t[2]]);
        let (ax, ay, bx, by, cx, cy) = (a[0] - d[0], a[1] - d[1], b[0] - d[0], b[1] - d[1], c[0] - d[0], c[1] - d[1]);
        let det = (ax * ax + ay * ay) * (bx * cy - cx * by) - (bx * bx + by * by) * (ax * cy - cx * ay)
            + (cx * cx + cy * cy) * (ax * by - bx * ay);
        det > 0.0
    };
    let mut tris: Vec<[usize; 3]> = vec![[n, n + 1, n + 2]];
    for (i, &d) in p.iter().enumerate().take(n) {
        let (bad, keep): (Vec<[usize; 3]>, Vec<[usize; 3]>) = tris.iter().copied().partition(|t| incircle(t, d));
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for t in &bad {
            for k in 0..3 {
                let e = (t[k], t[(k + 1) % 3]);
                if let Some(at) = edges.iter().position(|&(a, b)| (a, b) == (e.1, e.0)) {
                    edges.swap_remove(at);
                } else {
                    edges.push(e);
                }
            }
        }
        tris = keep;
        tris.extend(edges.into_iter().map(|(a, b)| [a, b, i]));
    }
    tris.retain(|t| t.iter().all(|&v| v < n));
    tris
}

/// Triangles filling a face of `s` bounded by `loops` (rings of mesh vertices), `up_left`: whether the face lies to the left
/// of its loops, along the surface's normal (the face's sense on the surface). Vertices a tessellation needs inside the face
/// (and a pole) are added to `mesh`; triangles are unoriented. The reason comes back when the face cannot be made.
pub(super) fn tessellate(s: &Surface, mesh: &mut Mesh, loops: &[Vec<u32>], up_left: bool) -> Result<Vec<[u32; 3]>, String> {
    let start = mesh.positions.len();
    let made = fill(s, mesh, loops, up_left);
    if made.is_err() {
        mesh.positions.truncate(start);
    }
    made
}

fn fill(s: &Surface, mesh: &mut Mesh, loops: &[Vec<u32>], up_left: bool) -> Result<Vec<[u32; 3]>, String> {
    let tol = 1e-7 * s.size();
    let mut closed: Vec<Poly> = Vec::new();
    let mut winding: Vec<(Poly, i32)> = Vec::new();
    for ring in loops {
        let (poly, turns) = unwrap(s, ring, &mesh.positions, tol)?;
        if turns == 0 {
            closed.push(poly);
        } else if turns.abs() == 1 {
            winding.push((poly, turns));
        } else {
            return Err("a loop that goes round more than once".into());
        }
    }
    let mut polys: Vec<Poly> = Vec::new();
    match winding.len() {
        0 => {}
        1 => {
            let (poly, turns) = &winding[0];
            // the face is to the left of the loop, along the normal: towards +v when it runs the way u grows
            let up = (*turns > 0) == up_left;
            let mean = poly.uv.iter().map(|p| p[1]).sum::<f64>() / poly.uv.len() as f64;
            let vp = s.pole(up).ok_or("a loop round the axis with no end to the surface")?;
            if (vp - mean).signum() != if up { 1.0 } else { -1.0 } {
                return Err("a loop round the axis that opens away from the cone's tip".into());
            }
            let apex = s.at(0.0, vp);
            let id = match mesh.positions.iter().position(|&p| length(sub(p, apex)) <= tol) {
                Some(k) => k as u32,
                None => mesh.add_vertex(apex),
            };
            let n = poly.uv.len();
            let mut uv = poly.uv.clone();
            let mut ids = poly.ids.clone();
            let turn = *turns as f64 * TAU;
            uv.push([poly.uv[0][0] + turn, poly.uv[0][1]]);
            ids.push(poly.ids[0]);
            for k in (0..=n).rev() {
                let u = if k == n { poly.uv[0][0] + turn } else { poly.uv[k][0] };
                uv.push([u, vp]);
                ids.push(id);
            }
            polys.push(Poly { uv, ids });
        }
        2 => {
            let ((a, wa), (b, wb)) = (&winding[0], &winding[1]);
            if wa + wb != 0 {
                return Err("two loops that go round the axis the same way".into());
            }
            // the band between them: A once round, across to B, B once round back, and across to where A began
            let shift = TAU * ((a.uv[0][0] + *wa as f64 * TAU - b.uv[0][0]) / TAU).round();
            let mut uv = a.uv.clone();
            let mut ids = a.ids.clone();
            uv.push([a.uv[0][0] + *wa as f64 * TAU, a.uv[0][1]]);
            ids.push(a.ids[0]);
            for (p, &id) in b.uv.iter().zip(&b.ids) {
                uv.push([p[0] + shift, p[1]]);
                ids.push(id);
            }
            uv.push([b.uv[0][0] + shift + *wb as f64 * TAU, b.uv[0][1]]);
            ids.push(b.ids[0]);
            polys.push(Poly { uv, ids });
        }
        _ => return Err("more than two loops round the axis".into()),
    }
    if polys.is_empty() {
        let big = (0..closed.len()).max_by(|&i, &j| area(&closed[i].uv).abs().total_cmp(&area(&closed[j].uv).abs()));
        let Some(big) = big else { return Err("no loops".into()) };
        polys.push(closed.remove(big));
    }
    // the rest are holes: turned by whole turns to lie beside the outline, and none may reach past it
    let bounds = |p: &Poly| {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for q in &p.uv {
            b = [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])];
        }
        b
    };
    let outer = bounds(&polys[0]);
    for mut h in closed {
        let hb = bounds(&h);
        let du = TAU * (((outer[0] + outer[2]) - (hb[0] + hb[2])) / (2.0 * TAU)).round();
        let dv = if s.v_periodic() { TAU * (((outer[1] + outer[3]) - (hb[1] + hb[3])) / (2.0 * TAU)).round() } else { 0.0 };
        for q in &mut h.uv {
            *q = [q[0] + du, q[1] + dv];
        }
        let hb = bounds(&h);
        let e = 1e-9;
        if hb[0] < outer[0] - e || hb[2] > outer[2] + e || hb[1] < outer[1] - e || hb[3] > outer[3] + e {
            return Err("a hole that reaches past the face's outline in a way not read yet".into());
        }
        polys.push(h);
    }
    // the plane the triangulation is made in
    let vmid = (outer[1] + outer[3]) / 2.0;
    let m = s.metric(vmid);
    let mut uv: Vec<[f64; 2]> = Vec::new();
    let mut id: Vec<u32> = Vec::new();
    let mut first = Vec::with_capacity(polys.len());
    for p in &polys {
        first.push(uv.len());
        uv.extend(p.uv.iter().copied());
        id.extend(p.ids.iter().copied());
    }
    let corners = uv.len();
    if s.doubly_curved() {
        let step = TAU / TURN;
        let margin = 0.5 * (step * m.0).min(step * m.1);
        let (i0, i1) = ((outer[0] / step).ceil() as i64, (outer[2] / step).floor() as i64);
        let (j0, j1) = ((outer[1] / step).ceil() as i64, (outer[3] / step).floor() as i64);
        for i in i0..=i1 {
            for j in j0..=j1 {
                let q = [i as f64 * step, j as f64 * step];
                if inside(&polys, q) && near(&polys, q, m) > margin {
                    uv.push(q);
                }
            }
        }
        for q in &uv[corners..] {
            id.push(mesh.add_vertex(s.at(q[0], q[1])));
        }
    }
    let plane: Vec<[f64; 2]> = uv.iter().map(|q| [q[0] * m.0, q[1] * m.1]).collect();
    let tris = delaunay(&plane);
    let kept: Vec<[usize; 3]> = tris
        .into_iter()
        .filter(|t| {
            let c = [(uv[t[0]][0] + uv[t[1]][0] + uv[t[2]][0]) / 3.0, (uv[t[0]][1] + uv[t[1]][1] + uv[t[2]][1]) / 3.0];
            inside(&polys, c)
        })
        .collect();
    // every edge of the outline must be an edge of the triangulation, or the surface would have a gap there
    let mut has = std::collections::HashSet::new();
    for t in &kept {
        for k in 0..3 {
            has.insert((t[k], t[(k + 1) % 3]));
            has.insert((t[(k + 1) % 3], t[k]));
        }
    }
    for (pi, p) in polys.iter().enumerate() {
        let n = p.uv.len();
        for i in 0..n {
            let j = (i + 1) % n;
            if p.ids[i] != p.ids[j] && !has.contains(&(first[pi] + i, first[pi] + j)) {
                return Err("an edge the triangulation of the face does not keep".into());
            }
        }
    }
    let pos = &mesh.positions;
    let out: Vec<[u32; 3]> = kept
        .iter()
        .map(|t| [id[t[0]], id[t[1]], id[t[2]]])
        .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
        .filter(|t| {
            let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
            length(cross(sub(b, a), sub(c, a))) > 1e-18
        })
        .collect();
    if out.is_empty() {
        return Err("no area".into());
    }
    Ok(out)
}
