//! Undo cost on a big model: time and memory of an edit and of undo/redo, on a scene of about 200 000 faces (one group of
//! 100 000, three of 33 000, a little loose geometry). Slow and a measurement, so it is ignored:
//! `cargo test --release -p daedalus-core --test undo_bench -- --ignored --nocapture`
//! The edits inside the open group of 100 000 faces are held to under 10 ms and an undo step to under 1 MB: the step's
//! memory is checked (it is the same on any machine), the time is shown.

mod common;

use common::big_scene;
use daedalus_core::scene::Xform;
use daedalus_core::{FaceId, Model};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// The bytes the program holds right now.
struct Counting;
static HELD: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        HELD.fetch_add(l.size(), Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        HELD.fetch_sub(l.size(), Ordering::Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        HELD.fetch_add(new, Ordering::Relaxed);
        HELD.fetch_sub(l.size(), Ordering::Relaxed);
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn held() -> usize {
    HELD.load(Ordering::Relaxed)
}

/// The count of bytes held is the program's: one measurement at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "a measurement"]
fn undo_memory_and_time_on_a_200k_face_model() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let scene = big_scene();
    let faces: usize = scene.root.mesh.faces.len() + scene.defs.iter().map(|d| d.ctx.mesh.faces.len()).sum::<usize>();
    let mut m = Model::from_scene(scene).unwrap();
    println!("model: {faces} faces, {} MB held", held() / 1_000_000);
    const STEPS: usize = 5;
    // the first step has nothing to share with and is a whole copy: leave it out of what is measured
    m.edit_notes(|n| n.guides.push(daedalus_core::scene::Guide::Point([0.0; 3])));

    // an edit of the loose geometry at the top level, the groups untouched
    let base = held();
    let t = Instant::now();
    for k in 0..STEPS {
        m.add_rectangle([20.0 + k as f64, 20.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
    }
    println!(
        "top-level draw:   {:8.2} ms per edit, {:8.2} MB held per step",
        ms(t) / STEPS as f64,
        (held() - base) as f64 / 1e6 / STEPS as f64
    );

    // a change to the notes: the geometry is not touched at all
    let base = held();
    let t = Instant::now();
    for k in 0..STEPS {
        m.edit_notes(|n| n.guides.push(daedalus_core::scene::Guide::Point([k as f64, 0.0, 0.0])));
    }
    println!(
        "notes edit:       {:8.2} ms per edit, {:8.2} MB held per step",
        ms(t) / STEPS as f64,
        (held() - base) as f64 / 1e6 / STEPS as f64
    );

    // moving a group: one instance's place changes
    let base = held();
    let t = Instant::now();
    for _ in 0..STEPS {
        m.transform_instances(&[1], &Xform::translation([0.1, 0.0, 0.0])).unwrap();
    }
    println!(
        "move a group:     {:8.2} ms per edit, {:8.2} MB held per step",
        ms(t) / STEPS as f64,
        (held() - base) as f64 / 1e6 / STEPS as f64
    );

    // undo and redo of those steps
    let t = Instant::now();
    let mut n = 0;
    while m.undo() {
        n += 1;
    }
    println!("undo all {n}:      {:8.2} ms per step", ms(t) / n as f64);
    let t = Instant::now();
    while m.redo() {}
    println!("redo all {n}:      {:8.2} ms per step", ms(t) / n as f64);

    // an edit inside the biggest group (opened)
    let t = Instant::now();
    m.open(0).unwrap();
    println!("open the group:   {:8.2} ms ({} faces)", ms(t), m.mesh().face_count());
    m.paint(&[10], Some([1, 2, 3].into())).unwrap();
    let base = held();
    let t = Instant::now();
    for k in 0..STEPS {
        m.paint(&[k], Some([200, 40, 30].into())).unwrap();
    }
    println!(
        "edit in group:    {:8.2} ms per edit, {:8.2} MB held per step",
        ms(t) / STEPS as f64,
        (held() - base) as f64 / 1e6 / STEPS as f64
    );
    let t = Instant::now();
    assert!(m.undo());
    println!("undo in group:    {:8.2} ms", ms(t));
    let t = Instant::now();
    assert!(m.redo());
    println!("redo in group:    {:8.2} ms", ms(t));
}

/// The grid of the biggest group, opened: 316 x 316 faces 0.01 apart, its corner at (0, 5) in the model.
const N: usize = 316;

/// The face of the open grid in column `i` and row `j`, by its identity (edits move the numbers).
fn grid_face(m: &Model, ids: &[FaceId], i: usize, j: usize) -> usize {
    m.mesh().face_index(ids[j * N + i]).expect("the face is still there")
}

/// The corner of the open grid in column `i` and row `j`.
fn grid_point(i: usize, j: usize) -> [f64; 3] {
    [i as f64 * 0.01, 5.0 + j as f64 * 0.01, 0.0]
}

/// The corner of the open grid in column `i` and row `j`, by its number (a scan of the corners).
fn grid_corner(m: &Model, i: usize, j: usize) -> u32 {
    let p = grid_point(i, j);
    m.mesh().positions.iter().position(|&q| q == p).expect("a corner there") as u32
}

/// The layer the rows "with another layer current" draw on.
const OTHER: usize = 1;

/// An edit made with another layer current: what it makes goes on that layer.
fn on_other_layer<R>(m: &mut Model, edit: impl FnOnce(&mut Model) -> R) -> R {
    assert!(m.set_current_layer(OTHER));
    let r = edit(m);
    m.set_current_layer(0);
    r
}

#[test]
#[ignore = "a measurement"]
fn edits_inside_an_open_group_of_100k_faces() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = Model::from_scene(big_scene()).unwrap();
    m.open(0).unwrap();
    assert_eq!(m.add_layer("Other"), Ok(OTHER));
    let ids: Vec<FaceId> = m.mesh().face_ids().to_vec();
    println!("open group: {} faces", ids.len());
    const STEPS: usize = 5;
    type Edit<'a> = &'a dyn Fn(&mut Model, &[FaceId], usize);
    // each edit on its own row of faces, `k` along it; some made ready by an edit before each one, which is not measured
    let edits: [(&str, Option<Edit>, Edit); 17] = [
        ("paint a face", None, &|m, ids, k| m.paint(&[grid_face(m, ids, 10 + k, 20)], Some([200, 40, 30].into())).unwrap()),
        ("push/pull a face", None, &|m, ids, k| {
            m.push_pull(grid_face(m, ids, 10 + 3 * k, 60), 0.01).unwrap();
        }),
        // the face pulled up just before, pushed back flush: its corners weld onto the grid's, and the step records the edges
        // ending at them as known by other ends now (what `Model::edges_after` reads; not called here)
        ("push a face back (welds)", None, &|m, ids, k| {
            m.push_pull(grid_face(m, ids, 10 + 3 * k, 60), -0.01).unwrap();
        }),
        ("draw a line across a face", None, &|m, _, k| {
            let (a, b) = (grid_point(10 + 3 * k, 100), grid_point(10 + 3 * k, 101));
            let mid = |p: [f64; 3]| [p[0] + 0.005, p[1], p[2]];
            m.add_line(mid(a), mid(b)).unwrap();
        }),
        ("draw a line into a face", None, &|m, _, k| {
            let p = grid_point(10 + 3 * k, 220);
            m.add_line([p[0] + 0.005, p[1], p[2]], [p[0] + 0.005, p[1] + 0.005, p[2]]).unwrap();
        }),
        ("draw a rectangle in a face", None, &|m, _, k| {
            let p = grid_point(10 + 3 * k, 250);
            let at = |x: f64, y: f64| [p[0] + x, p[1] + y, p[2]];
            m.add_outline(&[at(0.002, 0.003), at(0.008, 0.003), at(0.008, 0.007), at(0.002, 0.007)]).unwrap();
        }),
        ("hide a face", None, &|m, ids, k| {
            m.hide(&[grid_face(m, ids, 10 + k, 280)], &[], &[]).unwrap();
        }),
        ("erase a face", None, &|m, ids, k| m.erase_face(grid_face(m, ids, 10 + 3 * k, 140)).unwrap()),
        ("move a corner", None, &|m, _, k| {
            let v = grid_corner(m, 10 + 3 * k, 180);
            m.transform_vertices(&[v], |q| [q[0], q[1], q[2] + 0.01]).unwrap();
        }),
        ("push/pull, other layer", None, &|m, ids, k| {
            let f = grid_face(m, ids, 10 + 3 * k, 40);
            on_other_layer(m, |m| m.push_pull(f, 0.01)).unwrap();
        }),
        ("line across, other layer", None, &|m, _, k| {
            let (a, b) = (grid_point(10 + 3 * k, 80), grid_point(10 + 3 * k, 81));
            let mid = |p: [f64; 3]| [p[0] + 0.005, p[1], p[2]];
            on_other_layer(m, |m| m.add_line(mid(a), mid(b))).unwrap();
        }),
        ("paint a face, other layer", None, &|m, ids, k| {
            let f = grid_face(m, ids, 10 + k, 24);
            on_other_layer(m, |m| m.paint(&[f], Some([30, 40, 200].into()))).unwrap();
        }),
        // the edge between two cells: they become one face
        ("erase an edge (join)", None, &|m, _, k| {
            let e = [grid_corner(m, 11 + 3 * k, 120), grid_corner(m, 11 + 3 * k, 121)];
            assert_eq!(m.erase_all(&[], &[e], &[]), Ok(0));
        }),
        // an edge on the grid's border: the cell on it goes with it
        ("erase an edge (face goes)", None, &|m, _, k| {
            let e = [grid_corner(m, 10 + 3 * k, 0), grid_corner(m, 11 + 3 * k, 0)];
            assert_eq!(m.erase_all(&[], &[e], &[]), Ok(0));
        }),
        ("put faces on a layer", None, &|m, ids, k| {
            let faces: Vec<usize> = (0..4).map(|i| grid_face(m, ids, 10 + 5 * k + i, 160)).collect();
            assert_eq!(m.assign_layer(&faces, &[], &[], OTHER), Ok(4));
        }),
        // a face floating over the grid, cut in two by a line: merged back into one
        (
            "merge two coplanar faces",
            Some(&|m, _, k| {
                let p = grid_point(10 + 3 * k, 200);
                let at = |x: f64, y: f64| [p[0] + x, p[1] + y, 0.5];
                m.add_outline(&[at(0.002, 0.002), at(0.008, 0.002), at(0.008, 0.008), at(0.002, 0.008)]).unwrap();
                m.add_line(at(0.005, 0.002), at(0.005, 0.008)).unwrap();
            }),
            &|m, _, _| assert_eq!(m.merge_coplanar(), Ok(1)),
        ),
        ("merge, nothing to merge", None, &|m, _, _| assert_eq!(m.merge_coplanar(), Ok(0))),
    ];
    // every step adds one to the state (nothing is undone until the end)
    let first = m.state();
    let mut worst = 0.0f64;
    for (name, ready, edit) in edits {
        let (mut time, mut bytes) = (0.0, 0usize);
        // the first step of a kind holds what the edit before it changed: leave it out of what is measured
        for k in std::iter::once(STEPS).chain(0..STEPS) {
            if let Some(ready) = ready {
                ready(&mut m, &ids, k);
            }
            let base = held();
            let t = Instant::now();
            edit(&mut m, &ids, k);
            if k < STEPS {
                time += ms(t);
                bytes += held().saturating_sub(base);
            }
        }
        let step = bytes as f64 / 1e6 / STEPS as f64;
        worst = worst.max(step);
        println!("{name:26} {:8.2} ms per edit, {step:8.3} MB held per step", time / STEPS as f64);
    }
    let steps = (m.state() - first) as usize;
    let t = Instant::now();
    for _ in 0..steps {
        assert!(m.undo());
    }
    println!("undo {steps} steps:            {:8.2} ms per step", ms(t) / steps as f64);
    let t = Instant::now();
    for _ in 0..steps {
        assert!(m.redo());
    }
    println!("redo {steps} steps:            {:8.2} ms per step", ms(t) / steps as f64);
    assert!(worst < 1.0, "an undo step of an edit inside the group holds {worst:.3} MB");
}
