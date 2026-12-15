//! The big model the measurements run on: about 200 000 faces (one group of 100 000, three of 33 000, a little loose geometry).

use daedalus_core::scene::{Context, Definition, Instance, Scene, Xform};
use daedalus_core::Mesh;

/// A flat sheet of `n` x `n` quads, all wound the same way.
pub fn grid(n: u32) -> Mesh {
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

pub fn big_scene() -> Scene {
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
            sections: Vec::new(),
            ctx: Context { mesh: grid(n), instances: Vec::new() },
        });
        s.root.instances.push(Instance {
            def: k,
            xf: Xform::translation([k as f64 * 10.0, 5.0, 0.0]),
            hidden: false,
            layer: 0,
            paint: None,
            id: 0,
        });
    }
    s
}
