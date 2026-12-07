//! What it costs to split the geometry being edited into triangles and edges after an edit, on the big model's biggest group
//! (about 100 000 faces, open): slow and a measurement, so it is ignored:
//! `cargo test --release -p daedalus-core --test split_bench -- --ignored --nocapture`

mod common;

use common::big_scene;
use daedalus_core::split::SplitCache;
use daedalus_core::Model;
use std::time::Instant;

type Edit<'a> = &'a dyn Fn(&mut Model);

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "a measurement"]
fn splitting_the_open_group_after_an_edit() {
    let mut m = Model::from_scene(big_scene()).unwrap();
    m.open(0).unwrap();
    m.paint(&[10], Some([200, 40, 30].into())).unwrap();
    let mut cache = SplitCache::default();
    let t = Instant::now();
    cache.update(&m.mesh().to_mesh(), false);
    println!("first split, everything: {:7.2} ms ({} faces)", ms(t), cache.tris().len());
    let edits: [(&str, Edit); 4] = [
        ("paint a face", &|m| m.paint(&[11], Some([20, 40, 30].into())).unwrap()),
        ("erase a face", &|m| m.erase_face(5000).unwrap()),
        ("draw a line across a face", &|m| {
            m.add_line([0.505, 1.0, 0.0], [0.505, 1.2, 0.0]).unwrap();
        }),
        ("push/pull a face", &|m| {
            m.push_pull(40_000, 0.01).unwrap();
        }),
    ];
    for (name, edit) in edits {
        edit(&mut m);
        let display = m.mesh().to_mesh();
        let t = Instant::now();
        let whole = (display.face_triangles_with(false), display.edges_to_draw(false));
        let before = ms(t);
        let t = Instant::now();
        cache.update(&display, false);
        let after = ms(t);
        // and a copy of it, which is what a caller that changes what it is given (the viewer adds the groups) makes
        let t = Instant::now();
        let copy = (cache.tris().to_vec(), cache.edges().to_vec());
        let copied = ms(t);
        assert_eq!(copy, whole, "the same split");
        println!("{name:26} whole {before:7.2} ms, kept {after:7.2} ms ({} faces split), a copy of it {copied:5.2} ms", cache.made);
    }
}
