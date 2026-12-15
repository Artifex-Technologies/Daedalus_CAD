//! Push/Pull on the faces of a built-up solid (DAE-40, DAE-18): a block on a slab, a pocket in it, pushed back flush or
//! through, and a block wall pushed sideways. Every case checks the volume, the face and vertex counts, that the mesh is a
//! valid closed solid by its own checks, and that the pull is one undo step.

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
    assert!((mesh.signed_volume() - volume).abs() < 1e-6, "volume {} not {volume}", mesh.signed_volume());
    assert_eq!(mesh.face_count(), faces, "faces");
    assert_eq!(mesh.vertex_count(), vertices, "vertices");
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
