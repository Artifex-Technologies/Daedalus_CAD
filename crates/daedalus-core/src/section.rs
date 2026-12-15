//! Where a section plane cuts the model: the lines drawn round the cut (SketchUp's section cut lines), the closed loops they
//! join into, and the fill inside them.

use crate::{Mesh, Plane};
use std::collections::HashMap;
use std::ops::Range;

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where the edge from `a` to `b` crosses the plane, given each end's distance in front of it. Worked out from the end that
/// comes first by its coordinates, and an end on the plane taken as it is, so the faces either side of an edge (and every
/// edge through a corner on the plane) give the same point to the bit, and the pieces of line join.
fn crossing(a: [f64; 3], da: f64, b: [f64; 3], db: f64) -> [f64; 3] {
    let ((p, dp), (q, dq)) = if a <= b { ((a, da), (b, db)) } else { ((b, db), (a, da)) };
    if dp == 0.0 {
        return p;
    }
    if dq == 0.0 {
        return q;
    }
    let t = dp / (dp - dq);
    [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t, p[2] + (q[2] - p[2]) * t]
}

/// The pieces of line where the plane through `point` with normal `normal` crosses faces `faces` of `mesh`. Each face is
/// cut whole (not by its triangles), so a concave face gives one piece per span inside it and no lines across it.
pub fn cut_lines(mesh: &Mesh, faces: Range<usize>, point: [f64; 3], normal: [f64; 3]) -> Vec<([f64; 3], [f64; 3])> {
    let off = dot(point, normal);
    // a corner within the faces' tolerance of the plane is on it: a plane placed on a face that is not square to an axis
    // has that face's corners on it only to rounding, and every edge between them would cross it
    let near = crate::mesh::tolerance_within(crate::mesh::bounds_of(
        faces.clone().flat_map(|f| mesh.loops(f)).flatten().map(|&v| &mesh.positions[v as usize]),
    ));
    // a vertex on the plane counts as in front, so a crossing there is found once
    let side = |p: [f64; 3]| Some(dot(p, normal) - off).filter(|d| d.abs() > near).unwrap_or(0.0);
    let mut out = Vec::new();
    for fi in faces {
        let mut hits: Vec<[f64; 3]> = Vec::new();
        // the outline and the holes: a cut through a window gives two pieces, one each side of it
        for (f, n, i) in mesh.loops(fi).flat_map(|f| (0..f.len()).map(move |i| (f, f.len(), i))) {
            let (a, b) = (mesh.positions[f[i] as usize], mesh.positions[f[(i + 1) % n] as usize]);
            let (da, db) = (side(a), side(b));
            if (da >= 0.0) != (db >= 0.0) {
                hits.push(crossing(a, da, b, db));
            }
        }
        if hits.len() < 2 {
            continue;
        }
        // along the cut line through the face: pair the crossings in order
        let far = hits.iter().copied().fold((hits[0], 0.0f64), |best, p| {
            let d =
                dot([p[0] - hits[0][0], p[1] - hits[0][1], p[2] - hits[0][2]], [p[0] - hits[0][0], p[1] - hits[0][1], p[2] - hits[0][2]]);
            if d > best.1 {
                (p, d)
            } else {
                best
            }
        });
        let dir = [far.0[0] - hits[0][0], far.0[1] - hits[0][1], far.0[2] - hits[0][2]];
        hits.sort_by(|p, q| dot(*p, dir).total_cmp(&dot(*q, dir)));
        // a face touching the plane at a corner only gives a piece of no length
        out.extend(hits.as_chunks::<2>().0.iter().filter(|pair| pair[0] != pair[1]).map(|pair| (pair[0], pair[1])));
    }
    out
}

/// The cut lines of faces `faces` joined end to end into closed loops, each its corners in order (the first not repeated at
/// the end). A run that does not close, where the plane cuts an open surface, is left out.
pub fn cut_loops(mesh: &Mesh, faces: Range<usize>, point: [f64; 3], normal: [f64; 3]) -> Vec<Vec<[f64; 3]>> {
    let lines = cut_lines(mesh, faces, point, normal);
    let key = |p: [f64; 3]| p.map(f64::to_bits);
    let mut at: HashMap<[u64; 3], Vec<usize>> = HashMap::new();
    for (i, &(a, b)) in lines.iter().enumerate() {
        at.entry(key(a)).or_default().push(i);
        at.entry(key(b)).or_default().push(i);
    }
    let mut used = vec![false; lines.len()];
    let mut out = Vec::new();
    for first in 0..lines.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let (start, mut end) = lines[first];
        let mut ring = vec![start];
        let closed = loop {
            if key(end) == key(start) {
                break true;
            }
            ring.push(end);
            let Some(&next) = at[&key(end)].iter().find(|&&j| !used[j]) else { break false };
            used[next] = true;
            let (a, b) = lines[next];
            end = if key(a) == key(end) { b } else { a };
        };
        if closed && ring.len() >= 3 {
            out.push(ring);
        }
    }
    out
}

/// The signed area of a loop in the plane (positive counter-clockwise).
fn area(l: &[[f64; 2]]) -> f64 {
    (0..l.len()).map(|i| l[i][0] * l[(i + 1) % l.len()][1] - l[(i + 1) % l.len()][0] * l[i][1]).sum::<f64>() / 2.0
}

/// Whether `p` lies inside loop `l` (crossings of a ray along +x, counted).
fn inside(l: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut odd = false;
    for i in 0..l.len() {
        let (a, b) = (l[i], l[(i + 1) % l.len()]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            odd = !odd;
        }
    }
    odd
}

/// The cut's fill (SketchUp's section fill): faces in the plane covering what the closed loops of faces `faces` enclose, a
/// loop inside another an opening in it and a loop inside that a face again, each facing the side the plane cuts away.
/// Give it one solid's faces at a time: two solids that overlap would make openings in each other. Empty where nothing
/// closes.
pub fn fill(mesh: &Mesh, faces: Range<usize>, point: [f64; 3], normal: [f64; 3]) -> Mesh {
    let mut out = Mesh::new();
    let Some(plane) = Plane::from_point_normal(point, normal) else { return out };
    let loops = cut_loops(mesh, faces, point, normal);
    let flat: Vec<Vec<[f64; 2]>> = loops.iter().map(|l| l.iter().map(|&p| plane.to_local(p)).collect()).collect();
    let areas: Vec<f64> = flat.iter().map(|l| area(l)).collect();
    // a loop of no area (the cut grazing an edge) encloses nothing: one whose area is next to nothing beside its length
    let flat_loop = |l: &[[f64; 2]], a: f64| {
        let length: f64 = (0..l.len()).map(|i| (l[(i + 1) % l.len()][0] - l[i][0]).hypot(l[(i + 1) % l.len()][1] - l[i][1])).sum();
        a.abs() <= length * length * 1e-12
    };
    let kept: Vec<usize> = (0..loops.len()).filter(|&i| !flat_loop(&flat[i], areas[i])).collect();
    // the loops round each: a larger loop holding its first corner, looked for only among the loops whose box covers the
    // grid cell that corner is in, so a cut through a plate of a thousand holes does not try every loop against every other
    let boxes: Vec<[f64; 4]> = kept
        .iter()
        .map(|&i| {
            flat[i]
                .iter()
                .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
        })
        .collect();
    let all = boxes
        .iter()
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let cells = (kept.len() as f64).sqrt().ceil().max(1.0) as usize;
    let cell = |x: f64, axis: usize| (((x - all[axis]) / (all[axis + 2] - all[axis]) * cells as f64) as usize).min(cells - 1);
    let mut grid: Vec<Vec<usize>> = vec![Vec::new(); cells * cells];
    for (k, b) in boxes.iter().enumerate() {
        for x in cell(b[0], 0)..=cell(b[2], 0) {
            for y in cell(b[1], 1)..=cell(b[3], 1) {
                grid[y * cells + x].push(k);
            }
        }
    }
    let around: Vec<Vec<usize>> = (0..kept.len())
        .map(|k| {
            let p = flat[kept[k]][0];
            let holds = |j: usize| {
                let b = boxes[j];
                j != k && areas[kept[j]].abs() > areas[kept[k]].abs() && (b[0]..=b[2]).contains(&p[0]) && (b[1]..=b[3]).contains(&p[1])
            };
            grid[cell(p[1], 1) * cells + cell(p[0], 0)].iter().copied().filter(|&j| holds(j) && inside(&flat[kept[j]], p)).collect()
        })
        .collect();
    let ring = |out: &mut Mesh, i: usize, ccw: bool| -> Vec<u32> {
        let mut ring: Vec<u32> = loops[i].iter().map(|&p| out.add_vertex(p)).collect();
        if (areas[i] > 0.0) != ccw {
            ring.reverse();
        }
        ring
    };
    // even depth: a face, counter-clockwise about the normal, so it faces the side cut away
    let mut face_of: HashMap<usize, usize> = HashMap::new();
    for k in (0..kept.len()).filter(|&k| around[k].len().is_multiple_of(2)) {
        let r = ring(&mut out, kept[k], true);
        out.add_face(r);
        face_of.insert(k, out.faces.len() - 1);
    }
    // odd depth: an opening in the loop just round it
    for k in (0..kept.len()).filter(|&k| !around[k].len().is_multiple_of(2)) {
        let parent = around[k].iter().find(|&&j| around[j].len() + 1 == around[k].len());
        let Some(&f) = parent.and_then(|j| face_of.get(j)) else { continue };
        let r = ring(&mut out, kept[k], false);
        let mut holes = out.holes_of(f).to_vec();
        holes.push(r);
        out.set_holes(f, holes);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box from `lo` to `hi`, its faces facing out, into `m`.
    fn add_box(m: &mut Mesh, lo: [f64; 3], hi: [f64; 3]) {
        let b = m.positions.len() as u32;
        for z in [lo[2], hi[2]] {
            for (x, y) in [(lo[0], lo[1]), (hi[0], lo[1]), (hi[0], hi[1]), (lo[0], hi[1])] {
                m.add_vertex([x, y, z]);
            }
        }
        for f in [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]] {
            m.add_face(f.iter().map(|&v| v + b).collect());
        }
    }

    fn cross(u: [f64; 3], v: [f64; 3]) -> [f64; 3] {
        [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    }

    /// The fill's area, from its triangles (openings left out), and the way its triangles face, summed.
    fn filled(fill: &Mesh) -> (f64, [f64; 3]) {
        let p = |v: u32| fill.positions[v as usize];
        let mut sum = [0.0; 3];
        let mut total = 0.0;
        for &[a, b, c] in fill.face_triangles().iter().flatten() {
            let n = cross([0, 1, 2].map(|k| p(b)[k] - p(a)[k]), [0, 1, 2].map(|k| p(c)[k] - p(a)[k]));
            total += dot(n, n).sqrt() / 2.0;
            sum = [0, 1, 2].map(|k| sum[k] + n[k]);
        }
        (total, sum)
    }

    #[test]
    fn a_cube_cut_through_the_middle_gives_a_square() {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [1.0; 3]);
        let lines = cut_lines(&m, 0..6, [0.0, 0.0, 0.5], [0.0, 0.0, 1.0]);
        assert_eq!(lines.len(), 4, "one piece on each side wall");
        let total: f64 = lines.iter().map(|(a, b)| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()).sum();
        assert!((total - 4.0).abs() < 1e-5);
        assert!(lines.iter().all(|(a, b)| (a[2] - 0.5).abs() < 1e-6 && (b[2] - 0.5).abs() < 1e-6));
        assert!(cut_lines(&m, 0..6, [0.0, 0.0, 2.0], [0.0, 0.0, 1.0]).is_empty(), "a plane above it misses it");
    }

    #[test]
    fn a_concave_face_is_cut_in_two_spans() {
        // a U shape standing up in the x-z plane, cut across both arms
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [3.0, 0.0, 2.0],
            [2.0, 0.0, 2.0],
            [2.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 0.0, 2.0],
            [0.0, 0.0, 2.0],
        ] {
            m.add_vertex(p);
        }
        m.add_face((0..8).collect());
        let lines = cut_lines(&m, 0..1, [0.0, 0.0, 1.5], [0.0, 0.0, 1.0]);
        assert_eq!(lines.len(), 2);
        assert!(cut_loops(&m, 0..1, [0.0, 0.0, 1.5], [0.0, 0.0, 1.0]).is_empty(), "a lone face closes no loop");
    }

    #[test]
    fn a_slanted_cut_through_a_cube_closes_into_one_loop_and_is_filled_whole() {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [1.0; 3]);
        // tilted about the y axis: each face's crossings are worked out apart, and still meet to the bit
        let n = [0.3f64, 0.0, 1.0];
        let len = dot(n, n).sqrt();
        let n = n.map(|c| c / len);
        let loops = cut_loops(&m, 0..6, [0.5, 0.5, 0.5], n);
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].len(), 4);
        let fill = fill(&m, 0..6, [0.5, 0.5, 0.5], n);
        assert_eq!(fill.faces.len(), 1);
        // the cut is a rectangle 1 across y and 1 / cos(tilt) across x
        let (area, way) = filled(&fill);
        assert!((area - 1.0 / n[2]).abs() < 1e-9, "{area}");
        assert!(dot(way, n) > 0.0, "it faces the side cut away");
    }

    #[test]
    fn a_tube_is_filled_round_its_opening_and_a_solid_inside_it_is_filled_again() {
        // a square tube standing up: walls from 0 to 3 outside, 1 to 2 inside, made as one mesh with its inner walls facing in
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [3.0; 3]);
        let inner = m.faces.len();
        add_box(&mut m, [1.0, 1.0, -1.0], [2.0, 2.0, 4.0]);
        for f in &mut m.faces[inner..] {
            f.reverse();
        }
        let fill = fill(&m, 0..m.faces.len(), [0.0, 0.0, 1.5], [0.0, 0.0, 1.0]);
        assert_eq!(fill.faces.len(), 1);
        assert_eq!(fill.holes_of(0).len(), 1, "the inner loop is an opening");
        assert!((filled(&fill).0 - 8.0).abs() < 1e-9, "9 less 1: {}", filled(&fill).0);
        // a rod standing in the opening: a third loop, inside the opening, is filled again
        add_box(&mut m, [1.25, 1.25, 0.0], [1.75, 1.75, 3.0]);
        let fill = super::fill(&m, 0..m.faces.len(), [0.0, 0.0, 1.5], [0.0, 0.0, 1.0]);
        assert_eq!(fill.faces.len(), 2);
        assert!((filled(&fill).0 - 8.25).abs() < 1e-9, "{}", filled(&fill).0);
    }

    #[test]
    fn a_plane_on_a_face_fills_that_face_and_one_past_or_grazing_the_solid_fills_nothing() {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [2.0; 3]);
        // the side walls' top corners lie on the plane: their crossings are those corners, and the loop closes round the top
        let fill = fill(&m, 0..6, [0.0, 0.0, 2.0], [0.0, 0.0, 1.0]);
        assert_eq!(fill.faces.len(), 1);
        assert!((filled(&fill).0 - 4.0).abs() < 1e-9);
        assert!(super::fill(&m, 0..6, [0.0, 0.0, 3.0], [0.0, 0.0, 1.0]).faces.is_empty());
        assert!(super::fill(&m, 0..6, [0.0, 0.0, 1.0], [0.0; 3]).faces.is_empty(), "no normal, no plane");
        // a plane touching the top's front edge only, leaning over it: the cut is that edge, there and back, and fills nothing
        let lean = [0.0, -1.0, 1.0].map(|c: f64| c / 2f64.sqrt());
        assert_eq!(cut_lines(&m, 0..6, [0.0, 0.0, 2.0], lean).len(), 2);
        assert!(super::fill(&m, 0..6, [0.0, 0.0, 2.0], lean).faces.is_empty());
    }

    #[test]
    fn a_plane_on_a_slanted_face_fills_that_whole_face() {
        // a unit cube turned so no face is square to an axis: its corners lie on their faces' planes only to rounding, as
        // the Section Plane tool's plane lies on the face clicked
        for (u, v) in [([0.36, 0.48, 0.8], [0.8, -0.6, 0.0]), ([0.6, 0.0, 0.8], [0.0, 1.0, 0.0])] {
            let w = cross(u, v);
            let mut m = Mesh::new();
            add_box(&mut m, [0.0; 3], [1.0; 3]);
            for p in &mut m.positions {
                *p = [0, 1, 2].map(|k| p[0] * u[k] + p[1] * v[k] + p[2] * w[k]);
            }
            for f in 0..6 {
                let c: Vec<[f64; 3]> = m.faces[f].iter().map(|&i| m.positions[i as usize]).collect();
                let centre = [0, 1, 2].map(|k| c.iter().map(|p| p[k]).sum::<f64>() / 4.0);
                let n = cross([0, 1, 2].map(|k| c[1][k] - c[0][k]), [0, 1, 2].map(|k| c[2][k] - c[1][k]));
                let n = n.map(|x| x / dot(n, n).sqrt());
                assert_eq!(cut_lines(&m, 0..6, centre, n).len(), 4, "face {f} of {u:?}: one piece along each wall round it");
                let (area, way) = filled(&fill(&m, 0..6, centre, n));
                assert!((area - 1.0).abs() < 1e-9, "face {f} of {u:?}: {area}");
                assert!(dot(way, n) > 0.0);
            }
        }
    }

    #[test]
    fn a_tube_round_many_rods_is_filled_round_its_opening_and_each_rod_again() {
        // a square tube 10 across with an opening 8 across, and a hundred rods 0.4 across standing in the opening
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [10.0, 10.0, 3.0]);
        let inner = m.faces.len();
        add_box(&mut m, [1.0, 1.0, -1.0], [9.0, 9.0, 4.0]);
        for f in &mut m.faces[inner..] {
            f.reverse();
        }
        for i in 0..10 {
            for j in 0..10 {
                let (x, y) = (1.2 + 0.8 * i as f64, 1.2 + 0.8 * j as f64);
                add_box(&mut m, [x, y, 0.0], [x + 0.4, y + 0.4, 3.0]);
            }
        }
        let fill = fill(&m, 0..m.faces.len(), [0.0, 0.0, 1.5], [0.0, 0.0, 1.0]);
        assert_eq!(fill.faces.len(), 101);
        assert_eq!((0..101).map(|f| fill.holes_of(f).len()).sum::<usize>(), 1, "the opening alone");
        assert!((filled(&fill).0 - 52.0).abs() < 1e-9, "100 less 64, and 100 times 0.16: {}", filled(&fill).0);
    }

    #[test]
    fn only_the_faces_given_are_cut() {
        // two boxes side by side, the second's faces after the first's
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [1.0; 3]);
        add_box(&mut m, [2.0, 0.0, 0.0], [4.0, 1.0, 1.0]);
        let both = fill(&m, 0..12, [0.0, 0.0, 0.5], [0.0, 0.0, 1.0]);
        assert_eq!(both.faces.len(), 2);
        assert!((filled(&both).0 - 3.0).abs() < 1e-9);
        let second = fill(&m, 6..12, [0.0, 0.0, 0.5], [0.0, 0.0, 1.0]);
        assert!((filled(&second).0 - 2.0).abs() < 1e-9);
    }
}
