//! Section planes as drawn: which plane cuts each stretch of what is drawn, the cut's fill and the lines round the cut.
//! GPU-free: the renderer is handed what is worked out here, so it is tested without a window.
//!
//! The model's own cutting plane cuts everything; a group's or component's cuts only what is inside it (`Piece::cut`). The
//! fill is worked out a piece at a time (each group's own geometry is a solid of its own), from the closed loops the cut
//! makes (`section::fill`).

use daedalus_core::scene::Section;
use daedalus_core::Mesh;

/// From face `face` and vertex `vertex` of what is drawn on, up to the next span: the section plane of the group round
/// that geometry that cuts it (`Piece::cut`, in the model's coordinates), None where only the model's own plane cuts.
/// Each span is one piece: the open context's own geometry, or one group's or component's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub face: usize,
    pub vertex: u32,
    pub cut: Option<Section>,
}

/// The plane cutting face `f` of what is drawn (see [`Span`]).
pub fn cut_of_face(spans: &[Span], f: usize) -> Option<Section> {
    spans[..spans.partition_point(|s| s.face <= f)].last().and_then(|s| s.cut)
}

/// The plane cutting vertex `v` of what is drawn, and so the edges from it (see [`Span`]).
pub fn cut_of_vertex(spans: &[Span], v: u32) -> Option<Section> {
    spans[..spans.partition_point(|s| s.vertex <= v)].last().and_then(|s| s.cut)
}

/// A cut's fill as drawn: triangles in the model, drawn flat in the fill colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub positions: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// It lies on the plane of the group round it (`cut`) rather than on the model's: the model's plane still cuts it away
    /// where it lies beyond it, and its own plane does not.
    pub own: bool,
    /// The plane of the group round it: a fill on the model's plane is cut by it.
    pub cut: Option<Section>,
}

/// The faces of each span of `display` up to face `end`, with the span's plane.
fn spans_to(spans: &[Span], end: usize) -> impl Iterator<Item = (std::ops::Range<usize>, Option<Section>)> + '_ {
    spans.iter().enumerate().map(move |(k, s)| (s.face.min(end)..spans.get(k + 1).map_or(end, |n| n.face).min(end), s.cut))
}

/// The fills of what is drawn, faces up to `end` (what comes after, hidden geometry shown faded, has none): in each span,
/// where the model's own cutting plane `model` cuts it and where the plane of its group does.
pub fn fills(display: &Mesh, spans: &[Span], end: usize, model: Option<Section>) -> Vec<Fill> {
    let mut out = Vec::new();
    for (faces, cut) in spans_to(spans, end).filter(|(f, _)| !f.is_empty()) {
        for (plane, own) in model.map(|m| (m, false)).into_iter().chain(cut.map(|c| (c, true))) {
            let fill = daedalus_core::section::fill(display, faces.clone(), plane.point, plane.normal);
            if fill.faces.is_empty() {
                continue;
            }
            let triangles = fill.face_triangles().concat();
            out.push(Fill { positions: fill.positions, triangles, own, cut });
        }
    }
    out
}

/// How far the lines round a cut stand on the side their plane keeps, so the plane does not cut them away.
const HAIR: f64 = 1e-4;

/// The lines round the cuts in what is drawn, faces up to `end`: the model's plane's through every span, each group's
/// plane's through its own spans. Each piece of line is a hair on the side its plane keeps, with the plane that still
/// cuts it (the group's round a line of the model's cut; a line of a group's cut is cut by the model's plane alone).
pub fn cut_lines(display: &Mesh, spans: &[Span], end: usize, model: Option<Section>) -> Vec<([f64; 3], [f64; 3], Option<Section>)> {
    let mut out = Vec::new();
    for (faces, cut) in spans_to(spans, end).filter(|(f, _)| !f.is_empty()) {
        for (plane, still) in model.map(|m| (m, cut)).into_iter().chain(cut.map(|c| (c, None))) {
            let back = plane.normal.map(|c| -c * HAIR);
            let moved = |p: [f64; 3]| [p[0] + back[0], p[1] + back[1], p[2] + back[2]];
            let lines = daedalus_core::section::cut_lines(display, faces.clone(), plane.point, plane.normal);
            out.extend(lines.into_iter().map(|(a, b)| (moved(a), moved(b), still)));
        }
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

    fn area(f: &Fill) -> f64 {
        let p = |v: u32| f.positions[v as usize];
        f.triangles
            .iter()
            .map(|&[a, b, c]| {
                let (u, v) = ([0, 1, 2].map(|k| p(b)[k] - p(a)[k]), [0, 1, 2].map(|k| p(c)[k] - p(a)[k]));
                let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0
            })
            .sum()
    }

    /// Three cubes drawn one after the other: loose geometry 1 m across, then a group 2 m across cut by its own plane at
    /// half height, then another group 1 m across.
    fn drawn() -> (Mesh, Vec<Span>, Section) {
        let mut m = Mesh::new();
        add_box(&mut m, [0.0; 3], [1.0; 3]);
        add_box(&mut m, [3.0, 0.0, 0.0], [5.0, 2.0, 2.0]);
        add_box(&mut m, [7.0, 0.0, 0.0], [8.0, 1.0, 1.0]);
        let group = Section { point: [0.0, 0.0, 1.0], normal: [0.0, 0.0, 1.0], active: true };
        let spans = vec![
            Span { face: 0, vertex: 0, cut: None },
            Span { face: 6, vertex: 8, cut: Some(group) },
            Span { face: 12, vertex: 16, cut: None },
        ];
        (m, spans, group)
    }

    #[test]
    fn a_plane_inside_a_group_fills_and_outlines_only_that_group() {
        let (m, spans, group) = drawn();
        let fills = fills(&m, &spans, m.faces.len(), None);
        assert_eq!(fills.len(), 1, "only the group's cube is cut");
        assert!(fills[0].own);
        assert!((area(&fills[0]) - 4.0).abs() < 1e-9, "the group's 2 m square: {}", area(&fills[0]));
        assert!(fills[0].positions.iter().all(|p| (3.0..=5.0).contains(&p[0]) && p[2] == 1.0));
        let lines = cut_lines(&m, &spans, m.faces.len(), None);
        assert_eq!(lines.len(), 4, "round the group's cube alone");
        assert!(lines.iter().all(|(a, _, still)| a[0] >= 3.0 && a[2] < 1.0 && still.is_none()), "a hair below its plane");
        // which plane each face and corner of what is drawn is cut by
        assert_eq!((cut_of_face(&spans, 5), cut_of_face(&spans, 6), cut_of_face(&spans, 11)), (None, Some(group), Some(group)));
        assert_eq!((cut_of_vertex(&spans, 15), cut_of_vertex(&spans, 16)), (Some(group), None));
    }

    #[test]
    fn the_model_s_plane_fills_every_piece_and_the_group_s_plane_still_cuts_that_fill() {
        let (m, spans, group) = drawn();
        // standing up across x at 0.5 from each cube's near side would miss some: a plane along y through them all
        let model = Section { point: [0.0, 0.5, 0.0], normal: [0.0, 1.0, 0.0], active: true };
        let fills = fills(&m, &spans, m.faces.len(), Some(model));
        assert_eq!(fills.len(), 4, "the three cubes on the model's plane, and the group's own cut");
        let on_model: Vec<&Fill> = fills.iter().filter(|f| !f.own).collect();
        assert_eq!(on_model.len(), 3);
        assert!(on_model.iter().all(|f| f.positions.iter().all(|p| p[1] == 0.5)));
        assert_eq!(on_model.iter().map(|f| f.cut).collect::<Vec<_>>(), vec![None, Some(group), None], "the group's plane cuts its fill");
        assert!((on_model.iter().map(|f| area(f)).sum::<f64>() - 6.0).abs() < 1e-9, "1 + 4 + 1");
        // what is drawn past `end` (hidden geometry shown faded) has no fill
        assert_eq!(super::fills(&m, &spans, 12, Some(model)).len(), 3);
        let lines = cut_lines(&m, &spans, m.faces.len(), Some(model));
        assert_eq!(lines.len(), 16, "four round each cube on the model's plane, four round the group's own cut");
        assert_eq!(lines.iter().filter(|l| l.2 == Some(group)).count(), 4, "the group's plane cuts the model's lines in it");
    }
}
