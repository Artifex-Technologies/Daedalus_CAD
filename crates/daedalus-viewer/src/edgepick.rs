//! The edge under the mouse: what a click near an edge or loose line takes (Select, Eraser, Chamfer, Fillet, Trim, Extend,
//! Flip Edge), and how far along it the click is. Works from the camera and the display mesh, so it needs no GPU.

use crate::camera::Camera;
use daedalus_core::Mesh;
use glam::DVec3;

/// What is on screen, as the viewer keeps it: the display mesh, its faces as triangles (a face in front hides an edge) and
/// the edges drawn, of which those between vertices below `active_vertices` (the geometry being edited) can be taken.
pub struct Screen<'a> {
    pub camera: &'a Camera,
    /// The viewport, in pixels.
    pub size: (f32, f32),
    pub mesh: &'a Mesh,
    pub tris: &'a [Vec<[u32; 3]>],
    pub edges: &'a [(u32, u32)],
    pub active_vertices: u32,
}

impl Screen<'_> {
    /// The edge or loose line of the geometry being edited nearest `cursor` on screen, within `reach` pixels, if no face
    /// stands in front of it (lower vertex first): what a Select click near a line takes, as in SketchUp, rather than the
    /// face behind.
    pub fn edge_at(&self, cursor: (f32, f32), reach: f32) -> Option<[u32; 2]> {
        let (w, h) = self.size;
        let (origin, dir) = self.camera.ray(cursor.0, cursor.1, w, h);
        let face_t = self.mesh.pick_triangles(self.tris, origin.into(), dir.into()).map(|(_, t)| t);
        let mut best: Option<([u32; 2], f32)> = None;
        for &(a, b) in self.edges {
            if a >= self.active_vertices || b >= self.active_vertices {
                continue;
            }
            let (pa, pb) = (self.at(a), self.at(b));
            let (Some(sa), Some(sb)) = (self.camera.project(pa, w, h), self.camera.project(pb, w, h)) else { continue };
            let d = segment_distance(cursor, sa, sb);
            if d > reach || best.is_some_and(|(_, bd)| d >= bd) {
                continue;
            }
            // the point of the edge under the mouse (nearest the pick ray: in perspective it is not the same fraction of the
            // way along as on screen) must not be hidden by a face nearer the eye (its own faces are at the same depth, so
            // they do not hide it)
            let q = pa + (pb - pa) * nearest(origin, dir, pa, pb);
            let depth = (q - origin).dot(dir);
            if face_t.is_some_and(|t| depth > t * 1.001 + 1e-3 * (1.0 + depth.abs())) {
                continue;
            }
            best = Some(([a.min(b), a.max(b)], d));
        }
        best.map(|(e, _)| e)
    }

    /// How far along the edge `a`-`b` (0 at `a`, 1 at `b`) `cursor` is: where the pick ray passes nearest to it.
    pub fn along(&self, cursor: (f32, f32), a: u32, b: u32) -> f64 {
        let (origin, dir) = self.camera.ray(cursor.0, cursor.1, self.size.0, self.size.1);
        nearest(origin, dir, self.at(a), self.at(b))
    }

    fn at(&self, v: u32) -> DVec3 {
        DVec3::from(self.mesh.positions[v as usize])
    }
}

/// The section plane whose outline is nearest `cursor` on screen, within `reach` pixels: `outline` is each plane's segments
/// (`Tools::section_segments`), drawn over everything, so nothing hides them.
pub fn section_at(
    camera: &Camera,
    size: (f32, f32),
    outline: &[(usize, [f64; 3], [f64; 3])],
    cursor: (f32, f32),
    reach: f32,
) -> Option<usize> {
    let on_screen = |p: [f64; 3]| camera.project(DVec3::from(p), size.0, size.1);
    outline
        .iter()
        .filter_map(|&(i, a, b)| Some((i, segment_distance(cursor, on_screen(a)?, on_screen(b)?))))
        .filter(|&(_, d)| d <= reach)
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .map(|(i, _)| i)
}

/// How far along the segment `pa`-`pb` (0 at `pa`, 1 at `pb`) its point nearest the line through `origin` along `dir` is
/// (the middle when they are parallel).
fn nearest(origin: DVec3, dir: DVec3, pa: DVec3, pb: DVec3) -> f64 {
    let (e, r) = (pb - pa, pa - origin);
    let (ee, de, dr, er) = (e.dot(e), dir.dot(e), dir.dot(r), e.dot(r));
    let denom = ee * dir.dot(dir) - de * de;
    if denom.abs() < 1e-18 {
        return 0.5;
    }
    ((de * dr - dir.dot(dir) * er) / denom).clamp(0.0, 1.0)
}

/// Distance in pixels from point `p` to the segment `a`-`b` on screen.
pub fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{Tool, Tools};
    use daedalus_core::Model;

    const SIZE: (f32, f32) = (800.0, 600.0);
    /// The viewer's pick reach on a screen of one pixel a point.
    const REACH: f32 = crate::EDGE_PICK_RADIUS;

    /// What the viewer shows of a model: its mesh, the faces' triangles and the edges drawn.
    struct Shown {
        mesh: Mesh,
        tris: Vec<Vec<[u32; 3]>>,
        edges: Vec<(u32, u32)>,
    }

    impl Shown {
        fn of(model: &Model) -> Shown {
            let mesh = model.mesh().to_mesh();
            Shown { tris: mesh.face_triangles(), edges: mesh.visible_edges(), mesh }
        }

        fn screen<'a>(&'a self, camera: &'a Camera) -> Screen<'a> {
            Screen {
                camera,
                size: SIZE,
                mesh: &self.mesh,
                tris: &self.tris,
                edges: &self.edges,
                active_vertices: self.mesh.positions.len() as u32,
            }
        }

        fn vertex(&self, p: [f64; 3]) -> u32 {
            self.mesh.positions.iter().position(|&q| q == p).expect("a corner there") as u32
        }

        fn edge(&self, p: [f64; 3], q: [f64; 3]) -> [u32; 2] {
            let (a, b) = (self.vertex(p), self.vertex(q));
            [a.min(b), a.max(b)]
        }
    }

    /// A unit block.
    fn block() -> Model {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        m
    }

    /// Where `p` is drawn on screen.
    fn drawn(camera: &Camera, p: [f64; 3]) -> (f32, f32) {
        camera.project(DVec3::from(p), SIZE.0, SIZE.1).expect("in front of the eye")
    }

    #[test]
    fn a_click_near_an_edge_takes_it_unless_a_face_hides_it() {
        let model = block();
        let shown = Shown::of(&model);
        // the opening view: from the front, right and above
        let camera = Camera::fit(DVec3::ZERO, DVec3::ONE);
        let screen = shown.screen(&camera);
        // the upright edge nearest the eye, clicked 3 px beside its point a quarter of the way up
        let (x, y) = drawn(&camera, [1.0, 0.0, 0.25]);
        let click = (x + 3.0, y);
        let upright = shown.edge([1.0, 0.0, 0.0], [1.0, 0.0, 1.0]);
        assert_eq!(screen.edge_at(click, REACH), Some(upright));
        let t = screen.along(click, shown.vertex([1.0, 0.0, 0.0]), shown.vertex([1.0, 0.0, 1.0]));
        assert!((t - 0.25).abs() < 0.02, "{t}");
        assert!((screen.along(click, shown.vertex([1.0, 0.0, 1.0]), shown.vertex([1.0, 0.0, 0.0])) - 0.75).abs() < 0.02);
        // the middle of the top face is too far from every edge
        assert_eq!(screen.edge_at(drawn(&camera, [0.5, 0.5, 1.0]), REACH), None);
        // the edge along the back of the bottom lies under the front face: not taken, though it is drawn there
        let hidden = drawn(&camera, [0.0, 0.5, 0.0]);
        assert_eq!(screen.edge_at(hidden, REACH), None);
        let bare = Screen { tris: &[], ..screen };
        assert_eq!(bare.edge_at(hidden, REACH), Some(shown.edge([0.0, 0.0, 0.0], [0.0, 1.0, 0.0])));
        // nor is an edge outside the geometry being edited
        let outside = Screen { active_vertices: 0, ..screen };
        assert_eq!(outside.edge_at(click, REACH), None);
    }

    #[test]
    fn a_click_near_a_section_plane_s_outline_takes_the_nearest_plane_and_one_far_from_both_none() {
        let mut model = block();
        let mut tools = Tools::default();
        tools.set_tool(Tool::SectionPlane);
        // two planes: across the block at half height, and standing up at x = 0.5
        let mut hit = |p: [f64; 3], n: [f64; 3]| model.edit_sections(|s| daedalus_core::scene::add_section(s, p, n));
        hit([0.5, 0.5, 0.5], [0.0, 0.0, 1.0]);
        hit([0.5, 0.5, 0.5], [1.0, 0.0, 0.0]);
        let camera = Camera::fit(DVec3::ZERO, DVec3::ONE);
        let outline = tools.section_segments(&model, 2.0);
        // a corner of the level plane's square, 2 m across round (0.5, 0.5, 0.5), clicked 3 px off
        let (x, y) = drawn(&camera, [1.5, -0.5, 0.5]);
        assert_eq!(section_at(&camera, SIZE, &outline, (x + 3.0, y), REACH), Some(0));
        let (x, y) = drawn(&camera, [0.5, 1.5, 1.5]);
        assert_eq!(section_at(&camera, SIZE, &outline, (x, y + 3.0), REACH), Some(1));
        // the middle of the top face is far from both outlines
        assert_eq!(section_at(&camera, SIZE, &outline, drawn(&camera, [0.2, 0.8, 1.0]), REACH), None);
    }

    #[test]
    fn clicks_on_two_edges_at_a_corner_and_a_typed_distance_chamfer_them_in_a_mitre() {
        let mut model = block();
        let camera = Camera::fit(DVec3::ZERO, DVec3::ONE);
        let mut tools = Tools::default();
        tools.set_tool(Tool::Chamfer);
        // the front upright edge and the front top edge, which meet at (1, 0, 1), each clicked 2 px above its middle
        let shown = Shown::of(&model);
        for (p, ends) in [([1.0, 0.0, 0.5], ([1.0, 0.0, 0.0], [1.0, 0.0, 1.0])), ([0.5, 0.0, 1.0], ([0.0, 0.0, 1.0], [1.0, 0.0, 1.0]))] {
            let (x, y) = drawn(&camera, p);
            let e = shown.screen(&camera).edge_at((x, y - 2.0), REACH).expect("an edge under the click");
            assert_eq!(e, shown.edge(ends.0, ends.1));
            tools.select_edge(e, true, true);
        }
        tools.type_entry(&mut model, "0.2").unwrap();
        // the two strips meet in a mitre: d^2 - d^3/3 comes off (see daedalus_core::fillet)
        assert!((model.mesh().signed_volume() - (1.0 - (0.04 - 0.008 / 3.0))).abs() < 1e-12, "{}", model.mesh().signed_volume());
        assert!(model.mesh().is_closed());
    }

    #[test]
    fn an_extend_click_lengthens_the_end_of_the_line_nearest_it() {
        // a line from (0, 0) to (1, 0) on the ground, with lines across it at x = -1 and x = 2, seen from the top
        for (along, reached, untouched) in [(0.75, 2.0, -1.0), (0.25, -1.0, 2.0)] {
            let mut model = Model::new();
            for (a, b) in [([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), ([-1.0, -1.0, 0.0], [-1.0, 1.0, 0.0]), ([2.0, -1.0, 0.0], [2.0, 1.0, 0.0])] {
                model.add_line(a, b).unwrap();
            }
            let mut camera = Camera::fit(DVec3::new(-1.0, -1.0, 0.0), DVec3::new(2.0, 1.0, 0.0));
            camera.top();
            let shown = Shown::of(&model);
            let screen = shown.screen(&camera);
            let (x, y) = drawn(&camera, [along, 0.0, 0.0]);
            let click = (x, y + 3.0);
            let [a, b] = screen.edge_at(click, REACH).expect("the line");
            assert_eq!([a, b], shown.edge([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]));
            model.extend_line(a, b, screen.along(click, a, b)).unwrap();
            let after = model.mesh().to_mesh();
            let ends: Vec<[f64; 3]> = after
                .lines
                .iter()
                .filter(|&&[p, q]| after.positions[p as usize][1] == 0.0 && after.positions[q as usize][1] == 0.0)
                .flat_map(|&[p, q]| [after.positions[p as usize], after.positions[q as usize]])
                .collect();
            assert!(ends.contains(&[reached, 0.0, 0.0]), "{ends:?}");
            assert!(!ends.contains(&[untouched, 0.0, 0.0]), "{ends:?}");
        }
    }
}
