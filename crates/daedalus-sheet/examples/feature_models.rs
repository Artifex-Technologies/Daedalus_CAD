//! The made-up parts in the README's Stress Test and sheet-metal pictures, drawn with the same calls the tools make.
//!
//!     cargo run -p daedalus-sheet --example feature_models -- OUT_FOLDER
//!
//! writes `bracket.ddls` (an angle bracket, a group, for Stress Test) and `tray.ddls` (a sheet-metal part: a plate with
//! two flanges, a jog and a hole).

use daedalus_core::model::Model;
use daedalus_sheet::part::{FlangePosition, part_from_face};
use daedalus_sheet::sheet::{ReliefShape, RuleValues};
use std::path::Path;

const STEEL: [u8; 3] = [176, 182, 190];

fn points(m: &Model, f: usize) -> Vec<[f64; 3]> {
    let h = m.mesh();
    h.face_vertices(f).iter().map(|&v| h.positions[v as usize]).collect()
}

/// The first face whose corners and normal pass `pred`.
fn find(m: &Model, pred: impl Fn(&[[f64; 3]], [f64; 3]) -> bool) -> usize {
    (0..m.mesh().face_count()).find(|&f| pred(&points(m, f), m.mesh().face_normal(f))).expect("the face looked for is there")
}

/// An angle bracket: a 120 x 60 mm base 10 mm thick with a 10 mm upright 80 mm high on its back edge.
fn bracket() -> Model {
    let mut m = Model::new();
    m.add_rectangle([0.0; 3], [0.12, 0.0, 0.0], [0.0, 0.06, 0.0]).unwrap();
    m.push_pull(0, 0.01).unwrap();
    // the upright: a strip of the top face along the back edge, pulled up
    m.add_rectangle([0.0, 0.05, 0.01], [0.12, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
    let strip = find(&m, |p, n| n[2] > 0.9 && p.iter().all(|q| q[1] > 0.0499 && (q[2] - 0.01).abs() < 1e-9));
    m.push_pull(strip, 0.08).unwrap();
    let all: Vec<usize> = (0..m.mesh().face_count()).collect();
    m.paint(&all, Some(STEEL.into())).unwrap();
    m.make_group(&all, &[], false).unwrap();
    m
}

/// A 2 mm steel tray: a 160 x 90 mm plate made a sheet-metal part, a flange up on each long edge, a jog across it and a hole.
fn tray() -> Model {
    let mut m = Model::new();
    m.add_rectangle([0.0; 3], [0.16, 0.0, 0.0], [0.0, 0.09, 0.0]).unwrap();
    let rule = RuleValues { k_factor: 0.44, bend_radius: 2.0, corner_relief_shape: ReliefShape::Rectangular, ..RuleValues::steel(2.0) };
    let mesh = m.mesh().to_mesh();
    // part mm: the plate is x 0..160, y 0..90, its top at z 2
    let (mut part, place) = part_from_face(&mesh, 0, "Mild steel 2 mm", rule).unwrap();
    // a 10 mm jog across the plate 45 mm from its end, two 45 degree bends
    part.add_jog([45.0, 0.0, 2.0], [45.0, 90.0, 2.0], 10.0, 45.0, false).unwrap();
    // 25 mm flanges up on the long edges of the larger panel, their outsides flush with the plate's edges
    part.add_flange([110.0, 0.0, 2.0], 25.0, 90.0, FlangePosition::Inside, false).unwrap();
    part.add_flange([110.0, 90.0, 2.0], 25.0, 90.0, FlangePosition::Inside, false).unwrap();
    // a 20 mm round hole in the base
    part.add_hole(None, [110.0, 45.0], true, [20.0, 20.0]).unwrap();
    let faces = part.faces(false).unwrap();
    m.place_part("Sheet Part", part.to_text(), &faces, &place, Some(0)).unwrap();
    m
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: feature_models OUT_FOLDER");
    let out = Path::new(&out);
    std::fs::create_dir_all(out).unwrap();
    daedalus_io::save_scene(&bracket().document(), &out.join("bracket.ddls")).unwrap();
    daedalus_io::save_scene(&tray().document(), &out.join("tray.ddls")).unwrap();
}
