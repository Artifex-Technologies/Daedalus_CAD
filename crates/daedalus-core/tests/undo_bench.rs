//! Undo cost on a big model: time and memory of an edit and of undo/redo, on a scene of about 200 000 faces (one group of
//! 100 000, three of 33 000, a little loose geometry). Slow and a measurement, not a check, so it is ignored:
//! `cargo test --release -p daedalus-core --test undo_bench -- --ignored --nocapture`

use daedalus_core::scene::{Context, Definition, Instance, Scene, Xform};
use daedalus_core::{Mesh, Model};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// A flat sheet of `n` x `n` quads, all wound the same way.
fn grid(n: u32) -> Mesh {
    let mut m = Mesh::new();
    for j in 0..=n {
        for i in 0..=n {
            m.add_vertex([i as f64 * 0.01, j as f64 * 0.01, 0.0]);
        }
    }
    let at = |i: u32, j: u32| j * (n + 1) + i;
    for j in 0..n {
        for i in 0..n {
            m.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    m
}

fn big_scene() -> Scene {
    let mut s = Scene::default();
    let loose = grid(10);
    s.root.mesh = loose;
    for (k, n) in [316u32, 182, 182, 182].into_iter().enumerate() {
        s.defs.push(Definition {
            name: format!("Group#{}", k + 1),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            ctx: Context { mesh: grid(n), instances: Vec::new() },
        });
        s.root.instances.push(Instance { def: k, xf: Xform::translation([k as f64 * 10.0, 5.0, 0.0]), hidden: false, layer: 0 });
    }
    s
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "a measurement"]
fn undo_memory_and_time_on_a_200k_face_model() {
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
