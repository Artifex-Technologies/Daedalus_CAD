//! Push/Pull on the faces of a built-up solid (DAE-40, DAE-18, DAE-89): a block on a slab, a pocket in it, pushed back flush
//! or through, and a block wall pushed sideways, onto another block or past the slab's edge. Every case checks the volume,
//! the face and vertex counts, that the mesh is a valid closed solid by its own checks and every face a valid face, and that
//! the pull is one undo step.

use daedalus_core::inspect::{inspect, IssueKind};
use daedalus_core::Model;

const SLAB: f64 = 4.0;

/// A 4 x 4 x 1 slab, and the face on its top.
fn slab() -> (Model, usize) {
    let mut m = Model::new();
    let f = m.add_rectangle([0.0; 3], [SLAB, 0.0, 0.0], [0.0, SLAB, 0.0]).unwrap();
    let top = m.push_pull(f, 1.0).unwrap();
    (m, top)
}

/// The square 1..3 drawn on the slab's top, as the face it closes.
fn square_on_top(m: &mut Model) -> usize {
    rectangle_on_top(m, [1.0, 1.0], [3.0, 3.0])
}

/// The rectangle from corner `lo` to corner `hi` (x, y) drawn on the slab's top, as the face it closes.
fn rectangle_on_top(m: &mut Model, lo: [f64; 2], hi: [f64; 2]) -> usize {
    let r = [[lo[0], lo[1], 1.0], [hi[0], lo[1], 1.0], [hi[0], hi[1], 1.0], [lo[0], hi[1], 1.0]];
    let mut inner = None;
    for i in 0..4 {
        inner = m.add_line(r[i], r[(i + 1) % 4]).unwrap();
    }
    inner.expect("the rectangle closed into a face")
}

/// The face whose normal is `n` and whose plane is at `d` along it and whose outline has `corners` corners, with `holes` holes.
fn find_face(m: &Model, n: [f64; 3], d: f64, holes: usize) -> usize {
    let mesh = m.mesh();
    (0..mesh.face_count())
        .find(|&f| {
            let fn_ = mesh.face_normal(f);
            let v = mesh.face_vertices(f)[0];
            let p = mesh.to_mesh().positions[v as usize];
            let off = p[0] * n[0] + p[1] * n[1] + p[2] * n[2];
            (0..3).all(|i| (fn_[i] - n[i]).abs() < 1e-6) && (off - d).abs() < 1e-6 && mesh.face_holes(f).len() == holes
        })
        .unwrap_or_else(|| panic!("no face with normal {n:?} at {d} with {holes} holes"))
}

/// A valid closed solid by the mesh's own checks: nothing that breaks a solid, no duplicate, zero-area or stray faces, no
/// vertices left over or doubled.
fn assert_valid(m: &Model, volume: f64, faces: usize, vertices: usize) {
    let mesh = m.mesh();
    assert!(mesh.is_closed(), "closed");
    let report = inspect(&mesh.to_mesh(), 1e-6);
    let bad: Vec<_> = report
        .issues
        .iter()
        .filter(|i| {
            matches!(
                i.kind,
                IssueKind::SurfaceBorder
                    | IssueKind::NonManifoldEdge
                    | IssueKind::InconsistentWinding
                    | IssueKind::ZeroAreaFace
                    | IssueKind::DuplicateFace
                    | IssueKind::UnusedVertex
                    | IssueKind::CoincidentVertices
                    | IssueKind::ShortEdge
            )
        })
        .map(|i| format!("{:?} faces {:?} vertices {:?}", i.kind, i.faces, i.vertices))
        .collect();
    assert!(bad.is_empty(), "issues: {bad:?}");
    assert!(report.is_solid(), "a valid solid");
    assert_faces_valid(m);
    assert!((mesh.signed_volume() - volume).abs() < 1e-6, "volume {} not {volume}", mesh.signed_volume());
    assert_eq!(mesh.face_count(), faces, "faces");
    assert_eq!(mesh.vertex_count(), vertices, "vertices");
}

fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// How far point `p` is from the segment `a`-`b`.
fn to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (d, e) = (sub2(b, a), sub2(p, a));
    let t = ((e[0] * d[0] + e[1] * d[1]) / (d[0] * d[0] + d[1] * d[1])).clamp(0.0, 1.0);
    let q = sub2(e, [d[0] * t, d[1] * t]);
    (q[0] * q[0] + q[1] * q[1]).sqrt()
}

/// Whether the segments `a`-`b` and `c`-`d` cross or touch.
fn segments_meet(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let side = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| cross2(sub2(q, p), sub2(r, p));
    let crossed = side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0;
    crossed || [to_segment(c, a, b), to_segment(d, a, b), to_segment(a, c, d), to_segment(b, c, d)].iter().any(|&g| g < 1e-9)
}

/// Twice the area of the ring, positive when it runs counter-clockwise.
fn area2(ring: &[[f64; 2]]) -> f64 {
    (0..ring.len()).map(|i| cross2(ring[i], ring[(i + 1) % ring.len()])).sum()
}

/// Whether `p` lies inside the ring (even-odd).
fn inside2(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut inside = false;
    for i in 0..ring.len() {
        let (u, v) = (ring[i], ring[(i + 1) % ring.len()]);
        if (u[1] > p[1]) != (v[1] > p[1]) && p[0] < u[0] + (p[1] - u[1]) * (v[0] - u[0]) / (v[1] - u[1]) {
            inside = !inside;
        }
    }
    inside
}

/// Every face is one a solid can have, which volume, Euler and the mesh's own checks do not see: no corner twice in a loop,
/// no two edges of its loops crossing or touching but at a corner they share (an outline crossing itself, a hole across the
/// outline), its holes running the other way round from the outline, inside it and outside each other.
fn assert_faces_valid(m: &Model) {
    let mesh = m.mesh().to_mesh();
    for f in 0..mesh.faces.len() {
        let n = m.mesh().face_normal(f);
        // the face's plane in 2D, seen from the side it faces
        let axis = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let u = cross(n, axis);
        let l = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
        let u = u.map(|c| c / l);
        let v = cross(n, u);
        let flat = |i: u32| {
            let p = mesh.positions[i as usize];
            [p[0] * u[0] + p[1] * u[1] + p[2] * u[2], p[0] * v[0] + p[1] * v[1] + p[2] * v[2]]
        };
        let loops: Vec<&Vec<u32>> = mesh.loops(f).collect();
        let mut edges = Vec::new();
        for r in &loops {
            let mut corners = r.to_vec();
            corners.sort_unstable();
            corners.dedup();
            assert_eq!(corners.len(), r.len(), "face {f}: a corner twice in a loop {r:?}");
            edges.extend((0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])));
        }
        for (i, &(a, b)) in edges.iter().enumerate() {
            for &(c, d) in &edges[i + 1..] {
                let shared: Vec<u32> = [a, b].into_iter().filter(|x| *x == c || *x == d).collect();
                assert!(shared.len() < 2, "face {f}: the edge {a}-{b} twice");
                if let [o] = shared[..] {
                    // meeting at that corner only: not running back along each other from it
                    let p = if a == o { b } else { a };
                    let q = if c == o { d } else { c };
                    let (dp, dq) = (sub2(flat(p), flat(o)), sub2(flat(q), flat(o)));
                    let along = dp[0] * dq[0] + dp[1] * dq[1] > 0.0 && cross2(dp, dq).abs() < 1e-9;
                    assert!(!along, "face {f}: the edges {a}-{b} and {c}-{d} overlap");
                } else {
                    assert!(!segments_meet(flat(a), flat(b), flat(c), flat(d)), "face {f}: the edges {a}-{b} and {c}-{d} meet");
                }
            }
        }
        let ring = |r: &[u32]| -> Vec<[f64; 2]> { r.iter().map(|&i| flat(i)).collect() };
        let outline = ring(&mesh.faces[f]);
        assert!(area2(&outline) > 0.0, "face {f}: the outline runs round the face's normal");
        let holes: Vec<Vec<[f64; 2]>> = mesh.holes_of(f).iter().map(|h| ring(h)).collect();
        for (k, h) in holes.iter().enumerate() {
            assert!(area2(h) < 0.0, "face {f}: hole {k} runs the other way round");
            for i in 0..h.len() {
                let (p, q) = (h[i], h[(i + 1) % h.len()]);
                let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
                assert!(inside2(&outline, mid), "face {f}: hole {k} reaches outside the outline");
                for (j, other) in holes.iter().enumerate() {
                    assert!(j == k || !inside2(other, mid), "face {f}: hole {k} reaches into hole {j}");
                }
            }
        }
    }
}

/// The block 1..3 on the slab, 1 high.
fn block() -> (Model, usize) {
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    let top = m.push_pull(inner, 1.0).unwrap();
    assert_valid(&m, 20.0, 11, 16);
    (m, top)
}

/// Undo takes the pull back whole, redo does it again.
fn assert_one_undo_step(m: &mut Model, before: (f64, usize), after: (f64, usize)) {
    assert!(m.undo());
    assert!((m.mesh().signed_volume() - before.0).abs() < 1e-6, "undone to the volume before");
    assert_eq!(m.mesh().face_count(), before.1, "undone to the faces before");
    assert!(m.redo());
    assert!((m.mesh().signed_volume() - after.0).abs() < 1e-6);
    assert_eq!(m.mesh().face_count(), after.1);
}

#[test]
fn block_top_pushed_back_to_the_slab_top_removes_the_block() {
    let (mut m, top) = block();
    m.push_pull(top, -1.0).unwrap();
    assert_valid(&m, 16.0, 6, 8);
    let up = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(up).len(), 4, "the slab top is one plain face again");
    assert_one_undo_step(&mut m, (20.0, 11), (16.0, 6));
}

#[test]
fn block_top_pushed_into_the_slab_makes_a_pocket() {
    let (mut m, top) = block();
    m.push_pull(top, -1.5).unwrap();
    // slab top with a hole, 4 pocket walls, the floor, the 4 sides and the bottom
    assert_valid(&m, 14.0, 11, 16);
    assert_eq!(m.mesh().face_holes(find_face(&m, [0.0, 0.0, 1.0], 1.0, 1)).len(), 1);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    assert_one_undo_step(&mut m, (20.0, 11), (14.0, 11));
}

#[test]
fn pocket_pushed_back_up_flush() {
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    let floor = m.push_pull(inner, -0.5).unwrap();
    assert_valid(&m, 14.0, 11, 16);
    m.push_pull(floor, 0.5).unwrap();
    assert_valid(&m, 16.0, 6, 8);
    let up = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(up).len(), 4);
    assert_one_undo_step(&mut m, (14.0, 11), (16.0, 6));
}

#[test]
fn pocket_pushed_up_past_flush_makes_a_block() {
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    let floor = m.push_pull(inner, -0.5).unwrap();
    m.push_pull(floor, 1.5).unwrap();
    assert_valid(&m, 20.0, 11, 16);
}

#[test]
fn block_wall_pushed_outward_grows_the_block() {
    let (mut m, _) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 0.5).unwrap();
    // the block is 2.5 x 2 x 1 now: the neighbours stretched, no new walls
    assert_valid(&m, 21.0, 11, 16);
    assert_one_undo_step(&mut m, (20.0, 11), (21.0, 11));
}

#[test]
fn block_wall_pushed_inward_shrinks_the_block() {
    let (mut m, _) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, -1.0).unwrap();
    assert_valid(&m, 18.0, 11, 16);
    assert_one_undo_step(&mut m, (20.0, 11), (18.0, 11));
}

#[test]
fn block_wall_pushed_inward_to_the_far_wall_removes_the_block() {
    let (mut m, _) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, -2.0).unwrap();
    assert_valid(&m, 16.0, 6, 8);
}

#[test]
fn slab_top_pushed_down_to_the_bottom_is_refused_or_valid() {
    // the face of a solid pushed through to its opposite face (DAE-18): never a broken mesh
    let (mut m, top) = slab();
    let snapshot = (m.mesh().signed_volume(), m.mesh().face_count());
    match m.push_pull(top, -1.0) {
        Ok(_) => assert_eq!(m.mesh().face_count(), 0, "nothing of the slab is left"),
        Err(_) => assert_eq!((m.mesh().signed_volume(), m.mesh().face_count()), snapshot),
    }
}

#[test]
fn box_pushed_part_way_through_keeps_a_valid_solid() {
    let (mut m, top) = slab();
    m.push_pull(top, -0.4).unwrap();
    assert_valid(&m, 16.0 * 0.6, 6, 8);
    assert_one_undo_step(&mut m, (16.0, 6), (9.6, 6));
}

#[test]
fn box_pulled_up_with_neighbours_stretching() {
    let (mut m, top) = slab();
    m.push_pull(top, 2.0).unwrap();
    assert_valid(&m, 48.0, 6, 8);
}

#[test]
fn face_with_a_hole_pulled_and_pushed() {
    // the slab with the square 1..3 pushed through it: its top is a ring, one face with a hole, the hole's edges on the walls
    // of the tunnel through the slab
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    m.push_pull(inner, -1.0).unwrap();
    let ring = find_face(&m, [0.0, 0.0, 1.0], 1.0, 1);
    // pulled up 1: the sides and the tunnel's walls stretch, nothing new is built. (4 x 4 - 2 x 2) x 2 = 24. Faces: the top
    // and the bottom rings, the 4 sides and the 4 walls of the tunnel: 10. Corners: 8 outside, 8 round the tunnel: 16
    m.push_pull(ring, 1.0).unwrap();
    assert_valid(&m, 24.0, 10, 16);
    // 24 edges and two faces with a hole: 16 - 24 + 10 - 2 = 0, a solid with a tunnel through it
    assert_eq!(m.mesh().euler_characteristic(), 0);
    assert_eq!(m.mesh().face_holes(find_face(&m, [0.0, 0.0, 1.0], 2.0, 1))[0].len(), 4, "the top keeps its square hole");
    assert_one_undo_step(&mut m, (12.0, 10), (24.0, 10));
    // pushed down 1.5, to 0.5 above the bottom: (16 - 4) x 0.5 = 6, the same faces and corners
    let ring = find_face(&m, [0.0, 0.0, 1.0], 2.0, 1);
    m.push_pull(ring, -1.5).unwrap();
    assert_valid(&m, 6.0, 10, 16);
    assert_eq!(m.mesh().euler_characteristic(), 0);
    find_face(&m, [0.0, 0.0, 1.0], 0.5, 1);
    assert_one_undo_step(&mut m, (24.0, 10), (6.0, 10));
}

#[test]
fn a_lone_face_with_a_hole_pulled_makes_a_tube_and_pushed_back_shortens_it() {
    // a 4 x 4 square on the ground with the square 1..3 cut out of it (drawn in, then its face erased)
    let mut m = Model::new();
    m.add_rectangle([0.0; 3], [SLAB, 0.0, 0.0], [0.0, SLAB, 0.0]).unwrap();
    let sq = [[1.0, 1.0, 0.0], [3.0, 1.0, 0.0], [3.0, 3.0, 0.0], [1.0, 3.0, 0.0]];
    let mut inner = None;
    for i in 0..4 {
        inner = m.add_line(sq[i], sq[(i + 1) % 4]).unwrap();
    }
    m.erase_face(inner.expect("the square closed into a face")).unwrap();
    assert_eq!(m.mesh().face_count(), 1);
    assert!(m.mesh().has_holes(0), "a ring");
    // pulled up 1: (4 x 4 - 2 x 2) x 1 = 12. Faces: the ring left on the ground, the ring on top, 4 walls outside and 4 round
    // the hole: 10. Corners: 8 on the ground, 8 on top: 16
    let top = m.push_pull(0, 1.0).unwrap();
    assert_valid(&m, 12.0, 10, 16);
    // 24 edges, two faces with a hole: 16 - 24 + 10 - 2 = 0
    assert_eq!(m.mesh().euler_characteristic(), 0);
    // its top pushed back down 0.75: the walls shrink, (16 - 4) x 0.25 = 3
    m.push_pull(top, -0.75).unwrap();
    assert_valid(&m, 3.0, 10, 16);
    assert_eq!(m.mesh().euler_characteristic(), 0);
    assert_one_undo_step(&mut m, (12.0, 10), (3.0, 10));
}

#[test]
fn concave_face_pushed_back_to_flush() {
    // an L-shaped block on the slab, its top pushed flush again
    let (mut m, _) = slab();
    let l = [[1.0, 1.0, 1.0], [3.0, 1.0, 1.0], [3.0, 2.0, 1.0], [2.0, 2.0, 1.0], [2.0, 3.0, 1.0], [1.0, 3.0, 1.0]];
    let mut inner = None;
    for i in 0..l.len() {
        inner = m.add_line(l[i], l[(i + 1) % l.len()]).unwrap();
    }
    let top = m.push_pull(inner.unwrap(), 1.0).unwrap();
    assert!((m.mesh().signed_volume() - 19.0).abs() < 1e-6);
    m.push_pull(top, -1.0).unwrap();
    assert_valid(&m, 16.0, 6, 8);
}

#[test]
fn box_pushed_past_its_bottom_comes_out_the_other_side() {
    // DAE-18: the whole solid is passed through; it re-forms below, not inside out
    let (mut m, top) = slab();
    m.push_pull(top, -1.5).unwrap();
    assert_valid(&m, 8.0, 6, 8);
    let low = m.mesh().to_mesh().bounds().unwrap();
    assert!((low.0[2] + 0.5).abs() < 1e-9 && low.1[2].abs() < 1e-9, "the box is between z = -0.5 and 0: {low:?}");
    assert_one_undo_step(&mut m, (16.0, 6), (8.0, 6));
}

#[test]
fn pocket_pushed_through_the_slab_makes_a_hole() {
    // DAE-18: the face of a pocket pushed to the opposite face of the slab: a hole right through
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    m.push_pull(inner, -1.0).unwrap();
    // the slab is 1 thick: the floor lay on the slab's bottom, which now has the opening
    assert_valid(&m, 12.0, 10, 16);
    assert_eq!(m.mesh().euler_characteristic(), 0, "a tunnel: a torus");
    assert_one_undo_step(&mut m, (16.0, 7), (12.0, 10));
}

#[test]
fn block_pushed_down_past_the_slab_bottom_is_refused_and_changes_nothing() {
    let (mut m, top) = block();
    let state = (m.mesh().signed_volume(), m.mesh().face_count(), m.mesh().vertex_count());
    assert_eq!(m.push_pull(top, -3.5), Err(daedalus_core::TopologyError::PushedThrough));
    assert_eq!((m.mesh().signed_volume(), m.mesh().face_count(), m.mesh().vertex_count()), state);
}

#[test]
fn block_wall_pushed_flush_with_the_slab_edge_joins_the_slab_side() {
    // DAE-18: the block's +X wall pushed 1, from x = 3 to x = 4, flush with the slab's +X side. Its foot's edge lands on the
    // slab's edge there: the slab's top is open to the edge (a U, no hole) and the two walls in x = 4 are one face
    let (mut m, _) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.0).unwrap();
    // the slab 4 x 4 x 1 = 16 and the block, 3 x 2 x 1 = 6 now (x 1..4, y 1..3): 22. Faces: the slab's bottom and its -X, -Y
    // and +Y sides (4), its top (1), the block's top and its -X, -Y and +Y walls (4), and the block's +X wall and the slab's
    // +X side as one (1): 10. Corners: the slab's 8, 4 round the block's foot and 4 on its top: 16
    assert_valid(&m, 22.0, 10, 16);
    // 24 edges, no hole: 16 - 24 + 10 = 2
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let side = find_face(&m, [1.0, 0.0, 0.0], 4.0, 0);
    assert_eq!(m.mesh().face_vertices(side).len(), 8, "the slab's side with the block's wall standing on it, one face");
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(top).len(), 8, "the slab's top is a U round the block's foot");
    assert_one_undo_step(&mut m, (20.0, 11), (22.0, 10));
}

/// The slab with two blocks on it: A over x 0.5..1.5, y `a_y`, 1 high, and B over x 2.5..3.5, y `b_y`, `b_high` high.
fn two_blocks(a_y: [f64; 2], b_y: [f64; 2], b_high: f64) -> Model {
    let (mut m, _) = slab();
    let a = rectangle_on_top(&mut m, [0.5, a_y[0]], [1.5, a_y[1]]);
    m.push_pull(a, 1.0).unwrap();
    let b = rectangle_on_top(&mut m, [2.5, b_y[0]], [3.5, b_y[1]]);
    m.push_pull(b, b_high).unwrap();
    m
}

#[test]
fn block_wall_pushed_onto_part_of_another_blocks_wall_joins_the_blocks() {
    // DAE-18: A's +X wall (y 1..3) pushed 1 lands on B's -X wall (y 2..3.5) at x = 2.5. Where the two walls lie on each other
    // (y 2..3) both go, the rest of each stays, and the blocks are one piece standing on one opening in the slab's top
    let mut m = two_blocks([1.0, 3.0], [2.0, 3.5], 1.0);
    // 16 + A 1 x 2 x 1 + B 1 x 1.5 x 1 = 19.5; the slab's 6 faces and 5 for each block; 8 corners each
    assert_valid(&m, 19.5, 16, 24);
    let wall = find_face(&m, [1.0, 0.0, 0.0], 1.5, 0);
    let id = m.mesh().face_id(wall);
    m.push_pull(wall, 1.0).unwrap();
    // the slab 16, A 2 x 2 x 1 = 4 now, B 1.5: 21.5. Faces: the slab's 6, A's top and its -X, -Y and +Y walls and what is
    // left of the pushed wall (5), B's top and its +X, -Y and +Y walls and what is left of its -X wall (5): 16. Corners: the
    // slab's 8, 8 round the joined foot, 8 on top: 24
    assert_valid(&m, 21.5, 16, 24);
    // 37 edges and the slab's top with one hole: 24 - 37 + 16 - 1 = 2
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 1);
    assert_eq!(m.mesh().face_holes(top)[0].len(), 8, "the two feet are one opening");
    let left = m.mesh().face_index(id).expect("what is left of the pushed wall keeps its identity");
    assert_eq!(m.mesh().face_vertices(left).len(), 4, "the pushed wall's part y 1..2");
    let b_left = find_face(&m, [-1.0, 0.0, 0.0], -2.5, 0);
    assert_eq!(m.mesh().face_vertices(b_left).len(), 4, "B's wall's part y 3..3.5");
    assert_one_undo_step(&mut m, (19.5, 16), (21.5, 16));
}

#[test]
fn block_wall_pushed_onto_a_taller_blocks_wall_joins_the_blocks() {
    // DAE-18: as above with B 1.5 high: A's wall (y 1..3, z 1..2) lands on B's (y 2..3.5, z 1..2.5); A's top edge crosses B's
    // wall's edge at (2.5, 2, 2), and what is left of B's wall is an L round the part that went
    let mut m = two_blocks([1.0, 3.0], [2.0, 3.5], 1.5);
    // 16 + 2 + 1 x 1.5 x 1.5 = 20.25
    assert_valid(&m, 20.25, 16, 24);
    let wall = find_face(&m, [1.0, 0.0, 0.0], 1.5, 0);
    m.push_pull(wall, 1.0).unwrap();
    // 16 + 4 + 2.25 = 22.25, the same 16 faces. Corners: the slab's 8, 8 round the joined foot, A's top's 4 and the crossing
    // on its edge, B's top's 4: 25
    assert_valid(&m, 22.25, 16, 25);
    // 38 edges, one hole: 25 - 38 + 16 - 1 = 2
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let b_left = find_face(&m, [-1.0, 0.0, 0.0], -2.5, 0);
    assert_eq!(m.mesh().face_vertices(b_left).len(), 6, "an L");
    let a_top = find_face(&m, [0.0, 0.0, 1.0], 2.0, 0);
    assert_eq!(m.mesh().face_vertices(a_top).len(), 5, "A's top meets B's wall from the crossing on");
    assert_one_undo_step(&mut m, (20.25, 16), (22.25, 16));
}

#[test]
fn block_wall_pushed_to_meet_another_block_along_an_edge_only_is_refused_with_the_reason() {
    // A (y 1..2) and B (y 2..3): A's wall pushed to x = 2.5 would touch B's wall along one edge only, where four faces would
    // meet: no valid solid
    let mut m = two_blocks([1.0, 2.0], [2.0, 3.0], 1.0);
    let wall = find_face(&m, [1.0, 0.0, 0.0], 1.5, 0);
    let state = (m.mesh().signed_volume(), m.mesh().face_count(), m.mesh().vertex_count());
    let e = m.push_pull(wall, 1.0).unwrap_err();
    assert_eq!(e, daedalus_core::TopologyError::NoValidSolid);
    assert!(e.to_string().contains("edge"), "the reason names what is wrong: {e}");
    assert_eq!((m.mesh().signed_volume(), m.mesh().face_count(), m.mesh().vertex_count()), state);
}

/// The smallest and largest x, y and z of face `f`'s corners.
fn spans(m: &Model, f: usize) -> [[f64; 2]; 3] {
    let mesh = m.mesh().to_mesh();
    let mut s = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
    for &v in &mesh.faces[f] {
        for (i, r) in s.iter_mut().enumerate() {
            *r = [r[0].min(mesh.positions[v as usize][i]), r[1].max(mesh.positions[v as usize][i])];
        }
    }
    s
}

/// The volume, faces and corners of the model, to see a refused push changed nothing.
fn state(m: &Model) -> (f64, usize, usize) {
    (m.mesh().signed_volume(), m.mesh().face_count(), m.mesh().vertex_count())
}

#[test]
fn block_wall_pushed_past_the_slab_edge_hangs_over_it_on_a_bottom_face() {
    // DAE-89: the block's +X wall pushed 1.5, from x = 3 to x = 4.5, past the slab's +X side at x = 4. The block's foot is cut
    // where it crosses the slab's edge: the part on the slab stays open into it (the slab's top a U round it, no opening
    // reaching outside it) and the part past the edge, x 4..4.5, is the overhang's bottom
    let (mut m, _) = block();
    let top_id = m.mesh().face_id(find_face(&m, [0.0, 0.0, 1.0], 1.0, 1));
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    let wall_id = m.mesh().face_id(wall);
    m.push_pull(wall, 1.5).unwrap();
    // the slab 16 and the block 3.5 x 2 x 1 = 7: 23. Faces: the slab's six, the block's top and four walls, the overhang's
    // bottom: 12. Corners: the slab's 8, the block's 4 on top and 4 at its foot, and the 2 where its foot crosses the slab's
    // edge: 18
    assert_valid(&m, 23.0, 12, 18);
    // 28 edges, no hole: 18 - 28 + 12 = 2
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[4.0, 4.5], [1.0, 3.0], [1.0, 1.0]], "the bottom of the part past the edge");
    assert_eq!(m.mesh().face_vertices(under).len(), 4);
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(top).len(), 8, "the slab's top is a U round the block's foot");
    assert_eq!(m.mesh().face_index(top_id), Some(top), "and keeps its identity");
    let side = find_face(&m, [1.0, 0.0, 0.0], 4.0, 0);
    assert_eq!(m.mesh().face_vertices(side).len(), 6, "the slab's side meets the overhang's bottom along y 1..3");
    let pushed = m.mesh().face_index(wall_id).expect("the pushed wall keeps its identity");
    assert_eq!(spans(&m, pushed)[0], [4.5, 4.5]);
    assert_one_undo_step(&mut m, (20.0, 11), (23.0, 12));
}

#[test]
fn a_block_hanging_over_the_slab_edge_puts_only_its_new_bottom_on_the_current_layer() {
    // DAE-89 with DAE-50: the push of the test above with another layer current. Every corner keeps its identity (the pushed
    // wall's four moved), and the two where the foot crosses the slab's edge are new. The only thing made is the overhang's
    // bottom, on the current layer; every edge stays on Layer0: the foot's edges along y = 1 and y = 3, stretched to x = 4.5
    // and cut at the slab's edge, are the same edges in two pieces, as is the slab's edge cut where the foot crosses it
    let (mut m, _) = block();
    let c = m.add_layer("C").unwrap();
    m.set_current_layer(c);
    let corners: Vec<daedalus_core::VertexId> = (0..m.mesh().vertex_count() as u32).map(|v| m.mesh().vertex_id(v)).collect();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    assert_valid(&m, 23.0, 12, 18);
    let mut now: Vec<daedalus_core::VertexId> = (0..m.mesh().vertex_count() as u32).map(|v| m.mesh().vertex_id(v)).collect();
    assert!(corners.iter().all(|id| now.contains(id)), "every corner is still itself");
    now.sort_unstable();
    now.dedup();
    assert!(now.len() == 18 && !now.contains(&0), "the two new corners have identities of their own: {now:?}");
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    let mesh = m.mesh().to_mesh();
    let on_c: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mesh.layer_of(f) != 0).collect();
    assert_eq!((on_c, mesh.layer_of(under)), (vec![under], c as u16), "only the overhang's bottom is new");
    let moved: Vec<[[f64; 3]; 2]> = mesh
        .all_edges()
        .into_iter()
        .filter(|&(a, b)| mesh.edge_layer(a, b) != 0)
        .map(|(a, b)| [mesh.positions[a as usize], mesh.positions[b as usize]])
        .collect();
    assert!(moved.is_empty(), "edges put on the current layer: {moved:?}");
    assert_one_undo_step(&mut m, (20.0, 11), (23.0, 12));
}

#[test]
fn block_wall_pushed_past_the_slab_edge_on_the_other_side_hangs_over_it_too() {
    // the mirror: the block's -X wall pushed 1.5, from x = 1 to x = -0.5, past the slab's -X side
    let (mut m, _) = block();
    let wall = find_face(&m, [-1.0, 0.0, 0.0], -1.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    assert_valid(&m, 23.0, 12, 18);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[-0.5, 0.0], [1.0, 3.0], [1.0, 1.0]]);
    assert_one_undo_step(&mut m, (20.0, 11), (23.0, 12));
}

#[test]
fn slab_side_pushed_in_under_the_block_leaves_it_hanging_over() {
    // the other way round: the slab's +X side pushed in 1.5, from x = 4 to x = 2.5, under the block (x 1..3). The slab's top is
    // cut where its new edge crosses the block's foot, and the block's foot past that edge, x 2.5..3, is its bottom
    let (mut m, _) = block();
    let side = find_face(&m, [1.0, 0.0, 0.0], 4.0, 0);
    m.push_pull(side, -1.5).unwrap();
    // the slab 2.5 x 4 x 1 = 10 and the block 4: 14, with the same 12 faces and 18 corners as a block hanging over
    assert_valid(&m, 14.0, 12, 18);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[2.5, 3.0], [1.0, 3.0], [1.0, 1.0]]);
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(top).len(), 8, "a U");
    assert_one_undo_step(&mut m, (20.0, 11), (14.0, 12));
}

#[test]
fn slab_side_pushed_in_past_the_whole_block_leaves_it_on_its_own_bottom() {
    // the slab's +X side pushed in 3.5, to x = 0.5, past the far side of the block's foot (x 1..3): the opening the foot made in
    // the slab's top lies wholly outside it now, and becomes the block's bottom. Two solids: the slab 0.5 x 4 x 1 = 2 and the
    // block 4, six faces and eight corners each
    let (mut m, _) = block();
    let side = find_face(&m, [1.0, 0.0, 0.0], 4.0, 0);
    m.push_pull(side, -3.5).unwrap();
    assert_valid(&m, 6.0, 12, 16);
    // 24 edges: 16 - 24 + 12 = 4, two closed solids
    assert_eq!(m.mesh().euler_characteristic(), 4);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[1.0, 3.0], [1.0, 3.0], [1.0, 1.0]]);
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(top).len(), 4, "the slab's top is a plain rectangle again");
    assert_one_undo_step(&mut m, (20.0, 11), (6.0, 12));
}

#[test]
fn block_at_the_corner_pushed_past_both_slab_edges_hangs_over_both() {
    // a block over x 2..3, y 2..3: its +Y wall pushed past the slab's +Y edge, then its +X wall past the +X edge. The second
    // push carries a foot already over one edge across the other: the slab's top is an L round the foot, the overhang's bottom
    // an L round the slab's corner
    let (mut m, _) = slab();
    let inner = rectangle_on_top(&mut m, [2.0, 2.0], [3.0, 3.0]);
    m.push_pull(inner, 1.0).unwrap();
    let wall = find_face(&m, [0.0, 1.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    // 16 + 1 x 2.5 x 1 = 18.5, as a block hanging over one edge
    assert_valid(&m, 18.5, 12, 18);
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    // 16 + 2.5 x 2.5 x 1 = 22.25. Faces: the slab's six, the block's top and four walls, the overhang's bottom: 12. Corners:
    // the slab's 8, the block's 4 on top, its foot's 4 and the 2 where it crosses the slab's edges: 18
    assert_valid(&m, 22.25, 12, 18);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[2.0, 4.5], [2.0, 4.5], [1.0, 1.0]]);
    assert_eq!(m.mesh().face_vertices(under).len(), 6, "an L round the slab's corner");
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(top).len(), 6, "an L round the block's foot");
    assert_one_undo_step(&mut m, (18.5, 12), (22.25, 12));
}

#[test]
fn slanted_block_wall_pushed_across_the_slab_corner_hangs_over_both_edges() {
    // a three-sided block, its foot the triangle (2, 2), (3.5, 2), (2, 3.5), its slanted wall pushed sqrt 2 out (1 in x and in
    // y) across the slab's corner. Its neighbours are not square to it, so new walls are built and the band they stand on is
    // taken apart from the slab's top it lands on: the foot, now reaching x + y = 7.5, crosses both the slab's +X and +Y
    // edges, and cuts the slab's corner (x + y over 7.5) off the rest of its top
    let (mut m, _) = slab();
    let t = [[2.0, 2.0, 1.0], [3.5, 2.0, 1.0], [2.0, 3.5, 1.0]];
    let mut inner = None;
    for i in 0..3 {
        inner = m.add_line(t[i], t[(i + 1) % 3]).unwrap();
    }
    m.push_pull(inner.expect("the triangle closed into a face"), 1.0).unwrap();
    let r = 0.5f64.sqrt();
    let wall = find_face(&m, [r, r, 0.0], 5.5 * r, 0);
    m.push_pull(wall, 2.0f64.sqrt()).unwrap();
    // 16 + the triangle 1.125 + the band it was pushed through, 1.5 x sqrt 2 long and sqrt 2 deep: 3. 20.125. Faces: the slab's
    // bottom and four sides, its top in two pieces, the block's two old walls, the two walls built beside the band, the pushed
    // wall, the top, and the overhang's bottom in two pieces, one past each edge: 15. Corners: the slab's 8, the block's 5 on
    // top and 5 at its foot, and the 4 where its foot crosses the slab's edges: 22
    assert_valid(&m, 20.125, 15, 22);
    // 35 edges: 22 - 35 + 15 = 2
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let count = |n: [f64; 3]| {
        (0..m.mesh().face_count())
            .filter(|&f| (0..3).all(|i| (m.mesh().face_normal(f)[i] - n[i]).abs() < 1e-6) && spans(&m, f)[2] == [1.0, 1.0])
            .count()
    };
    assert_eq!(count([0.0, 0.0, 1.0]), 2, "the slab's top, and its corner cut off");
    assert_eq!(count([0.0, 0.0, -1.0]), 2, "a bottom past each edge");
}

#[test]
fn a_slab_top_a_block_s_foot_cuts_in_two_stays_on_its_layer_in_both_pieces() {
    // DAE-89 with DAE-50: the block's +Y wall pushed 2.5 past the slab's +Y edge, then, with another layer current, its -Y
    // wall 2.5 past the -Y edge. The foot now runs right across the slab and cuts its top in two along edges that were there
    // (the slab's edges and the foot's, stretched, in pieces): both pieces are the slab's top and stay on Layer0, the one
    // that takes a new identity too, and so do all their edges. The only thing made is the overhang's bottom past the -Y
    // edge, on the current layer
    let (mut m, _) = block();
    let wall = find_face(&m, [0.0, 1.0, 0.0], 3.0, 0);
    m.push_pull(wall, 2.5).unwrap();
    let c = m.add_layer("C").unwrap();
    m.set_current_layer(c);
    let wall = find_face(&m, [0.0, -1.0, 0.0], -1.0, 0);
    m.push_pull(wall, 2.5).unwrap();
    // the slab 16 and the block 2 x 7 x 1 = 14: 30. Faces: the slab's bottom and four sides, its top in two pieces, the block's
    // top and four walls, the overhang's bottom past each edge: 14. Corners: the slab's 8, the block's 4 on top and 4 at its
    // foot, and the 4 where its foot crosses the slab's edges: 20
    assert_valid(&m, 30.0, 14, 20);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let mesh = m.mesh().to_mesh();
    let facing = |f: usize, z: f64| m.mesh().face_normal(f)[2] == z && spans(&m, f)[2] == [1.0, 1.0];
    let top: Vec<usize> = (0..mesh.faces.len()).filter(|&f| facing(f, 1.0)).collect();
    let spans_of: Vec<[[f64; 2]; 3]> = top.iter().map(|&f| spans(&m, f)).collect();
    assert_eq!(top.len(), 2, "the slab's top in two: {spans_of:?}");
    assert!(top.iter().all(|&f| spans(&m, f)[1] == [0.0, 4.0] && mesh.layer_of(f) == 0), "both on Layer0: {spans_of:?}");
    let on_c: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mesh.layer_of(f) != 0).collect();
    let under = (0..mesh.faces.len()).find(|&f| facing(f, -1.0) && spans(&m, f)[1] == [-1.5, 0.0]).expect("the new bottom");
    assert_eq!(on_c, vec![under], "only the overhang's new bottom is on the current layer");
    let moved: Vec<[[f64; 3]; 2]> = mesh
        .all_edges()
        .into_iter()
        .filter(|&(a, b)| mesh.edge_layer(a, b) != 0)
        .map(|(a, b)| [mesh.positions[a as usize], mesh.positions[b as usize]])
        .collect();
    assert!(moved.is_empty(), "edges put on the current layer: {moved:?}");
}

#[test]
fn pocket_wall_pushed_out_through_the_slab_side_is_refused_and_changes_nothing() {
    // the inward mirror of a block hanging over: a pocket's wall pushed into the slab, past its side, would open the pocket
    // out through the side. Refused, as any face pushed through faces of its own solid is
    let (mut m, _) = slab();
    let inner = square_on_top(&mut m);
    m.push_pull(inner, -0.5).unwrap();
    let wall = find_face(&m, [-1.0, 0.0, 0.0], -3.0, 0);
    let before = state(&m);
    let e = m.push_pull(wall, -1.5).unwrap_err();
    assert_eq!(e, daedalus_core::TopologyError::PushedThrough);
    assert_eq!(state(&m), before);
    assert!(m.push_pull_preview(wall, -1.5).is_err(), "the drag shows the same refusal");
}

#[test]
fn block_foot_pushed_over_a_lower_blocks_foot_is_refused_with_the_reason() {
    // A (x 0.5..1.5, y 1..3, 1 high) pushed over B (x 2.5..3.5, y 1.5..2.5), so low (0.02) that A's wall passes over it: A's
    // foot would cross B's (pushed 1.5, to x = 3) or hold it whole (pushed 2.3, to x = 3.8, B a solid inside A), the slab's
    // top lying under both. No valid solid either way
    let (mut m, _) = slab();
    let a = rectangle_on_top(&mut m, [0.5, 1.0], [1.5, 3.0]);
    m.push_pull(a, 1.0).unwrap();
    let b = rectangle_on_top(&mut m, [2.5, 1.5], [3.5, 2.5]);
    m.push_pull(b, 0.02).unwrap();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 1.5, 0);
    let before = state(&m);
    for d in [1.5, 2.3] {
        let e = m.push_pull(wall, d).unwrap_err();
        assert_eq!(e, daedalus_core::TopologyError::NoValidSolid, "pushed {d}");
        assert_eq!(state(&m), before);
        assert_eq!(m.push_pull_preview(wall, d).unwrap_err(), daedalus_core::TopologyError::NoValidSolid);
    }
}

#[test]
fn a_slab_top_stretched_mostly_past_its_edge_keeps_its_paint_and_identity() {
    // the corner block's +X wall pushed 20 past the slab's edge, its foot already over the +Y edge: the slab's top's own outline
    // then runs mostly the other way round (the overhang, x 4..23, against the 12 left of the top). It is traced again facing
    // as it did: the top keeps its paint and identity, the overhang's bottom is a new face, unpainted
    let (mut m, _) = slab();
    let inner = rectangle_on_top(&mut m, [2.0, 2.0], [3.0, 3.0]);
    m.push_pull(inner, 1.0).unwrap();
    let red = Some(daedalus_core::Paint::from([200, 10, 10]));
    m.paint(&[find_face(&m, [0.0, 0.0, 1.0], 1.0, 1)], red).unwrap();
    let wall = find_face(&m, [0.0, 1.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    let id = m.mesh().face_id(find_face(&m, [0.0, 0.0, 1.0], 1.0, 0));
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 20.0).unwrap();
    // 16 + 21 x 2.5 x 1 = 68.5
    assert_valid(&m, 68.5, 12, 18);
    let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_index(id), Some(top), "the slab's top, an L round the block's foot");
    assert_eq!(m.mesh().face_vertices(top).len(), 6);
    let mesh = m.mesh().to_mesh();
    assert_eq!(mesh.color_of(top), red);
    let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
    assert_eq!(spans(&m, under), [[2.0, 23.0], [2.0, 4.5], [1.0, 1.0]]);
    assert_eq!(mesh.color_of(under), None);
}

#[test]
fn an_overhang_pushed_back_to_where_its_wall_stood_leaves_a_seam_in_the_slab_top() {
    // the overhang's wall pushed back 1.5, to x = 3: its bottom turns round into the slab's top, beside the rest of it. The
    // block and the slab hold what they held (20), but the slab's top stays two faces with a seam between them, x = 3..4 apart
    // from the U round the block: the `merge` module joins coplanar faces only into a face without an opening, and together
    // these two would hold the block's foot as one
    let (mut m, _) = block();
    let top_id = m.mesh().face_id(find_face(&m, [0.0, 0.0, 1.0], 1.0, 1));
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 4.5, 0);
    m.push_pull(wall, -1.5).unwrap();
    // the 11 faces of the block on the slab and the piece of the slab's top the bottom became, x 3..4: 12. Corners: the 16, and
    // the two where the slab's edge met the block's foot: 18
    assert_valid(&m, 20.0, 12, 18);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    assert_eq!(spans(&m, wall), [[3.0, 3.0], [1.0, 3.0], [1.0, 2.0]]);
    let up: Vec<usize> =
        (0..m.mesh().face_count()).filter(|&f| m.mesh().face_normal(f)[2] > 0.5 && spans(&m, f)[2] == [1.0, 1.0]).collect();
    assert_eq!(up.len(), 2, "the slab's top in two faces");
    let u = m.mesh().face_index(top_id).expect("the U keeps the slab top's identity");
    assert_eq!(m.mesh().face_vertices(u).len(), 10, "a U round the block's foot, through the foot's corners at x = 3");
    let piece = up.into_iter().find(|&f| f != u).expect("the piece beside it");
    assert_eq!(spans(&m, piece), [[3.0, 4.0], [1.0, 3.0], [1.0, 1.0]]);
    assert_one_undo_step(&mut m, (23.0, 12), (20.0, 12));
}

#[test]
fn an_overhang_pushed_back_can_be_pushed_out_over_the_edge_again() {
    // from the state the overhang pushed back leaves (above, the slab's top in two faces, the U still holding the corners of
    // the block's foot), the wall pushed out past the edge again, by any distance, hangs over as the first time: the piece
    // beside the U turns wholly round into the overhang's bottom (a new face, as a part turned round always is), and the U's
    // edges that ran to the foot's corners run out to the wall and straight back, and go
    for d in [1.2, 1.5, 3.0] {
        let (mut m, _) = block();
        let top_id = m.mesh().face_id(find_face(&m, [0.0, 0.0, 1.0], 1.0, 1));
        let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
        m.push_pull(wall, 1.5).unwrap();
        let wall = find_face(&m, [1.0, 0.0, 0.0], 4.5, 0);
        m.push_pull(wall, -1.5).unwrap();
        let piece = (0..m.mesh().face_count()).find(|&f| spans(&m, f) == [[3.0, 4.0], [1.0, 3.0], [1.0, 1.0]]).expect("the piece");
        let piece_id = m.mesh().face_id(piece);
        let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
        m.push_pull(wall, d).unwrap();
        // 16 + (2 + d) x 2 x 1, 12 faces and 18 corners, as a block hanging over
        assert_valid(&m, 20.0 + 2.0 * d, 12, 18);
        assert_eq!(m.mesh().euler_characteristic(), 2);
        let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
        assert_eq!(spans(&m, under), [[4.0, 3.0 + d], [1.0, 3.0], [1.0, 1.0]], "pushed {d}");
        assert_eq!(m.mesh().face_index(piece_id), None, "the piece turned round is a new face, pushed {d}");
        let top = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
        assert_eq!(m.mesh().face_index(top_id), Some(top), "the U keeps the slab top's identity, pushed {d}");
        assert_eq!(m.mesh().face_vertices(top).len(), 8, "the slab's top a U round the block's foot, pushed {d}");
    }
}

/// The slab with the 24-sided circle of radius 1 round (2, 2) drawn on its top, from angle 0, and pulled up 1 into a cylinder.
fn cylinder() -> Model {
    let (mut m, _) = slab();
    let ring: Vec<[f64; 3]> = (0..24)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / 24.0;
            [2.0 + a.cos(), 2.0 + a.sin(), 1.0]
        })
        .collect();
    let foot = m.add_outline(&ring).unwrap().expect("the circle closed into a face");
    m.push_pull(foot, 1.0).unwrap();
    m
}

/// The slab's four sides, as (normal, offset along it).
const SIDES: [([f64; 3], f64); 4] = [([1.0, 0.0, 0.0], SLAB), ([-1.0, 0.0, 0.0], 0.0), ([0.0, 1.0, 0.0], SLAB), ([0.0, -1.0, 0.0], 0.0)];

#[test]
fn slab_side_pushed_in_to_a_cylinders_axis_leaves_half_of_it_hanging_over_from_any_side() {
    // each of the slab's sides pushed in 2, to the cylinder's axis: its new edge runs through two of the cylinder's corners, so
    // the opening the foot makes in the slab's top crosses the top's outline only at corners they share. Half the foot is past
    // the edge, on a bottom of its own, whichever side and whichever way round the opening's corners run
    let area = 12.0 * (std::f64::consts::PI / 12.0).sin();
    for (n, d) in SIDES {
        let mut m = cylinder();
        let side = find_face(&m, n, d, 0);
        m.push_pull(side, -2.0).unwrap();
        // the slab 2 x 4 x 1 = 8 and the cylinder. Faces: the slab's six, the cylinder's top and 24 walls, the bottom of its half
        // past the edge: 32. Corners: the slab's 8, the cylinder's 24 on top and 24 at its foot: 56
        assert_valid(&m, 8.0 + area, 32, 56);
        assert_eq!(m.mesh().euler_characteristic(), 2, "pushed from {n:?}");
        let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
        assert_eq!(m.mesh().face_vertices(under).len(), 13, "half the foot, pushed from {n:?}");
        assert_one_undo_step(&mut m, (16.0 + area, 31), (8.0 + area, 32));
    }
}

#[test]
fn slab_side_pushed_in_through_a_diamond_blocks_corners_leaves_a_triangle_hanging_over_from_any_side() {
    // a block on the diamond (2, 1), (3, 2), (2, 3), (1, 2), and each slab side pushed in 2, through two of its corners
    for (n, d) in SIDES {
        let (mut m, _) = slab();
        let diamond = [[2.0, 1.0, 1.0], [3.0, 2.0, 1.0], [2.0, 3.0, 1.0], [1.0, 2.0, 1.0]];
        let foot = m.add_outline(&diamond).unwrap().expect("the diamond closed into a face");
        m.push_pull(foot, 1.0).unwrap();
        let side = find_face(&m, n, d, 0);
        m.push_pull(side, -2.0).unwrap();
        // the slab 8 and the block 2. Faces: the slab's six, the block's top and four walls, the triangle under its half past
        // the edge: 12. Corners: the slab's 8, the block's 4 on top and 4 at its foot: 16
        assert_valid(&m, 10.0, 12, 16);
        assert_eq!(m.mesh().euler_characteristic(), 2, "pushed from {n:?}");
        let under = find_face(&m, [0.0, 0.0, -1.0], -1.0, 0);
        assert_eq!(m.mesh().face_vertices(under).len(), 3, "a triangle, pushed from {n:?}");
    }
}

#[test]
fn an_overhanging_blocks_top_pushed_down_to_the_slab_top_removes_the_block() {
    // the block hanging over x 4..4.5, its top pushed down 1, flush with the slab's top: its walls shrink to lines and go (the
    // two at y = 1 and y = 3 were cut where they crossed the slab's edge, and keep three corners in a line), the part over the
    // slab fills the slab's top and the part past it lands on the overhang's bottom back to back: both go, and the slab is
    // left as it was
    let (mut m, top) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    let top_id = m.mesh().face_id(top);
    m.push_pull(wall, 1.5).unwrap();
    let top = m.mesh().face_index(top_id).expect("the block's top");
    m.push_pull(top, -1.0).unwrap();
    assert_valid(&m, 16.0, 6, 8);
    let up = find_face(&m, [0.0, 0.0, 1.0], 1.0, 0);
    assert_eq!(m.mesh().face_vertices(up).len(), 4, "the slab's top is one plain face again");
    assert_one_undo_step(&mut m, (23.0, 12), (16.0, 6));
}

#[test]
fn an_overhanging_blocks_top_pushed_down_part_way_lowers_it() {
    let (mut m, _) = block();
    let wall = find_face(&m, [1.0, 0.0, 0.0], 3.0, 0);
    m.push_pull(wall, 1.5).unwrap();
    let top = find_face(&m, [0.0, 0.0, 1.0], 2.0, 0);
    m.push_pull(top, -0.5).unwrap();
    // 16 + 3.5 x 2 x 0.5 = 19.5, the faces and corners of a block hanging over
    assert_valid(&m, 19.5, 12, 18);
    assert_eq!(m.mesh().euler_characteristic(), 2);
    assert_one_undo_step(&mut m, (23.0, 12), (19.5, 12));
}
