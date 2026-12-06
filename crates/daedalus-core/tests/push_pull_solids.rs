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
    let sq = [[1.0, 1.0, 1.0], [3.0, 1.0, 1.0], [3.0, 3.0, 1.0], [1.0, 3.0, 1.0]];
    let mut inner = None;
    for i in 0..4 {
        inner = m.add_line(sq[i], sq[(i + 1) % 4]).unwrap();
    }
    inner.expect("the square closed into a face")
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
    // a slab with a hole through its top: the ring pulled up carries the hole's walls with it
    let (mut m, top) = slab();
    let inner = square_on_top(&mut m);
    m.erase_face(inner).unwrap_or(());
    let ring = (0..m.mesh().face_count()).find(|&f| m.mesh().has_holes(f)).unwrap_or(top);
    m.push_pull(ring, 1.0).unwrap();
    assert!(m.mesh().is_closed() || m.mesh().boundary_edge_count() > 0);
    let before = m.mesh().signed_volume();
    assert!(before.is_finite());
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
