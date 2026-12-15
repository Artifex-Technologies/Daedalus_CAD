//! What it costs to split a face with many openings into triangles: a square plate with 100, 400, 1000 and 4000 round or
//! square holes in a grid (a perforated sheet, merged into one face), and holes in a column or a diagonal (every bridge
//! going to one corner, which the cells hand to the plain search). Slow and a measurement, so it is ignored:
//! `cargo test --release -p daedalus-core --test triangulate_bench -- --ignored --nocapture`

use daedalus_core::triangulate::triangulate_with_holes;
use std::time::Instant;

/// A plate's corners, its outline, its holes and its area less the holes'.
type Plate = (Vec<[f64; 3]>, Vec<u32>, Vec<Vec<u32>>, f64);

/// A plate `cols` x `rows` holes in size, a hole every unit (the outline half a unit round them), each hole `sides` corners
/// round its centre (4: a square, turned to lie square with the plate), clockwise.
fn plate(cols: usize, rows: usize, sides: usize) -> Plate {
    holes_at(cols as f64, rows as f64, sides, (0..rows).flat_map(|j| (0..cols).map(move |i| [i as f64 + 0.5, j as f64 + 0.5])))
}

/// A plate `w` x `h` with a hole of `sides` corners round each of `centres`.
fn holes_at(w: f64, h: f64, sides: usize, centres: impl Iterator<Item = [f64; 2]>) -> Plate {
    let mut positions = vec![[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
    let outer = vec![0, 1, 2, 3];
    let r = 0.3;
    let turn = if sides == 4 { std::f64::consts::FRAC_PI_4 } else { 0.0 };
    let mut holes = Vec::new();
    for [cx, cy] in centres {
        let from = positions.len() as u32;
        positions.extend((0..sides).rev().map(|k| {
            let a = turn + k as f64 / sides as f64 * std::f64::consts::TAU;
            [cx + r * a.cos(), cy + r * a.sin(), 0.0]
        }));
        holes.push((from..positions.len() as u32).collect());
    }
    let polygon = 0.5 * sides as f64 * r * r * (std::f64::consts::TAU / sides as f64).sin();
    let solid = w * h - holes.len() as f64 * polygon;
    (positions, outer, holes, solid)
}

fn area(positions: &[[f64; 3]], tris: &[[u32; 3]]) -> f64 {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| positions[v as usize]);
            0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]))
        })
        .sum()
}

#[test]
#[ignore = "a measurement"]
fn splitting_a_perforated_plate_into_triangles() {
    let mut plates = Vec::new();
    for (sides, name) in [(24, "round"), (4, "square")] {
        for (cols, rows) in [(10, 10), (20, 20), (40, 25), (80, 50)] {
            plates.push((format!("{name} holes in a grid"), plate(cols, rows, sides)));
        }
    }
    for n in [250, 1000] {
        let up = (0..n).map(|j| j as f64 + 0.5);
        plates.push(("holes in a column".into(), holes_at(1.0, n as f64, 8, up.clone().map(|y| [0.5, y]))));
        plates.push(("holes in a diagonal".into(), holes_at(n as f64, n as f64, 8, up.map(|t| [t, t]))));
    }
    for (name, (positions, outer, holes, want)) in plates {
        let t = Instant::now();
        let tris = triangulate_with_holes(&positions, &outer, &holes);
        let took = t.elapsed().as_secs_f64() * 1000.0;
        let got = area(&positions, &tris);
        assert!((got - want).abs() < 1e-9 * want, "{} {name}: {got} against {want}", holes.len());
        println!("{:4} {name:19} ({:6} corners): {took:9.2} ms, {} triangles", holes.len(), positions.len(), tris.len());
    }
}
