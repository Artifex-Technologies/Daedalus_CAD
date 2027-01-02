//! Solid inspection and repair.
//!
//! [`inspect`] reports why a mesh is not a valid solid; [`repair`] fixes what
//! can be fixed automatically and returns a new mesh. Both work on the
//! interchange [`Mesh`] because broken geometry (non-manifold edges, mixed
//! winding) cannot be represented by `HalfEdgeMesh`.

use crate::triangulate::triangulate;
use crate::Mesh;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

pub const DEFAULT_TOLERANCE: f64 = 1e-4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueKind {
    /// An edge belongs to exactly one face: the surface has a hole or open border.
    SurfaceBorder,
    /// An edge is shared by more than two faces (includes internal faces).
    NonManifoldEdge,
    /// Two faces use a shared edge in the same direction: one is flipped.
    InconsistentWinding,
    /// A closed, consistent surface whose faces point inward.
    InvertedSolid,
    /// Two faces use exactly the same vertices.
    DuplicateFace,
    /// A face with (almost) no area, or a repeated corner.
    ZeroAreaFace,
    /// An edge shorter than the tolerance.
    ShortEdge,
    /// A vertex that no face uses.
    UnusedVertex,
    /// Distinct vertices at (nearly) the same position.
    CoincidentVertices,
    /// A drawn line that is not an edge of any face.
    StrayEdge,
    /// A face that is not one a solid can have, though its edges are: its loops cross or touch each other or themselves (a
    /// corner twice in a loop, an edge folding back along the one before it, an opening along the outline), or an opening
    /// lies outside its outline or inside another opening, or runs the outline's way round.
    TangledFace,
}

impl IssueKind {
    pub fn label(self) -> &'static str {
        match self {
            IssueKind::SurfaceBorder => "surface border (open edge)",
            IssueKind::NonManifoldEdge => "non-manifold edge / internal face",
            IssueKind::InconsistentWinding => "reversed face (inconsistent winding)",
            IssueKind::InvertedSolid => "inverted solid",
            IssueKind::DuplicateFace => "duplicate face",
            IssueKind::ZeroAreaFace => "zero-area face",
            IssueKind::ShortEdge => "short edge",
            IssueKind::UnusedVertex => "unused vertex",
            IssueKind::CoincidentVertices => "coincident vertices",
            IssueKind::StrayEdge => "stray edge (line not on a face)",
            IssueKind::TangledFace => "tangled face (crossing itself, or an opening outside it)",
        }
    }

    /// Kinds that stop a mesh from being a valid solid. Short edges, unused
    /// vertices, coincident vertices and stray edges are reported but do not by themselves.
    pub fn breaks_solid(self) -> bool {
        !matches!(self, IssueKind::ShortEdge | IssueKind::UnusedVertex | IssueKind::CoincidentVertices | IssueKind::StrayEdge)
    }
}

pub const ALL_KINDS: [IssueKind; 11] = [
    IssueKind::SurfaceBorder,
    IssueKind::NonManifoldEdge,
    IssueKind::InconsistentWinding,
    IssueKind::InvertedSolid,
    IssueKind::DuplicateFace,
    IssueKind::ZeroAreaFace,
    IssueKind::ShortEdge,
    IssueKind::UnusedVertex,
    IssueKind::CoincidentVertices,
    IssueKind::StrayEdge,
    IssueKind::TangledFace,
];

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub kind: IssueKind,
    pub faces: Vec<usize>,
    pub vertices: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub issues: Vec<Issue>,
    /// Signed volume, when the surface is closed and consistently wound.
    pub volume: Option<f64>,
}

impl Report {
    pub fn count(&self, kind: IssueKind) -> usize {
        self.issues.iter().filter(|i| i.kind == kind).count()
    }

    pub fn is_solid(&self) -> bool {
        self.issues.iter().all(|i| !i.kind.breaks_solid())
    }

    /// Human-readable multi-line summary: one line per issue kind found, then a verdict.
    pub fn summary(&self) -> String {
        let mut s = String::new();
        for kind in ALL_KINDS {
            let n = self.count(kind);
            if n > 0 {
                s.push_str(&format!("  {n:>6}  {}\n", kind.label()));
            }
        }
        match (self.is_solid(), self.volume) {
            (true, Some(v)) => s.push_str(&format!("Valid solid, volume {v}")),
            (true, None) => s.push_str("No problems that break the solid"),
            (false, _) => s.push_str("Not a valid solid"),
        }
        s
    }

    /// Indices of every face involved in an issue that breaks the solid.
    pub fn flagged_faces(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.issues.iter().filter(|i| i.kind.breaks_solid()).flat_map(|i| i.faces.iter().copied()).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

fn ring_edges(f: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    (0..f.len()).map(move |i| (f[i], f[(i + 1) % f.len()]))
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// For every vertex the lowest-numbered vertex within `tol` of it that is itself kept (a vertex is its own when none is). Points are
/// binned in cells `tol` wide and the 27 cells round a point are searched, so two points a hair apart on either side of a cell
/// border still meet.
fn weld_map(positions: &[[f64; 3]], tol: f64) -> Vec<u32> {
    let cell = tol.max(1e-12);
    let at = |p: [f64; 3]| ((p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64, (p[2] / cell).floor() as i64);
    let mut kept: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    let mut map = Vec::with_capacity(positions.len());
    for (i, &p) in positions.iter().enumerate() {
        let (cx, cy, cz) = at(p);
        let mut found: Option<u32> = None;
        for (dx, dy, dz) in (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (x, y, z)))) {
            for &k in kept.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                if dist(p, positions[k as usize]) <= tol && found.is_none_or(|f| k < f) {
                    found = Some(k);
                }
            }
        }
        match found {
            Some(k) => map.push(k),
            None => {
                kept.entry((cx, cy, cz)).or_default().push(i as u32);
                map.push(i as u32);
            }
        }
    }
    map
}

/// The undirected edges of every face outline and hole loop.
fn face_edge_set(mesh: &Mesh) -> HashSet<(u32, u32)> {
    mesh.faces.iter().chain(mesh.holes.iter().flatten()).flat_map(|f| ring_edges(f)).map(|(a, b)| key(a, b)).collect()
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    dot(d, d).sqrt()
}

/// Polygon area via the magnitude of the Newell vector.
pub(crate) fn area(positions: &[[f64; 3]], ring: &[u32]) -> f64 {
    let mut n = [0.0f64; 3];
    for (a, b) in ring_edges(ring) {
        let (a, b) = (positions[a as usize], positions[b as usize]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    dot(n, n).sqrt() * 0.5
}

fn face_volume(positions: &[[f64; 3]], ring: &[u32]) -> f64 {
    let p = |i: usize| positions[ring[i] as usize];
    (1..ring.len() - 1).map(|i| dot(p(0), cross(p(i), p(i + 1)))).sum::<f64>() / 6.0
}

/// Signed volume of a mesh (positive when faces point outward). Only meaningful when closed.
pub fn signed_volume(mesh: &Mesh) -> f64 {
    // holes, wound the other way, take their part off
    (0..mesh.faces.len()).flat_map(|f| mesh.loops(f)).map(|r| face_volume(&mesh.positions, r)).sum()
}

type P2 = [f64; 2];

fn sub2(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross2(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// How far point `p` is from the segment `a`-`b`.
fn to_segment(p: P2, a: P2, b: P2) -> f64 {
    let (d, e) = (sub2(b, a), sub2(p, a));
    let t = ((e[0] * d[0] + e[1] * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-300)).clamp(0.0, 1.0);
    let q = sub2(e, [d[0] * t, d[1] * t]);
    (q[0] * q[0] + q[1] * q[1]).sqrt()
}

/// Twice the area of the ring, positive when it runs counter-clockwise.
fn area2(ring: &[P2]) -> f64 {
    (0..ring.len()).map(|i| cross2(ring[i], ring[(i + 1) % ring.len()])).sum()
}

/// The middle of each edge of the ring.
fn mids(ring: &[P2]) -> impl Iterator<Item = P2> + '_ {
    (0..ring.len()).map(|i| {
        let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
        [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0]
    })
}

/// Whether `p` lies inside the ring (even-odd).
fn inside2(ring: &[P2], p: P2) -> bool {
    let mut inside = false;
    for i in 0..ring.len() {
        let (u, v) = (ring[i], ring[(i + 1) % ring.len()]);
        if (u[1] > p[1]) != (v[1] > p[1]) && p[0] < u[0] + (p[1] - u[1]) * (v[0] - u[0]) / (v[1] - u[1]) {
            inside = !inside;
        }
    }
    inside
}

/// The smallest and largest x and y of the points.
fn bounds2(pts: &[P2]) -> (P2, P2) {
    pts.iter().fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), p| {
        ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
    })
}

/// What makes face `f` tangled ([`IssueKind::TangledFace`]), as the corners involved, or None when it is a face a solid can
/// have: no corner twice in a loop; no two edges of its loops crossing or touching, but where they meet at a corner they
/// share (or two corners at one point), and there not running along each other (as an edge folding back along the one
/// before it does: a needle); its openings running the other way round from the outline, inside it and outside each other.
/// Edges touch when they come within a thousandth of `tol` of each other, about as near as points computed to be one come,
/// so a face thinner than `tol` is a face all the same, whatever its corners (a sliver). Called for faces with an area only.
pub(crate) fn tangled(mesh: &Mesh, f: usize, tol: f64) -> Option<Vec<u32>> {
    let touch = tol * 1e-3;
    let (outline, holes) = (&mesh.faces[f], mesh.holes_of(f));
    let mut n = [0.0f64; 3];
    for (a, b) in ring_edges(outline) {
        let (a, b) = (mesh.positions[a as usize], mesh.positions[b as usize]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let l = dot(n, n).sqrt();
    if l <= 1e-300 {
        return None;
    }
    let n = n.map(|c| c / l);
    // the face's plane in 2D, seen from the side it faces
    let u = cross(n, if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] });
    let u = u.map(|c| c / dot(u, u).sqrt());
    let v = cross(n, u);
    let flat = |i: u32| {
        let p = mesh.positions[i as usize];
        [dot(p, u), dot(p, v)]
    };
    let near = |x: P2, y: P2| {
        let d = sub2(x, y);
        d[0] * d[0] + d[1] * d[1] <= touch * touch
    };
    // from the corner at `o`, the edges to `p` and `q` run along each other: the end of one lies on the other. An edge with
    // its ends at one point runs along nothing (the edges either side of it meet there)
    let along = |o: P2, p: P2, q: P2| {
        let (dp, dq) = (sub2(p, o), sub2(q, o));
        !near(o, p) && !near(o, q) && dp[0] * dq[0] + dp[1] * dq[1] > 0.0 && (to_segment(q, o, p) <= touch || to_segment(p, o, q) <= touch)
    };
    if let (&[a, b, c], []) = (&outline[..], holes) {
        // a triangle's edges all meet one after the other, so it can only fold back at a corner: looked at on its own, as a
        // mesh read from STL is all triangles
        let [pa, pb, pc] = [a, b, c].map(flat);
        return (along(pa, pc, pb) || along(pb, pa, pc) || along(pc, pb, pa)).then(|| vec![a, b, c]);
    }
    let loops: Vec<&Vec<u32>> = mesh.loops(f).collect();
    for r in &loops {
        let mut corners = r.to_vec();
        corners.sort_unstable();
        if let Some(twice) = corners.windows(2).find(|w| w[0] == w[1]) {
            return Some(vec![twice[0]]);
        }
    }
    let rings: Vec<Vec<P2>> = loops.iter().map(|r| r.iter().map(|&i| flat(i)).collect()).collect();
    // two edges one after the other in a loop, which meet at their corner only unless one folds back along the other
    for (k, r) in rings.iter().enumerate() {
        let len = r.len();
        if let Some(i) = (0..len).find(|&i| along(r[i], r[(i + len - 1) % len], r[(i + 1) % len])) {
            return Some([i + len - 1, i, i + 1].map(|j| loops[k][j % len]).to_vec());
        }
    }
    // any other two, each as (its loop, its place in it) with its box, swept across in x: only edges whose boxes meet are
    // compared
    let ends = |(k, i): (usize, usize)| {
        let next = (i + 1) % loops[k].len();
        ((loops[k][i], rings[k][i]), (loops[k][next], rings[k][next]))
    };
    let mut edges: Vec<((usize, usize), (P2, P2))> = (0..loops.len())
        .flat_map(|k| (0..loops[k].len()).map(move |i| (k, i)))
        .map(|e| {
            let ((_, p), (_, q)) = ends(e);
            (e, bounds2(&[p, q]))
        })
        .collect();
    edges.sort_by(|(_, (p, _)), (_, (q, _))| p[0].total_cmp(&q[0]));
    for (s, &(e, (lo, hi))) in edges.iter().enumerate() {
        let ((a, pa), (b, pb)) = ends(e);
        for &(g, (glo, ghi)) in edges[s + 1..].iter().take_while(|(_, (glo, _))| glo[0] <= hi[0] + touch) {
            if ghi[1] < lo[1] - touch || glo[1] > hi[1] + touch {
                continue;
            }
            let ((c, pc), (d, pd)) = ends(g);
            let len = loops[e.0].len();
            if e.0 == g.0 && (e.1.abs_diff(g.1) == 1 || e.1.abs_diff(g.1) == len - 1) {
                continue; // one after the other in a loop: looked at above
            }
            // a corner they share, or two at one point (corners not welded): there they may meet, but not run along each
            // other (one edge twice runs along itself)
            let corner =
                [(pa, pb, pc, pd), (pa, pb, pd, pc), (pb, pa, pc, pd), (pb, pa, pd, pc)].into_iter().find(|&(o, _, x, _)| near(o, x));
            let wrong = match corner {
                Some((o, p, _, q)) => along(o, p, q),
                None => {
                    let side = |p: P2, q: P2, r: P2| cross2(sub2(q, p), sub2(r, p));
                    let crossed = side(pa, pb, pc) * side(pa, pb, pd) < 0.0 && side(pc, pd, pa) * side(pc, pd, pb) < 0.0;
                    crossed
                        || [to_segment(pc, pa, pb), to_segment(pd, pa, pb), to_segment(pa, pc, pd), to_segment(pb, pc, pd)]
                            .iter()
                            .any(|&gap| gap <= touch)
                }
            };
            if wrong {
                return Some(vec![a, b, c, d]);
            }
        }
    }
    // with no edges crossing or touching, each opening lies wholly inside or outside another loop: the middle of any of its
    // edges tells which
    for (k, h) in rings.iter().enumerate().skip(1) {
        if area2(h) >= -(tol * tol) || !mids(h).all(|m| inside2(&rings[0], m)) {
            return Some(loops[k].clone());
        }
    }
    // an opening inside another: only openings whose boxes meet are compared, swept across in x as the edges were
    let boxes: Vec<(P2, P2)> = rings.iter().map(|r| bounds2(r)).collect();
    let mut order: Vec<usize> = (1..rings.len()).collect();
    order.sort_by(|&x, &y| boxes[x].0[0].total_cmp(&boxes[y].0[0]));
    for (s, &k) in order.iter().enumerate() {
        let (lo, hi) = boxes[k];
        for &j in order[s + 1..].iter().take_while(|&&j| boxes[j].0[0] <= hi[0]) {
            if boxes[j].1[1] < lo[1] || boxes[j].0[1] > hi[1] {
                continue;
            }
            if let Some((inner, _)) = [(k, j), (j, k)].into_iter().find(|&(h, o)| mids(&rings[h]).any(|m| inside2(&rings[o], m))) {
                return Some(loops[inner].clone());
            }
        }
    }
    None
}

pub fn inspect(mesh: &Mesh, tol: f64) -> Report {
    let mut issues = Vec::new();

    // Undirected edge -> [(face, stored direction matches (min, max))]
    let mut edges: HashMap<(u32, u32), Vec<(usize, bool)>> = HashMap::new();
    for (fi, a, b) in mesh.face_edges() {
        if a != b {
            edges.entry(key(a, b)).or_default().push((fi, a < b));
        }
    }
    let mut keys: Vec<_> = edges.keys().copied().collect();
    keys.sort_unstable();

    let (mut open, mut non_manifold, mut inconsistent) = (false, false, false);
    for &(a, b) in &keys {
        let uses = &edges[&(a, b)];
        let faces: Vec<usize> = uses.iter().map(|u| u.0).collect();
        match uses.len() {
            1 => {
                open = true;
                issues.push(Issue { kind: IssueKind::SurfaceBorder, faces, vertices: vec![a, b] });
            }
            2 => {
                if uses[0].1 == uses[1].1 {
                    inconsistent = true;
                    issues.push(Issue { kind: IssueKind::InconsistentWinding, faces, vertices: vec![a, b] });
                }
            }
            _ => {
                non_manifold = true;
                issues.push(Issue { kind: IssueKind::NonManifoldEdge, faces, vertices: vec![a, b] });
            }
        }
        if dist(mesh.positions[a as usize], mesh.positions[b as usize]) < tol {
            issues.push(Issue { kind: IssueKind::ShortEdge, faces: vec![], vertices: vec![a, b] });
        }
    }

    let mut by_vertices: HashMap<Vec<u32>, Vec<usize>> = HashMap::new();
    let mut no_area = vec![false; mesh.faces.len()];
    for (fi, f) in mesh.faces.iter().enumerate() {
        let repeated = ring_edges(f).any(|(a, b)| a == b);
        if repeated || f.len() < 3 || area(&mesh.positions, f) < tol * tol {
            no_area[fi] = true;
            issues.push(Issue { kind: IssueKind::ZeroAreaFace, faces: vec![fi], vertices: f.clone() });
        }
        let mut k = f.clone();
        k.sort_unstable();
        by_vertices.entry(k).or_default().push(fi);
    }
    let mut dupes: Vec<_> = by_vertices.into_values().filter(|g| g.len() > 1).collect();
    dupes.sort();
    for faces in dupes {
        issues.push(Issue { kind: IssueKind::DuplicateFace, faces, vertices: vec![] });
    }
    // a face with no area is reported as that: its edges all run along each other, and tangled says nothing more
    for fi in (0..mesh.faces.len()).filter(|&fi| !no_area[fi]) {
        if let Some(vertices) = tangled(mesh, fi, tol) {
            issues.push(Issue { kind: IssueKind::TangledFace, faces: vec![fi], vertices });
        }
    }

    let mut used = vec![false; mesh.positions.len()];
    for f in mesh.faces.iter().chain(mesh.holes.iter().flatten()) {
        for &v in f {
            if let Some(u) = used.get_mut(v as usize) {
                *u = true;
            }
        }
    }
    for (v, &u) in used.iter().enumerate() {
        if !u {
            issues.push(Issue { kind: IssueKind::UnusedVertex, faces: vec![], vertices: vec![v as u32] });
        }
    }

    let mut at: HashMap<u32, Vec<u32>> = HashMap::new();
    for (i, k) in weld_map(&mesh.positions, tol).into_iter().enumerate() {
        at.entry(k).or_default().push(i as u32);
    }
    let mut groups: Vec<_> = at.into_values().filter(|g| g.len() > 1).collect();
    groups.sort();
    for vertices in groups {
        issues.push(Issue { kind: IssueKind::CoincidentVertices, faces: vec![], vertices });
    }

    let drawn = face_edge_set(mesh);
    for &[a, b] in &mesh.lines {
        if a == b || !drawn.contains(&key(a, b)) {
            issues.push(Issue { kind: IssueKind::StrayEdge, faces: vec![], vertices: vec![a, b] });
        }
    }

    let mut volume = None;
    if !mesh.faces.is_empty() && !open && !non_manifold && !inconsistent {
        let v = signed_volume(mesh);
        volume = Some(v);
        if v < 0.0 {
            issues.push(Issue { kind: IssueKind::InvertedSolid, faces: (0..mesh.faces.len()).collect(), vertices: vec![] });
        }
    }
    if mesh.faces.is_empty() {
        issues.push(Issue { kind: IssueKind::ZeroAreaFace, faces: vec![], vertices: vec![] });
    }

    Report { issues, volume }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairSummary {
    pub welded_vertices: usize,
    pub removed_degenerate_faces: usize,
    pub removed_duplicate_faces: usize,
    pub removed_unused_vertices: usize,
    pub reoriented_faces: usize,
    pub filled_holes: usize,
    pub removed_non_manifold_faces: usize,
    /// Loose lines that welded to a point or repeated another line.
    pub removed_lines: usize,
    pub inverted_solids_flipped: usize,
}

impl RepairSummary {
    pub fn changed_anything(&self) -> bool {
        *self != RepairSummary::default()
    }
}

/// Repairs what can be fixed automatically: welds coincident vertices, drops
/// degenerate and duplicate faces and unused vertices, makes winding
/// consistent, fills holes, takes out the faces that make an edge non-manifold (a fin or an internal face), and flips
/// inverted closed solids. Loose lines stay (they may be a drawing not finished yet); only a line that welds to a point, or
/// repeats another, goes. A non-manifold edge between real solid faces has no right answer, so those faces stay, as does a
/// tangled face ([`IssueKind::TangledFace`]: no fix is clear): run [`inspect`] on the result.
/// The faces kept keep their identity, paint, Hide flag and layer; edges keep theirs, and vertices their identity.
pub fn repair(mesh: &Mesh, tol: f64) -> (Mesh, RepairSummary) {
    let mut s = RepairSummary::default();

    // 1. Weld vertices that coincide within the tolerance.
    let remap = weld_map(&mesh.positions, tol);
    s.welded_vertices = remap.iter().enumerate().filter(|&(i, &r)| r != i as u32).count();

    // 2. Rebuild faces, dropping degenerate ones (each keeps its holes, welded the same way).
    let weld = |f: &Vec<u32>| {
        let mut ring: Vec<u32> = f.iter().filter_map(|&v| remap.get(v as usize).copied()).collect();
        ring.dedup();
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        ring
    };
    let mut faces: Vec<Vec<u32>> = Vec::new();
    let mut holes: Vec<Vec<Vec<u32>>> = Vec::new();
    // the face each kept face was in `mesh` (faces repair adds come after them, with none)
    let mut src: Vec<usize> = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let ring = weld(f);
        if ring.len() < 3 || area(&mesh.positions, &ring) < tol * tol {
            s.removed_degenerate_faces += 1;
        } else {
            faces.push(ring);
            src.push(fi);
            holes.push(mesh.holes_of(fi).iter().map(weld).filter(|h| h.len() >= 3).collect());
        }
    }

    // 3. Drop duplicate faces, keeping the first.
    let mut seen = HashSet::new();
    let fresh: Vec<bool> = faces
        .iter()
        .map(|f| {
            let mut k = f.clone();
            k.sort_unstable();
            seen.insert(k)
        })
        .collect();
    s.removed_duplicate_faces = fresh.iter().filter(|&&f| !f).count();
    let mut keep = fresh.iter();
    faces.retain(|_| *keep.next().expect("one each"));
    let mut keep = fresh.iter();
    holes.retain(|_| *keep.next().expect("one each"));
    let mut keep = fresh.iter();
    src.retain(|_| *keep.next().expect("one each"));

    // 3b. Faces that make an edge non-manifold go, the likeliest strays first.
    s.removed_non_manifold_faces = drop_non_manifold(&mut faces, &mut holes, &mut src);

    // 3c. Loose lines stay, welded the same way; a line welded to a point, or the same as one before it, goes.
    let mut seen_lines = HashSet::new();
    let lines: Vec<[u32; 2]> =
        mesh.lines.iter().map(|l| l.map(|v| remap[v as usize])).filter(|&[a, b]| a != b && seen_lines.insert(key(a, b))).collect();
    s.removed_lines = mesh.lines.len() - lines.len();

    // 4. Compact vertices to those still used (by a face, a hole or a line).
    // Original order is kept so repairing a clean mesh returns it unchanged.
    let mut used = vec![false; mesh.positions.len()];
    faces.iter().chain(holes.iter().flatten()).flatten().chain(lines.iter().flatten()).for_each(|&v| used[v as usize] = true);
    let mut new_index = vec![u32::MAX; mesh.positions.len()];
    let mut positions = Vec::new();
    let mut vertex_ids = Vec::new();
    for (i, _) in used.iter().enumerate().filter(|(_, &u)| u) {
        new_index[i] = positions.len() as u32;
        positions.push(mesh.positions[i]);
        vertex_ids.push(mesh.vertex_id(i as u32));
    }
    faces.iter_mut().chain(holes.iter_mut().flatten()).flatten().for_each(|v| *v = new_index[*v as usize]);
    let lines: Vec<[u32; 2]> = lines.iter().map(|l| l.map(|v| new_index[v as usize])).collect();
    // a vertex pair from `mesh` (a seam, a hidden edge, an edge's layer or colour) as it is now: welded, then renumbered; None when it
    // welded to a point or a vertex is gone
    let pair = |[a, b]: [u32; 2]| {
        let [a, b] = [a, b].map(|v| remap.get(v as usize).map_or(u32::MAX, |&w| new_index[w as usize]));
        (a != b && a != u32::MAX && b != u32::MAX).then_some([a, b])
    };
    let seams: Vec<[u32; 2]> = mesh.seams.iter().filter_map(|&l| pair(l)).collect();
    s.removed_unused_vertices = mesh.positions.len() - s.welded_vertices - positions.len();

    // 5-7. Orientation, gaps in the surface, inverted solids. A face's openings are edges of it like its outline (the faces
    // filling them meet it there), and a face turned round turns its openings round with it.
    s.reoriented_faces = make_consistent(&mut faces, &mut holes);
    s.filled_holes = fill_holes(&positions, &mut faces, &mut holes, tol);
    s.inverted_solids_flipped = fix_inverted(&positions, &mut faces, &mut holes);

    // the faces that stay keep their identity, paint, Hide flag and layer (the faces filling holes come after them, with none)
    let mut out = Mesh { positions, faces, lines, seams, layers_off: mesh.layers_off.clone(), ..Mesh::default() };
    for (v, id) in vertex_ids.into_iter().enumerate() {
        out.set_vertex_id(v as u32, id);
    }
    for (i, &o) in src.iter().enumerate() {
        out.set_face_id(i, mesh.face_id(o));
        out.set_color(i, mesh.color_of(o));
        out.set_hidden(i, mesh.hide_flag(o));
        out.set_layer(i, mesh.layer_of(o));
    }
    out.hidden_edges = mesh.hidden_edges.iter().filter_map(|&e| pair(e)).collect();
    out.edge_layers = mesh.edge_layers.iter().filter_map(|&(e, l)| pair(e).map(|e| (e, l))).collect();
    out.edge_colors = mesh.edge_colors.iter().filter_map(|&(e, c)| pair(e).map(|e| (e, c))).collect();
    for (i, h) in holes.into_iter().enumerate() {
        out.set_holes(i, h);
    }
    (out, s)
}

/// Tools > Repair Solid: [`repair`] at ten times the mesh's own tolerance (imports, STL in particular, are rougher than a
/// model drawn here), then the faces in one plane merged, so an import's triangle pairs become the faces they were drawn as.
/// What [`repair`] keeps of each face (identity, paint, Hide flag, layer) the merge keeps too.
pub fn repair_solid(mesh: &Mesh) -> (Mesh, RepairSummary) {
    let (fixed, summary) = repair(mesh, mesh.tolerance() * 10.0);
    let (merged, _) = crate::merge::merge_coplanar(&fixed, fixed.tolerance() * 10.0);
    (merged, summary)
}

/// Every edge of face `f`, its outline's and its openings', each as its ring runs.
fn face_edges<'a>(faces: &'a [Vec<u32>], holes: &'a [Vec<Vec<u32>>], f: usize) -> impl Iterator<Item = (u32, u32)> + 'a {
    ring_edges(&faces[f]).chain(holes.get(f).into_iter().flatten().flat_map(|h| ring_edges(h)))
}

/// Turns face `f` round, its openings with it.
fn reverse_face(faces: &mut [Vec<u32>], holes: &mut [Vec<Vec<u32>>], f: usize) {
    faces[f].reverse();
    for h in holes.get_mut(f).into_iter().flatten() {
        h.reverse();
    }
}

fn edge_faces(faces: &[Vec<u32>], holes: &[Vec<Vec<u32>>]) -> HashMap<(u32, u32), Vec<usize>> {
    let mut adj: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for fi in 0..faces.len() {
        for (a, b) in face_edges(faces, holes, fi) {
            adj.entry(key(a, b)).or_default().push(fi);
        }
    }
    adj
}

/// Flood-fills across manifold edges so neighbouring faces agree on direction.
/// Each connected piece keeps the winding of its lowest-numbered face.
fn make_consistent(faces: &mut [Vec<u32>], holes: &mut [Vec<Vec<u32>>]) -> usize {
    let adj = edge_faces(faces, holes);
    let mut visited = vec![false; faces.len()];
    let mut flipped = 0;
    for start in 0..faces.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut queue = VecDeque::from([start]);
        while let Some(f) = queue.pop_front() {
            let edges: Vec<(u32, u32)> = face_edges(faces, holes, f).collect();
            for (a, b) in edges {
                let Some(list) = adj.get(&key(a, b)) else { continue };
                if list.len() != 2 {
                    continue;
                }
                let g = if list[0] == f { list[1] } else { list[0] };
                if g == f || visited[g] {
                    continue;
                }
                visited[g] = true;
                // f runs a->b, so g must run b->a.
                if face_edges(faces, holes, g).any(|e| e == (a, b)) {
                    reverse_face(faces, holes, g);
                    flipped += 1;
                }
                queue.push_back(g);
            }
        }
    }
    flipped
}

/// Takes out stray faces (a fin, a wall inside a solid) while an edge has more than two. Of the strays the one with the most
/// non-manifold edges goes first, then the one with the most open edges (a fin hangs by one edge and is open elsewhere), then
/// the later one. Edges where only real surface faces meet are left for [`inspect`] to report.
fn drop_non_manifold(faces: &mut Vec<Vec<u32>>, holes: &mut Vec<Vec<Vec<u32>>>, src: &mut Vec<usize>) -> usize {
    let adj = edge_faces(faces, holes);
    let mut count: HashMap<(u32, u32), usize> = adj.iter().map(|(&e, f)| (e, f.len())).collect();
    let mut bad: BTreeSet<(u32, u32)> = count.iter().filter(|&(_, &n)| n > 2).map(|(&e, _)| e).collect();
    let mut alive = vec![true; faces.len()];
    let mut removed = 0;
    while !bad.is_empty() {
        // A face is a stray when it has an open edge (a fin) or every edge of it is non-manifold (a wall inside a solid).
        // Any other face is part of a real surface (two solids sharing an edge): it is never guessed away.
        let score = |f: usize| {
            let edges: Vec<_> = face_edges(faces, holes, f).map(|(a, b)| key(a, b)).collect();
            let nm = edges.iter().filter(|e| count[e] > 2).count();
            let open = edges.iter().filter(|e| count[e] == 1).count();
            (open > 0 || nm == edges.len(), nm, open, f)
        };
        let Some((true, .., worst)) = bad.iter().flat_map(|e| &adj[e]).copied().filter(|&f| alive[f]).map(score).max() else {
            break;
        };
        alive[worst] = false;
        removed += 1;
        for (a, b) in face_edges(faces, holes, worst) {
            let k = key(a, b);
            let n = count.get_mut(&k).expect("counted");
            *n -= 1;
            if *n <= 2 {
                bad.remove(&k);
            }
        }
    }
    let mut keep = alive.iter();
    faces.retain(|_| *keep.next().expect("one each"));
    let mut keep = alive.iter();
    holes.retain(|_| *keep.next().expect("one each"));
    let mut keep = alive.iter();
    src.retain(|_| *keep.next().expect("one each"));
    removed
}

/// Closes boundary loops: a flat one with a polygon, any other one with triangles cut by ear clipping in the loop's own plane. A
/// loop that touches itself at a vertex (two holes meeting at a corner) is cut into the loops it is made of.
fn fill_holes(positions: &[[f64; 3]], faces: &mut Vec<Vec<u32>>, holes: &mut Vec<Vec<Vec<u32>>>, tol: f64) -> usize {
    let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
    for f in 0..faces.len() {
        for e in face_edges(faces, holes, f) {
            *directed.entry(e).or_default() += 1;
        }
    }
    // Boundary edges: used once and with no partner running the other way.
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut starts: Vec<(u32, u32)> =
        directed.iter().filter(|&(&(a, b), &n)| n == 1 && !directed.contains_key(&(b, a))).map(|(&e, _)| e).collect();
    starts.sort_unstable();
    for &(a, b) in &starts {
        next.entry(a).or_default().push(b);
    }

    let mut done: HashSet<(u32, u32)> = HashSet::new();
    let mut loops: Vec<Vec<u32>> = Vec::new();
    for &(a0, _) in &starts {
        // walk on along unused boundary edges; arriving at a vertex already on the walk closes a loop
        let (mut path, mut cur) = (vec![a0], a0);
        while let Some(&b) = next.get(&cur).and_then(|n| n.iter().find(|&&b| !done.contains(&(cur, b)))) {
            done.insert((cur, b));
            if let Some(k) = path.iter().position(|&v| v == b) {
                loops.push(path.split_off(k));
            }
            path.push(b);
            cur = b;
        }
    }

    let mut filled = 0;
    for mut ring in loops {
        if ring.len() < 3 {
            continue;
        }
        // The existing surface runs along the loop; the patch must run against it.
        ring.reverse();
        if is_planar(positions, &ring, tol) {
            faces.push(ring);
        } else {
            faces.extend(triangulate(positions, &ring).into_iter().map(|t| t.to_vec()));
        }
        // the patches have no openings of their own
        holes.resize(faces.len(), Vec::new());
        filled += 1;
    }
    filled
}

fn is_planar(positions: &[[f64; 3]], ring: &[u32], tol: f64) -> bool {
    let mut n = [0.0f64; 3];
    for (a, b) in ring_edges(ring) {
        let (a, b) = (positions[a as usize], positions[b as usize]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let len = dot(n, n).sqrt();
    if len == 0.0 {
        return false;
    }
    let n = [n[0] / len, n[1] / len, n[2] / len];
    let p0 = positions[ring[0] as usize];
    ring.iter().all(|&v| {
        let p = positions[v as usize];
        dot(n, [p[0] - p0[0], p[1] - p0[1], p[2] - p0[2]]).abs() <= tol * 10.0
    })
}

/// Flips every closed connected piece whose signed volume is negative.
fn fix_inverted(positions: &[[f64; 3]], faces: &mut [Vec<u32>], holes: &mut [Vec<Vec<u32>>]) -> usize {
    let adj = edge_faces(faces, holes);
    let mut visited = vec![false; faces.len()];
    let mut flipped = 0;
    for start in 0..faces.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let (mut component, mut queue) = (vec![start], VecDeque::from([start]));
        while let Some(f) = queue.pop_front() {
            for (a, b) in face_edges(faces, holes, f) {
                for &g in adj.get(&key(a, b)).into_iter().flatten() {
                    if !visited[g] {
                        visited[g] = true;
                        component.push(g);
                        queue.push_back(g);
                    }
                }
            }
        }
        let closed = component.iter().all(|&f| face_edges(faces, holes, f).all(|(a, b)| adj.get(&key(a, b)).map_or(0, Vec::len) == 2));
        // an opening is wound the other way round from its face: its share takes the opening's volume back off
        let volume: f64 = component
            .iter()
            .map(|&f| {
                face_volume(positions, &faces[f]) + holes.get(f).into_iter().flatten().map(|h| face_volume(positions, h)).sum::<f64>()
            })
            .sum();
        if closed && volume < 0.0 {
            for f in component {
                reverse_face(faces, holes, f);
            }
            flipped += 1;
        }
    }
    flipped
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: f64 = DEFAULT_TOLERANCE;

    fn cube() -> Mesh {
        let mut m = Mesh::new();
        for z in [0.0, 1.0] {
            for y in [0.0, 1.0] {
                for x in [0.0, 1.0] {
                    m.add_vertex([x, y, z]);
                }
            }
        }
        for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            m.add_face(f.to_vec());
        }
        m
    }

    #[test]
    fn clean_cube_is_a_solid() {
        let r = inspect(&cube(), TOL);
        assert!(r.is_solid(), "{:?}", r.issues);
        assert!((r.volume.unwrap() - 1.0).abs() < 1e-5);
        assert!(r.flagged_faces().is_empty());
    }

    #[test]
    fn missing_face_shows_four_borders() {
        let mut m = cube();
        m.faces.remove(1);
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::SurfaceBorder), 4);
        assert!(!r.is_solid());
        assert!(r.volume.is_none());
    }

    #[test]
    fn flipped_face_is_inconsistent_winding() {
        let mut m = cube();
        m.faces[1].reverse();
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::InconsistentWinding), 4);
    }

    #[test]
    fn inverted_cube_detected_and_fixed() {
        let mut m = cube();
        m.faces.iter_mut().for_each(|f| f.reverse());
        assert_eq!(inspect(&m, TOL).count(IssueKind::InvertedSolid), 1);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.inverted_solids_flipped, 1);
        assert!(inspect(&fixed, TOL).is_solid());
        assert!((signed_volume(&fixed) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn internal_face_is_non_manifold() {
        let mut m = cube();
        m.faces.push(vec![0, 1, 3, 2]); // shares edges, forms a third face on some edges
        m.faces.push(vec![0, 3, 7]);
        let r = inspect(&m, TOL);
        assert!(r.count(IssueKind::NonManifoldEdge) > 0);
    }

    #[test]
    fn duplicate_and_zero_area_faces() {
        let mut m = cube();
        m.faces.push(m.faces[0].clone());
        m.faces.push(vec![0, 1, 1]);
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::DuplicateFace), 1);
        assert_eq!(r.count(IssueKind::ZeroAreaFace), 1);
    }

    #[test]
    fn short_edge_unused_and_coincident_vertices() {
        let mut m = cube();
        m.add_vertex([0.00001, 0.0, 0.0]); // unused, and coincident with vertex 0
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::UnusedVertex), 1);
        assert_eq!(r.count(IssueKind::CoincidentVertices), 1);
        assert!(r.is_solid(), "these do not break the solid");

        let mut s = Mesh::new();
        let (a, b, c) = (s.add_vertex([0.0; 3]), s.add_vertex([0.00001, 0.0, 0.0]), s.add_vertex([0.0, 1.0, 0.0]));
        s.add_face(vec![a, b, c]);
        assert!(inspect(&s, TOL).count(IssueKind::ShortEdge) > 0);
    }

    #[test]
    fn repair_fixes_everything_it_can_in_one_pass() {
        let mut m = cube();
        m.faces[2].reverse(); // flipped face
        m.faces.remove(1); // hole in the top
        m.faces.push(m.faces[0].clone()); // duplicate
        m.faces.push(vec![0, 1, 1]); // degenerate
        m.add_vertex([9.0, 9.0, 9.0]); // unused
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_duplicate_faces, 1);
        assert_eq!(s.removed_degenerate_faces, 1);
        assert_eq!(s.removed_unused_vertices, 1);
        assert_eq!(s.reoriented_faces, 1);
        assert_eq!(s.filled_holes, 1);
        let r = inspect(&fixed, TOL);
        assert!(r.is_solid(), "{:?}", r.issues);
        assert!((r.volume.unwrap() - 1.0).abs() < 1e-5);
        assert_eq!(fixed.positions.len(), 8);
    }

    #[test]
    fn repair_welds_unwelded_vertices_into_a_solid() {
        // Every face has its own vertices, like a raw STL export.
        let c = cube();
        let mut m = Mesh::new();
        for f in &c.faces {
            let ring: Vec<u32> = f.iter().map(|&v| m.add_vertex(c.positions[v as usize])).collect();
            m.add_face(ring);
        }
        assert_eq!(inspect(&m, TOL).count(IssueKind::SurfaceBorder), 24);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.welded_vertices, 16);
        assert!(inspect(&fixed, TOL).is_solid());
        assert_eq!(fixed.positions.len(), 8);
    }

    #[test]
    fn clean_mesh_needs_no_repair() {
        let (fixed, s) = repair(&cube(), TOL);
        assert!(!s.changed_anything(), "{s:?}");
        assert_eq!(fixed, cube());
    }

    #[test]
    fn vertices_across_a_cell_border_are_coincident_and_welded() {
        // 0.4 and 0.6 tolerances apart, either side of a rounding border
        let mut m = cube();
        m.add_vertex([0.4 * TOL, 0.0, 0.0]);
        m.add_vertex([0.9 * TOL, 0.0, 0.0]);
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::CoincidentVertices), 1);
        assert_eq!(r.issues.iter().find(|i| i.kind == IssueKind::CoincidentVertices).unwrap().vertices, vec![0, 8, 9]);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.welded_vertices, 2);
        assert_eq!(fixed.positions.len(), 8);

        let mut border = Mesh::new();
        border.add_vertex([0.4999 * TOL, 0.0, 0.0]);
        border.add_vertex([0.5001 * TOL, 0.0, 0.0]);
        assert_eq!(inspect(&border, TOL).count(IssueKind::CoincidentVertices), 1);
    }

    #[test]
    fn stray_edge_is_reported_and_repair_keeps_it() {
        let mut m = cube();
        m.lines.push([0, 1]); // along a face edge: not stray
        m.lines.push([0, 7]); // through the inside
        m.lines.push([3, 3]);
        let v = m.add_vertex([5.0, 5.0, 5.0]);
        m.lines.push([7, v]); // a line still being drawn, out to a point of its own
        m.lines.push([v, 7]); // the same line again
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::StrayEdge), 4);
        assert!(r.is_solid(), "a stray line alone does not break the solid");
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_lines, 2, "the line to a point and the repeated one");
        assert_eq!(fixed.lines, vec![[0, 1], [0, 7], [7, 8]]);
        assert_eq!(fixed.positions[8], [5.0, 5.0, 5.0], "the loose line's own end is kept");
        assert_eq!(s.removed_unused_vertices, 0);
    }

    #[test]
    fn repair_welds_the_seams_hidden_edges_and_edge_colours() {
        let mut m = cube();
        let w = m.add_vertex([1.0, 0.0, 0.0]); // vertex 1 again
        m.seams.push([0, w]);
        m.hidden_edges.push([0, w]);
        m.edge_layers.push(([w, 3], 2));
        m.edge_colors.push(([3, w], [0, 0, 255]));
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.welded_vertices, 1);
        assert_eq!(fixed.seams, vec![[0, 1]]);
        assert!(fixed.edge_hide_flag(0, 1));
        assert_eq!(fixed.edge_layer(1, 3), 2);
        assert_eq!(fixed.edge_color(1, 3), Some([0, 0, 255]));
    }

    #[test]
    fn repair_keeps_paint_hide_and_layers_of_the_faces_it_keeps() {
        let mut m = cube();
        for f in 0..6 {
            m.set_face_id(f, 100 + f as u64);
        }
        let red = crate::mesh::Paint::from([200, 10, 10]);
        m.set_color(2, Some(red));
        m.set_hidden(3, true);
        m.set_layer(4, 2);
        m.layers_off = vec![3];
        m.faces.insert(0, vec![0, 1, 1]); // a degenerate face first: every kept face moves down one
        m.face_ids.insert(0, 0);
        m.colors.insert(0, None);
        m.hidden.insert(0, false);
        m.face_layers.insert(0, 0);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_degenerate_faces, 1);
        let at = |id: u64| (0..fixed.faces.len()).find(|&f| fixed.face_id(f) == id).expect("the face is kept");
        assert_eq!(fixed.color_of(at(102)), Some(red));
        assert!(fixed.hide_flag(at(103)));
        assert_eq!(fixed.layer_of(at(104)), 2);
        assert_eq!(fixed.color_of(at(100)), None);
        assert!(!fixed.hide_flag(at(100)));
        assert_eq!(fixed.layer_of(at(100)), 0);
        assert_eq!(fixed.layers_off, vec![3]);
    }

    #[test]
    fn repair_solid_keeps_a_hidden_face_hidden() {
        // a box drawn as a model, its top hidden; then the top split in two triangles and a side left open (as an import
        // could have it): Repair Solid fills the side, joins the triangles again, and the top is still hidden
        let mut model = crate::Model::new();
        model.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        model.push_pull(0, 1.0).unwrap();
        let top = (0..model.mesh().face_count()).find(|&f| model.mesh().face_normal(f)[2] > 0.9).unwrap();
        let top_id = model.mesh().face_id(top);
        model.hide(&[top], &[], &[]).unwrap();
        let mut mesh = model.mesh().to_mesh();
        let side = (0..mesh.faces.len()).find(|&f| f != top && !mesh.hide_flag(f)).unwrap();
        let ring = mesh.faces[top].clone();
        mesh.faces[top] = vec![ring[0], ring[1], ring[2]];
        mesh.faces.push(vec![ring[0], ring[2], ring[3]]);
        mesh.set_hidden(mesh.faces.len() - 1, true);
        mesh.remove_face(side);
        let (fixed, s) = repair_solid(&mesh);
        assert!(s.changed_anything() && s.filled_holes == 1, "{s:?}");
        let h = crate::HalfEdgeMesh::from_mesh(&fixed).unwrap();
        model.set_mesh(h);
        let after = model.mesh().to_mesh();
        assert_eq!(after.faces.len(), 6, "the top's halves are one face again");
        let hidden: Vec<usize> = (0..after.faces.len()).filter(|&f| after.hide_flag(f)).collect();
        assert_eq!(hidden.len(), 1);
        assert!(model.mesh().face_normal(hidden[0])[2] > 0.9, "the top");
        assert_eq!(after.face_id(hidden[0]), top_id, "and still that face");
        assert!(inspect(&after, TOL).is_solid());
    }

    #[test]
    fn repair_leaves_a_solid_with_an_opening_in_a_face_as_it_is() {
        // a 4 x 4 x 2 box with a square drawn on its top: the top has an opening, the square fills it
        let mut m = crate::Model::new();
        m.add_rectangle([0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
        m.push_pull(0, 2.0).unwrap();
        let sq = [[1.0, 1.0, 2.0], [3.0, 1.0, 2.0], [3.0, 3.0, 2.0], [1.0, 3.0, 2.0]];
        let mut inner = None;
        for i in 0..4 {
            inner = m.add_line(sq[i], sq[(i + 1) % 4]).unwrap();
        }
        // then the square pushed in: a pocket, its walls meeting the top along the opening
        for depth in [None, Some(-1.0)] {
            if let Some(d) = depth {
                m.push_pull(inner.unwrap(), d).unwrap();
            }
            let mesh = m.mesh().to_mesh();
            assert_eq!(mesh.holes.iter().map(Vec::len).sum::<usize>(), 1, "the top has one opening");
            let (fixed, s) = repair(&mesh, TOL);
            assert!(!s.changed_anything(), "{depth:?}: {s:?}");
            assert!(crate::HalfEdgeMesh::from_mesh(&fixed).is_ok(), "{depth:?}: still a mesh the model takes");
        }
    }

    #[test]
    fn repair_turns_a_face_with_an_opening_round_with_its_opening() {
        let mut m = crate::Model::new();
        m.add_rectangle([0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
        m.push_pull(0, 2.0).unwrap();
        let sq = [[1.0, 1.0, 2.0], [3.0, 1.0, 2.0], [3.0, 3.0, 2.0], [1.0, 3.0, 2.0]];
        for i in 0..4 {
            m.add_line(sq[i], sq[(i + 1) % 4]).unwrap();
        }
        let mut mesh = m.mesh().to_mesh();
        let top = (0..mesh.faces.len()).find(|&f| !mesh.holes_of(f).is_empty()).unwrap();
        // the top turned round, its opening with it, as an import might have it
        mesh.faces[top].reverse();
        let mut hs = mesh.holes_of(top).to_vec();
        hs.iter_mut().for_each(|h| h.reverse());
        mesh.set_holes(top, hs);
        let (fixed, s) = repair(&mesh, TOL);
        assert_eq!((s.reoriented_faces, s.filled_holes), (1, 0), "{s:?}");
        let h = crate::HalfEdgeMesh::from_mesh(&fixed).expect("a mesh the model takes");
        assert!(h.is_closed());
        assert!((h.signed_volume() - 32.0).abs() < 1e-9);
    }

    /// Unit cubes at the origin and at (1, 1, 0): they share only the vertical edge x = y = 1, where four faces meet.
    fn two_cubes_on_an_edge() -> Mesh {
        let mut m = Mesh::new();
        let vid = |m: &mut Mesh, p: [f64; 3]| match m.positions.iter().position(|&q| q == p) {
            Some(i) => i as u32,
            None => m.add_vertex(p),
        };
        for o in [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]] {
            let c: Vec<u32> =
                (0..8).map(|i| vid(&mut m, [o[0] + (i & 1) as f64, o[1] + ((i >> 1) & 1) as f64, o[2] + (i >> 2) as f64])).collect();
            for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
                m.add_face(f.iter().map(|&i| c[i]).collect());
            }
        }
        m
    }

    #[test]
    fn repair_does_not_guess_between_real_solid_faces() {
        let m = two_cubes_on_an_edge();
        assert_eq!(inspect(&m, TOL).count(IssueKind::NonManifoldEdge), 1);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_non_manifold_faces, 0, "every face at the edge belongs to a cube");
        assert_eq!(s.filled_holes, 0);
        assert_eq!(fixed.faces.len(), 12);
        assert_eq!(inspect(&fixed, TOL).count(IssueKind::NonManifoldEdge), 1, "left for the inspector to report");
    }

    #[test]
    fn repair_takes_a_wall_out_of_the_inside_of_a_solid() {
        // a 2 x 1 x 1 box whose long sides are split at x = 1, and a wall across it there
        let mut m = Mesh::new();
        for z in [0.0, 1.0] {
            for y in [0.0, 1.0] {
                for x in [0.0, 1.0, 2.0] {
                    m.add_vertex([x, y, z]);
                }
            }
        }
        // vertex (x, y, z) = 3 * (2z + y) + x
        let v = |x: u32, y: u32, z: u32| 3 * (2 * z + y) + x;
        for x in 0..2 {
            m.add_face(vec![v(x, 0, 0), v(x, 1, 0), v(x + 1, 1, 0), v(x + 1, 0, 0)]); // bottom
            m.add_face(vec![v(x, 0, 1), v(x + 1, 0, 1), v(x + 1, 1, 1), v(x, 1, 1)]); // top
            m.add_face(vec![v(x, 0, 0), v(x + 1, 0, 0), v(x + 1, 0, 1), v(x, 0, 1)]); // front
            m.add_face(vec![v(x, 1, 0), v(x, 1, 1), v(x + 1, 1, 1), v(x + 1, 1, 0)]);
            // back
        }
        m.add_face(vec![v(0, 0, 0), v(0, 0, 1), v(0, 1, 1), v(0, 1, 0)]); // the end at x = 0
        m.add_face(vec![v(2, 0, 0), v(2, 1, 0), v(2, 1, 1), v(2, 0, 1)]); // the end at x = 2
        m.add_face(vec![v(1, 0, 0), v(1, 1, 0), v(1, 1, 1), v(1, 0, 1)]); // the wall inside
        assert_eq!(inspect(&m, TOL).count(IssueKind::NonManifoldEdge), 4);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_non_manifold_faces, 1);
        let r = inspect(&fixed, TOL);
        assert!(r.is_solid(), "{:?}", r.issues);
        assert!((r.volume.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn repair_takes_a_fin_off_a_solid() {
        let mut m = cube();
        let v = m.add_vertex([0.5, -1.0, 0.0]);
        m.add_face(vec![0, 1, v]); // a third face on the edge 0-1
        assert_eq!(inspect(&m, TOL).count(IssueKind::NonManifoldEdge), 1);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.removed_non_manifold_faces, 1);
        let r = inspect(&fixed, TOL);
        assert!(r.is_solid(), "{:?}", r.issues);
        assert_eq!(fixed.faces.len(), 6);
        assert!((r.volume.unwrap() - 1.0).abs() < 1e-9);
    }

    /// Two unit cubes meeting at one corner, each missing its top or bottom face there: the openings touch at that corner.
    fn two_cubes_pinched() -> Mesh {
        let mut m = Mesh::new();
        let vid = |m: &mut Mesh, p: [f64; 3]| match m.positions.iter().position(|&q| q == p) {
            Some(i) => i as u32,
            None => m.add_vertex(p),
        };
        for o in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]] {
            let c: Vec<u32> =
                (0..8).map(|i| vid(&mut m, [o[0] + (i & 1) as f64, o[1] + ((i >> 1) & 1) as f64, o[2] + (i >> 2) as f64])).collect();
            for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
                m.add_face(f.iter().map(|&i| c[i]).collect());
            }
        }
        // drop the first cube's top (z = 1) and the second cube's bottom (z = 1)
        m.faces.remove(6);
        m.faces.remove(0);
        m
    }

    #[test]
    fn repair_fills_two_holes_that_touch_at_a_corner() {
        let m = two_cubes_pinched();
        assert_eq!(inspect(&m, TOL).count(IssueKind::SurfaceBorder), 8);
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.filled_holes, 2);
        let r = inspect(&fixed, TOL);
        assert!(r.is_solid(), "{:?}", r.issues);
        assert!((r.volume.unwrap() - 2.0).abs() < 1e-9);
    }

    /// A 4 x 4 square in z = 0 facing up, with openings given by their corners (each a vertex of its own).
    fn square_with(holes: &[&[[f64; 2]]]) -> Mesh {
        let mut m = Mesh::new();
        for [x, y] in [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]] {
            m.add_vertex([x, y, 0.0]);
        }
        m.add_face(vec![0, 1, 2, 3]);
        let hs = holes.iter().map(|h| h.iter().map(|&[x, y]| m.add_vertex([x, y, 0.0])).collect()).collect();
        m.set_holes(0, hs);
        m
    }

    #[test]
    fn a_face_whose_opening_crosses_or_lies_outside_its_outline_is_tangled() {
        // DAE-97: each opening wound clockwise (against the outline) unless said
        let inside: &[[f64; 2]] = &[[1.0, 1.0], [1.0, 2.0], [2.0, 2.0], [2.0, 1.0]];
        assert_eq!(inspect(&square_with(&[inside]), TOL).count(IssueKind::TangledFace), 0, "an opening inside it");
        let cases: [(&str, &[&[[f64; 2]]]); 7] = [
            ("an opening across the outline", &[&[[3.0, 1.0], [3.0, 2.0], [5.0, 2.0], [5.0, 1.0]]]),
            ("an opening outside it", &[&[[5.0, 1.0], [5.0, 2.0], [6.0, 2.0], [6.0, 1.0]]]),
            ("an opening along an edge of the outline", &[&[[1.0, 0.0], [1.0, 1.0], [2.0, 1.0], [2.0, 0.0]]]),
            ("an opening wound the outline's way", &[&[[1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]]]),
            ("two openings overlapping", &[inside, &[[1.5, 1.5], [1.5, 2.5], [2.5, 2.5], [2.5, 1.5]]]),
            (
                "an opening inside another",
                &[&[[1.0, 1.0], [1.0, 3.0], [3.0, 3.0], [3.0, 1.0]], &[[1.5, 1.5], [1.5, 2.0], [2.0, 2.0], [2.0, 1.5]]],
            ),
            (
                "an opening inside another, given first, past one beside them",
                &[
                    &[[2.0, 2.0], [2.0, 2.5], [2.5, 2.5], [2.5, 2.0]],
                    &[[0.5, 0.5], [0.5, 1.0], [1.0, 1.0], [1.0, 0.5]],
                    &[[1.5, 1.5], [1.5, 3.5], [3.5, 3.5], [3.5, 1.5]],
                ],
            ),
        ];
        for (what, holes) in cases {
            let m = square_with(holes);
            let r = inspect(&m, TOL);
            assert_eq!(r.count(IssueKind::TangledFace), 1, "{what}");
            assert!(!r.is_solid() && r.flagged_faces() == vec![0], "{what} breaks the solid: {:?}", r.issues);
            assert!(r.summary().contains(IssueKind::TangledFace.label()), "{what}: {}", r.summary());
            // no fix is clear: repair leaves it for the inspector to report
            assert_eq!(inspect(&repair(&m, TOL).0, TOL).count(IssueKind::TangledFace), 1, "{what}, repaired");
        }
    }

    #[test]
    fn openings_touching_each_other_or_the_outline_at_a_corner_they_share_are_not_tangled() {
        let mut m = square_with(&[&[[1.0, 1.0], [1.0, 2.0], [2.0, 2.0], [2.0, 1.0]]]);
        // a triangle on the first opening's corner (2, 2), and one on the outline's corner (4, 0)
        let (a, b) = (m.add_vertex([3.0, 3.0, 0.0]), m.add_vertex([3.0, 2.0, 0.0]));
        let (c, d) = (m.add_vertex([3.5, 0.2, 0.0]), m.add_vertex([3.8, 0.5, 0.0]));
        let mut holes = m.holes_of(0).to_vec();
        holes.push(vec![6, a, b]);
        holes.push(vec![1, c, d]);
        m.set_holes(0, holes);
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::TangledFace), 0, "{:?}", r.issues);
    }

    /// How many tangled faces inspect finds in one face in z = 0, its outline the corners `ring` of `pts`.
    fn tangled_in(pts: &[[f64; 2]], ring: Vec<u32>) -> usize {
        let mut m = Mesh::new();
        for &[x, y] in pts {
            m.add_vertex([x, y, 0.0]);
        }
        m.add_face(ring);
        let r = inspect(&m, TOL);
        assert_eq!(r.count(IssueKind::ZeroAreaFace), 0, "a face with an area: {:?}", r.issues);
        r.count(IssueKind::TangledFace)
    }

    #[test]
    fn a_face_crossing_itself_folding_back_or_passing_a_corner_twice_is_tangled() {
        assert_eq!(tangled_in(&[[0.0, 0.0], [4.0, 0.0], [0.0, 3.0], [1.0, 4.0]], vec![0, 1, 2, 3]), 1, "an outline crossing itself");
        let eight = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0], [0.0, 2.0]];
        assert_eq!(tangled_in(&eight, vec![0, 1, 2, 3, 4, 5, 2, 6]), 1, "an outline through one corner twice");
        // DAE-97 review: out from the square's top along a line and straight back, to a corner of its own at the same point
        let needle = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [2.0, 4.0], [2.0, 6.0], [2.0, 4.0], [0.0, 4.0]];
        assert_eq!(tangled_in(&needle, (0..7).collect()), 1, "a needle");
        // the same into the square, its tip two corners at one point
        let slit = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [2.0, 4.0], [2.0, 2.0], [2.0, 2.0], [2.0, 4.0], [0.0, 4.0]];
        assert_eq!(tangled_in(&slit, (0..8).collect()), 1, "a needle with a blunt tip");
        assert_eq!(tangled_in(&[[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]], vec![0, 1, 2, 3]), 0, "a square");
        // a corner a short edge away from the next: a short edge, not a tangle
        let short = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [0.0, 4.0 - 0.5 * TOL]];
        assert_eq!(tangled_in(&short, vec![0, 1, 2, 3, 4]), 0, "a short edge");
        // nor two corners at one point, the edge between them of no length and its way any at all (here back up the side)
        let d = 0.5e-3 * TOL;
        let one_point = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [d, 4.0 + d]];
        assert_eq!(tangled_in(&one_point, vec![0, 1, 2, 3, 4]), 0, "two corners at one point");
    }

    #[test]
    fn a_face_thinner_than_the_tolerance_is_a_face_all_the_same_whatever_its_corners() {
        // DAE-97 review: slivers, their sides less than the tolerance apart but not touching
        let h = 0.5 * TOL;
        assert_eq!(tangled_in(&[[0.0, 0.0], [10.0, 0.0], [5.0, h]], vec![0, 1, 2]), 0, "a sliver of three corners");
        assert_eq!(tangled_in(&[[0.0, 0.0], [10.0, 0.0], [10.0, h], [0.0, h]], vec![0, 1, 2, 3]), 0, "a sliver of four");
        assert_eq!(tangled_in(&[[0.0, 0.0], [10.0, 0.0], [11.0, h], [1.0, h]], vec![0, 1, 2, 3]), 0, "a sliver of four, leaning");
        // under a thousandth of the tolerance apart, its sides touch: a needle, of three corners or four
        let h = 0.5e-3 * TOL;
        assert_eq!(tangled_in(&[[0.0, 0.0], [10.0, 0.0], [5.0, h]], vec![0, 1, 2]), 1, "a needle of three corners");
        assert_eq!(tangled_in(&[[0.0, 0.0], [10.0, 0.0], [11.0, h], [1.0, h]], vec![0, 1, 2, 3]), 1, "a needle of four");
    }

    #[test]
    fn a_bent_concave_hole_is_filled_without_folding_over() {
        // an L-shaped prism, open on top, one top corner lifted so the opening is not flat; the ring starts at a corner the
        // old fan from the first vertex folded over
        let l = [[2.0, 0.0], [2.0, 1.0], [1.0, 1.0], [1.0, 2.0], [0.0, 2.0], [0.0, 0.0]];
        let mut m = Mesh::new();
        for z in [0.0, 1.0] {
            for (i, p) in l.iter().enumerate() {
                let lift = if z == 1.0 && i == 4 { 0.3 } else { 0.0 };
                m.add_vertex([p[0], p[1], z + lift]);
            }
        }
        m.add_face((0..6).rev().collect()); // bottom, facing down
        for i in 0..6u32 {
            let j = (i + 1) % 6;
            m.add_face(vec![i, j, j + 6, i + 6]);
        }
        let before = m.faces.len();
        let (fixed, s) = repair(&m, TOL);
        assert_eq!(s.filled_holes, 1);
        assert!(fixed.faces.len() > before, "cut into triangles");
        // seen from above the patch triangles tile the L (area 3) and none of them runs backwards
        let tris = &fixed.faces[before..];
        let signed: Vec<f64> = tris
            .iter()
            .map(|t| {
                let p = |i: usize| fixed.positions[t[i] as usize];
                ((p(1)[0] - p(0)[0]) * (p(2)[1] - p(0)[1]) - (p(2)[0] - p(0)[0]) * (p(1)[1] - p(0)[1])) / 2.0
            })
            .collect();
        assert!(signed.iter().all(|&a| a > 0.0), "{signed:?}");
        assert!((signed.iter().map(|a| a.abs()).sum::<f64>() - 3.0).abs() < 1e-9);
        assert!(inspect(&fixed, TOL).count(IssueKind::SurfaceBorder) == 0);
    }
}
