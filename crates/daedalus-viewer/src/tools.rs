//! SketchUp-style tools as a state machine over the [`Model`]. No GPU or window
//! code lives here: the viewer resolves the mouse into a [`Cursor`] (ray plus
//! snapped hit) and the tools turn clicks and typed values into model edits.

use crate::camera::Camera;
use daedalus_core::scene::{self as scene, Axes, Dimension, InstanceId, Label, ScreenText, Section, Xform};
use daedalus_core::sketch::{self, Plane, DEFAULT_ARC_SEGMENTS, DEFAULT_CIRCLE_SEGMENTS};
use daedalus_core::units::{self, Units};
use daedalus_core::{HalfEdgeMesh, Model};
use glam::DVec3;

pub use daedalus_core::scene::Guide;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Select,
    Line,
    Rectangle,
    RotatedRectangle,
    Circle,
    Polygon,
    Arc,
    TwoPointArc,
    ThreePointArc,
    Pie,
    Freehand,
    PushPull,
    Offset,
    FollowMe,
    PaintBucket,
    SectionPlane,
    Dimensions,
    Move,
    Rotate,
    Scale,
    /// Mirror (SketchUp's Flip): click a face to flip the selection across its plane, or press an arrow key for the red,
    /// green or blue plane through the selection's middle; Ctrl copies.
    Mirror,
    Eraser,
    TapeMeasure,
    Protractor,
    Orbit,
    Pan,
    Zoom,
    ZoomWindow,
    PositionCamera,
    LookAround,
    Walk,
    Text,
    Axes,
    Text3D,
    /// Solid Tools: click one solid group or component, then another (Outer Shell, Union and Intersect also take a
    /// selection of several: [`Tools::solid_click`]).
    OuterShell,
    SolidIntersect,
    SolidUnion,
    SolidSubtract,
    SolidTrim,
    SolidSplit,
    /// Sandbox: a flat terrain grid (two corners), Smoove (raise or lower the ground), Stamp and Drape (an object onto a
    /// terrain: click the object, then the ground), Flip Edge (click an edge between two triangles).
    SandboxScratch,
    Smoove,
    Stamp,
    Drape,
    FlipEdge,
    /// Dynamic Components: click a component to run its onClick actions.
    Interact,
    /// Sheet metal: click an edge of a sheet-metal part to add a flange there (height, angle and position from the Sheet
    /// Metal panel).
    Flange,
    /// Sheet metal: Convert to Sheet Metal. Click a face of a solid group or component (it stays put), then each edge that
    /// becomes a bend; Convert in the Sheet Metal panel.
    SheetConvert,
    /// Sheet metal: Fold. Click two points on a face of a sheet-metal part: the line to fold along (a fold, or a jog, as the
    /// Sheet Metal panel's 3D tab says).
    Fold,
    /// Sheet metal: Hole. Click a flat face of a sheet-metal part, bent or not: a hole or cut-out centred there (its shape and
    /// size from the Sheet Metal panel).
    Hole,
    /// Stress Test: click a solid group or component, then the faces that hold it and the faces that are pushed (the Stress
    /// Test panel says which a click marks).
    Stress,
    /// Chamfer and Fillet: click the edges of a solid (a click again lets one go), then type the distance or radius.
    Chamfer,
    Fillet,
    /// Trim and Extend: click a line or an edge; Trim takes it away back to the nearest crossings (an edge's faces go with
    /// it, as with the Eraser), Extend lengthens its nearer end to the first line or edge it meets.
    Trim,
    Extend,
}

impl Tool {
    pub const ALL: [Tool; 55] = [
        Tool::Select,
        Tool::Line,
        Tool::Rectangle,
        Tool::RotatedRectangle,
        Tool::Circle,
        Tool::Polygon,
        Tool::Arc,
        Tool::TwoPointArc,
        Tool::ThreePointArc,
        Tool::Pie,
        Tool::Freehand,
        Tool::PushPull,
        Tool::Offset,
        Tool::FollowMe,
        Tool::PaintBucket,
        Tool::SectionPlane,
        Tool::Dimensions,
        Tool::Move,
        Tool::Rotate,
        Tool::Scale,
        Tool::Mirror,
        Tool::Eraser,
        Tool::TapeMeasure,
        Tool::Protractor,
        Tool::Orbit,
        Tool::Pan,
        Tool::Zoom,
        Tool::ZoomWindow,
        Tool::PositionCamera,
        Tool::LookAround,
        Tool::Walk,
        Tool::Text,
        Tool::Axes,
        Tool::Text3D,
        Tool::OuterShell,
        Tool::SolidIntersect,
        Tool::SolidUnion,
        Tool::SolidSubtract,
        Tool::SolidTrim,
        Tool::SolidSplit,
        Tool::SandboxScratch,
        Tool::Smoove,
        Tool::Stamp,
        Tool::Drape,
        Tool::FlipEdge,
        Tool::Interact,
        Tool::Flange,
        Tool::SheetConvert,
        Tool::Fold,
        Tool::Hole,
        Tool::Stress,
        Tool::Chamfer,
        Tool::Fillet,
        Tool::Trim,
        Tool::Extend,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Line => "Line",
            Tool::Rectangle => "Rectangle",
            Tool::RotatedRectangle => "Rotated Rectangle",
            Tool::Circle => "Circle",
            Tool::Polygon => "Polygon",
            Tool::Pie => "Pie",
            Tool::Arc => "Arc",
            Tool::TwoPointArc => "2 Point Arc",
            Tool::ThreePointArc => "3 Point Arc",
            Tool::Freehand => "Freehand",
            Tool::Offset => "Offset",
            Tool::PaintBucket => "Paint Bucket",
            Tool::FollowMe => "Follow Me",
            Tool::SectionPlane => "Section Plane",
            Tool::Dimensions => "Dimensions",
            Tool::PushPull => "Push/Pull",
            Tool::Move => "Move",
            Tool::Rotate => "Rotate",
            Tool::Scale => "Scale",
            Tool::Mirror => "Mirror",
            Tool::Eraser => "Eraser",
            Tool::TapeMeasure => "Tape Measure",
            Tool::Protractor => "Protractor",
            Tool::Orbit => "Orbit",
            Tool::Pan => "Pan (Hand)",
            Tool::Zoom => "Zoom",
            Tool::ZoomWindow => "Zoom Window",
            Tool::PositionCamera => "Position Camera",
            Tool::LookAround => "Look Around",
            Tool::Walk => "Walk",
            Tool::Text => "Text",
            Tool::Axes => "Axes",
            Tool::Text3D => "3D Text",
            Tool::OuterShell => "Outer Shell",
            Tool::SolidIntersect => "Intersect",
            Tool::SolidUnion => "Union",
            Tool::SolidSubtract => "Subtract",
            Tool::SolidTrim => "Trim",
            Tool::SolidSplit => "Split",
            Tool::SandboxScratch => "From Scratch",
            Tool::Smoove => "Smoove",
            Tool::Stamp => "Stamp",
            Tool::Drape => "Drape",
            Tool::FlipEdge => "Flip Edge",
            Tool::Interact => "Interact",
            Tool::Flange => "Flange",
            Tool::SheetConvert => "Convert to Sheet Metal",
            Tool::Fold => "Fold or Jog",
            Tool::Hole => "Hole or Cutout",
            Tool::Stress => "Stress Test",
            Tool::Chamfer => "Chamfer",
            Tool::Fillet => "Fillet",
            Tool::Trim => "Trim",
            Tool::Extend => "Extend",
        }
    }

    /// SketchUp's default single-key shortcut, if it has one.
    pub fn shortcut(self) -> Option<&'static str> {
        match self {
            Tool::Select => Some("Space"),
            Tool::Line => Some("L"),
            Tool::Rectangle => Some("R"),
            Tool::Circle => Some("C"),
            Tool::PushPull => Some("P"),
            Tool::TwoPointArc => Some("A"),
            Tool::Offset => Some("F"),
            Tool::PaintBucket => Some("B"),
            Tool::Move => Some("M"),
            Tool::Rotate => Some("Q"),
            Tool::Scale => Some("S"),
            Tool::Eraser => Some("E"),
            Tool::TapeMeasure => Some("T"),
            Tool::Orbit => Some("O"),
            Tool::Pan => Some("H"),
            Tool::Zoom => Some("Z"),
            Tool::Polygon
            | Tool::Mirror
            | Tool::RotatedRectangle
            | Tool::Pie
            | Tool::Arc
            | Tool::ThreePointArc
            | Tool::Freehand
            | Tool::FollowMe
            | Tool::SectionPlane
            | Tool::Dimensions
            | Tool::Protractor
            | Tool::ZoomWindow
            | Tool::PositionCamera
            | Tool::LookAround
            | Tool::Walk
            | Tool::Text
            | Tool::Axes
            | Tool::Text3D
            | Tool::OuterShell
            | Tool::SolidIntersect
            | Tool::SolidUnion
            | Tool::SolidSubtract
            | Tool::SolidTrim
            | Tool::SolidSplit
            | Tool::SandboxScratch
            | Tool::Smoove
            | Tool::Stamp
            | Tool::Drape
            | Tool::FlipEdge
            | Tool::Interact
            | Tool::Flange
            | Tool::SheetConvert
            | Tool::Fold
            | Tool::Hole
            | Tool::Stress
            | Tool::Chamfer
            | Tool::Fillet
            | Tool::Trim
            | Tool::Extend => None,
        }
    }

    pub fn from_key(key: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.shortcut().is_some_and(|s| s.eq_ignore_ascii_case(key)))
    }

    /// Tools that create or change geometry (disabled on read-only imports).
    pub fn edits(self) -> bool {
        !self.navigates()
            && !matches!(
                self,
                Tool::Select
                    | Tool::TapeMeasure
                    | Tool::Protractor
                    | Tool::PositionCamera
                    | Tool::SectionPlane
                    | Tool::Dimensions
                    | Tool::Text
                    | Tool::Axes
            )
    }

    /// Tools where a left-drag moves the camera instead of picking.
    pub fn navigates(self) -> bool {
        matches!(self, Tool::Orbit | Tool::Pan | Tool::Zoom | Tool::ZoomWindow | Tool::LookAround | Tool::Walk)
    }

    /// The Solid Tool this is, if it is one.
    pub fn solid(self) -> Option<daedalus_core::model::SolidTool> {
        use daedalus_core::model::SolidTool as S;
        Some(match self {
            Tool::OuterShell => S::OuterShell,
            Tool::SolidIntersect => S::Intersect,
            Tool::SolidUnion => S::Union,
            Tool::SolidSubtract => S::Subtract,
            Tool::SolidTrim => S::Trim,
            Tool::SolidSplit => S::Split,
            _ => return None,
        })
    }

    /// Tools that work on what is selected (or, with nothing selected, on the face under the mouse).
    pub fn transforms(self) -> bool {
        matches!(self, Tool::Move | Tool::Rotate | Tool::Scale)
    }
}

/// What the cursor point was inferred from, shown as a tooltip and marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Endpoint,
    Midpoint,
    OnFace,
    /// Locked parallel to an axis: 0 red (X), 1 green (Y), 2 blue (Z), 3 a workplane axis.
    OnAxis(u8),
    InPlane,
    Ground,
    /// On a guide line or at a guide point (Tape Measure, Protractor).
    OnGuide,
    /// The origin, where the three axes meet.
    Origin,
}

impl Snap {
    pub fn label(self) -> &'static str {
        match self {
            Snap::Endpoint => "Endpoint",
            Snap::Midpoint => "Midpoint",
            Snap::OnFace => "On Face",
            Snap::OnAxis(0) => "On Red Axis",
            Snap::OnAxis(1) => "On Green Axis",
            Snap::OnAxis(2) => "On Blue Axis",
            Snap::OnAxis(_) => "Parallel to Plane Axis",
            Snap::InPlane => "In Plane",
            Snap::Ground => "On Ground",
            Snap::OnGuide => "On Guide",
            Snap::Origin => "Origin",
        }
    }
}

pub const AXIS_COLORS: [[f32; 4]; 4] = [[0.85, 0.1, 0.1, 1.0], [0.1, 0.65, 0.1, 1.0], [0.1, 0.2, 0.9, 1.0], [0.7, 0.1, 0.7, 1.0]];
const RUBBER_BAND: [f32; 4] = [0.05, 0.05, 0.05, 1.0];
const PUSH_GUIDE: [f32; 4] = [0.2, 0.4, 0.9, 1.0];
const PROTRACTOR: [f32; 4] = [0.3, 0.3, 0.75, 1.0];

/// The sizes (points) text is drawn in: text with a leader, on its plate, and screen text.
pub const LABEL_FONT: f32 = 13.0;
pub const SCREEN_TEXT_FONT: f32 = 18.0;

/// Whether the mouse at `cursor` is on text drawn centred at `centre` (both in pixels) in a font `size` points tall, `ppp`
/// pixels to a point: inside the box its words fill, from its longest line (a character a little over half the size wide)
/// and how many lines it has (each a quarter taller than the size), with some room round it. Words shorter than four
/// characters get the box of four, so they are not too small to take hold of.
pub fn on_text(text: &str, size: f32, centre: (f32, f32), cursor: (f32, f32), ppp: f32) -> bool {
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1).max(4) as f32;
    let half_wide = (longest * size * 0.55 / 2.0 + 6.0) * ppp;
    let half_tall = (text.lines().count().max(1) as f32 * size * 1.25 / 2.0 + 4.0) * ppp;
    (cursor.0 - centre.0).abs() <= half_wide && (cursor.1 - centre.1).abs() <= half_tall
}

/// A text note of the model: pointing at a place in it, or fixed to the view (screen text); its number in the notes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextRef {
    Model(usize),
    Screen(usize),
}

impl TextRef {
    /// The same text once text `gone` was taken out of the notes: one number lower when it came after it in the same
    /// list, nothing when it was that text.
    pub fn after_taking_out(self, gone: Option<TextRef>) -> Option<TextRef> {
        match (gone, self) {
            (Some(g), _) if g == self => None,
            (Some(TextRef::Model(g)), TextRef::Model(j)) if g < j => Some(TextRef::Model(j - 1)),
            (Some(TextRef::Screen(g)), TextRef::Screen(j)) if g < j => Some(TextRef::Screen(j - 1)),
            _ => Some(self),
        }
    }
}

/// Where text is: the point in the model the words of text with a leader are at, or screen text's place (fractions of the
/// view's width and height from the top left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextAt {
    Model([f64; 3]),
    Screen([f64; 2]),
}

/// The mouse over the view, for moving text: where it is and how big the view is (pixels), and the camera the view is seen
/// through.
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    pub at: (f32, f32),
    pub view: (f32, f32),
    pub camera: Camera,
}

/// The mouse resolved by the viewer: hits on geometry, snaps, or the ground.
#[derive(Debug, Clone, Copy)]
pub struct Hit {
    pub point: [f64; 3],
    /// Plane a drawing started here would use (the face's plane, or the ground).
    pub plane: Plane,
    pub face: Option<usize>,
    /// A loose line close to the mouse (for the Eraser).
    pub line: Option<usize>,
    /// The group or component under the mouse (an instance of the open context); `face` is None then.
    pub instance: Option<usize>,
    pub snap: Snap,
}

/// What Move, Rotate and Scale work on: faces (and their vertices) and instances of the open context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub faces: Vec<usize>,
    pub verts: Vec<u32>,
    pub inst: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct Cursor {
    pub origin: [f64; 3],
    pub dir: [f64; 3],
    pub hit: Option<Hit>,
}

/// A value typed into the Measurements box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry {
    Value(f64),
    Pair(f64, f64),
    Sides(u32),
}

/// Parses `2.5`, `3,2` (or `3;2`) and `24s`. Lengths are in `units` unless a unit is written (`300mm`, `4' 6"`); they come
/// back in metres, the model's unit.
pub fn parse_entry(text: &str, units: Units) -> Option<Entry> {
    let t = text.trim();
    if let Some(n) = t.strip_suffix(['s', 'S']) {
        if let Ok(n) = n.trim().parse::<u32>() {
            return (n >= 3).then_some(Entry::Sides(n));
        }
    }
    if let Some((a, b)) = t.split_once([',', ';']) {
        return Some(Entry::Pair(units::parse(a, units)?, units::parse(b, units)?));
    }
    units::parse(t, units).map(Entry::Value)
}

#[derive(Debug, Clone)]
enum Op {
    Idle,
    /// Line: each click adds a loose line from `last` to the new point (in the model at once, so Esc keeps what is drawn).
    Line {
        plane: Plane,
        last: [f64; 3],
        cursor: Option<[f64; 3]>,
        axis: Option<u8>,
    },
    Rect {
        plane: Plane,
        start: [f64; 3],
        cursor: Option<[f64; 3]>,
    },
    Round {
        plane: Plane,
        center: [f64; 3],
        cursor: Option<[f64; 3]>,
    },
    Push {
        face: usize,
        base: [f64; 3],
        normal: [f64; 3],
        distance: f64,
        /// Why the push cannot be made at `distance` (the edit's own error), found by the preview, for the status bar.
        refused: Option<String>,
    },
    /// 2 Point Arc: the ends `a` and `b` (once set), then the bulge toward the cursor.
    Arc2 {
        plane: Plane,
        a: [f64; 3],
        b: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// 3 Point Arc: the start, a point the arc passes through (once set), then the end at the cursor.
    Arc3 {
        plane: Plane,
        a: [f64; 3],
        m: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// Offset: the face's outline (counter-clockwise about `normal`) and how far in to copy it.
    Offset {
        face: usize,
        ring: Vec<[f64; 3]>,
        normal: [f64; 3],
        d: f64,
    },
    /// Dimensions: the two points measured (the second once set), then where the dimension line sits.
    Dim {
        a: [f64; 3],
        b: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// Follow Me: the profile face chosen; next, a line of the path.
    Follow {
        face: usize,
    },
    /// Freehand: the points of the stroke while the button is held.
    Free {
        plane: Plane,
        points: Vec<[f64; 3]>,
    },
    /// Sandbox From Scratch: one corner, then the opposite one at the cursor.
    Scratch {
        start: [f64; 3],
        cursor: Option<[f64; 3]>,
    },
    /// Smoove: the middle of the circle, and how far up (negative: down) it goes.
    Smoove {
        center: [f64; 3],
        height: f64,
    },
    /// Rotated Rectangle: the first side from `a` to `b` (once set), then the height toward the cursor.
    RotRect {
        plane: Plane,
        a: [f64; 3],
        b: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// Pie: the centre, the start of the arc (once set, it gives the radius), then the angle.
    Pie {
        plane: Plane,
        center: [f64; 3],
        start: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// Move: these vertices go from `base` to the cursor.
    Move {
        t: Target,
        base: [f64; 3],
        cursor: Option<[f64; 3]>,
        axis: Option<u8>,
        glue: Option<[f64; 3]>,
    },
    /// Rotate: about the plane's normal through `center`, from the `start` direction (once set) by `angle` radians.
    Rotate {
        t: Target,
        plane: Plane,
        center: [f64; 3],
        start: Option<[f64; 3]>,
        angle: f64,
    },
    /// Scale: uniformly about `anchor` (the corner of the bounding box opposite the grip), `start` being the grip.
    Scale {
        t: Target,
        anchor: [f64; 3],
        start: [f64; 3],
        factor: f64,
        axes: [bool; 3],
    },
    /// Tape Measure: from `start` to the cursor.
    Tape {
        start: [f64; 3],
        cursor: Option<[f64; 3]>,
    },
    /// Protractor: a guide through `center` turned `angle` radians from the `start` direction (once set).
    Protract {
        plane: Plane,
        center: [f64; 3],
        start: Option<[f64; 3]>,
        angle: f64,
    },
    /// Text: the point it is about and the words it starts with; next, where it is shown.
    Text {
        point: [f64; 3],
        text: String,
        cursor: Option<[f64; 3]>,
    },
    /// Axes: the new origin, then the red direction (once set), then the green.
    Axes {
        origin: [f64; 3],
        red: Option<[f64; 3]>,
        cursor: Option<[f64; 3]>,
    },
    /// 3D Text being placed: the words, how tall, how deep (None: flat), their outlines (for the preview), and where they
    /// would go now (on the plane under the mouse).
    Place3D {
        text: String,
        height: f64,
        depth: Option<f64>,
        font: Option<std::path::PathBuf>,
        letters: Vec<Vec<Vec<[f64; 2]>>>,
        at: Option<Plane>,
    },
}

/// Text taken hold of by Select or Move, to move it (the words of text with a leader; its point stays).
#[derive(Debug, Clone, Copy)]
struct HeldText {
    /// Its number in the notes, and where it was.
    index: usize,
    from: TextAt,
    /// The mouse, and the view it was over, as it took hold of it.
    grab: Pointer,
    /// Move clicked it without a drag: it follows the mouse until the next click, as SketchUp's Move does.
    carried: bool,
}

impl HeldText {
    fn text(&self) -> TextRef {
        match self.from {
            TextAt::Model(_) => TextRef::Model(self.index),
            TextAt::Screen(_) => TextRef::Screen(self.index),
        }
    }
}

/// Convert to Sheet Metal under way: the solid's instance, the point on its face that stays put, the points on the bend edges.
pub type Converting = (usize, Option<[f64; 3]>, Vec<[f64; 3]>);

/// The Sheet Metal tools' picks, held by instance number: Convert to Sheet Metal under way (its own coordinates, metres),
/// and the Fold tool's first point once picked (the part's instance and the point, part mm).
#[derive(Default)]
pub struct SheetPicks {
    pub convert: Option<Converting>,
    pub fold_first: Option<(usize, [f64; 3])>,
}

/// A selection by identity (see [`Tools::selected_ids`]): the faces', the edges' (their ends') and the groups' and
/// components', in the group or component open then.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectionIds {
    open: Vec<usize>,
    faces: Vec<daedalus_core::FaceId>,
    edges: Vec<[daedalus_core::VertexId; 2]>,
    instances: Vec<InstanceId>,
}

pub struct Tools {
    pub tool: Tool,
    pub circle_segments: u32,
    pub polygon_sides: u32,
    /// What lengths are shown and typed in (the model itself is in metres).
    pub units: Units,
    /// Selected faces, sorted.
    pub selected: Vec<usize>,
    /// Segments in a pie's arc.
    pub arc_segments: u32,
    /// Selected groups and components (instances of the open context), sorted.
    pub instances: Vec<usize>,
    /// Selected edges and loose lines of the open context, as vertex pairs (lower number first), sorted.
    pub edges: Vec<[u32; 2]>,
    /// The section plane selected (Select on its outline), by its number among the open context's (`Model::sections`);
    /// selecting anything else, or Esc, lets go of it (see [`Tools::selected_section`]).
    pub section: Option<usize>,
    /// View > Section Planes: the planes' outlines are drawn and can be picked.
    pub show_section_planes: bool,
    /// Paint Bucket's colour (None: the default material, which takes paint off).
    pub paint_color: Option<daedalus_core::Paint>,
    /// Move makes a copy (Ctrl toggles it while moving, as in SketchUp).
    pub copy: bool,
    /// The last copy made by Move (what was copied, how far, and the model's state it left), so `x5` or `/5` typed right after
    /// makes an array; not after another change (its face numbers may mean other faces then).
    last_copy: Option<(Target, [f64; 3], u64)>,
    hover_face: Option<usize>,
    hover_instance: Option<usize>,
    /// The drawing axes (a copy of the model's, kept up to date by the viewer): axis locks follow them.
    pub axes: Axes,
    /// Solid Tools, Stamp and Drape: the first group clicked (an instance of the open context), waiting for the second.
    pub solid_first: Option<usize>,
    /// The groups the last Solid Tool made, left selected to show them: as long as the selection is just these, it is no
    /// selection the user made, and Subtract, Trim and Split take the next click as a new first pick.
    solid_made: Vec<usize>,
    /// Convert to Sheet Metal's and the Fold tool's picks: they go with another tool (Convert's stay while Convert is taken
    /// again), with Esc and with any change to the model, as `solid_first` does.
    pub sheet: SheetPicks,
    /// Sandbox: From Scratch's grid spacing and Smoove's radius (metres; typed before the first click).
    pub grid_spacing: f64,
    pub smoove_radius: f64,
    /// Fillet: segments in the rounded strip's arc (type a number followed by s).
    pub fillet_segments: usize,
    /// Text just placed (its number in the notes): the viewer opens it for typing.
    pub edit_label: Option<usize>,
    /// Screen text just placed (its number in the notes): the viewer opens it for typing.
    pub edit_screen_text: Option<usize>,
    /// Text being moved: dragged with Select or Move, or carried by Move after a click.
    held_text: Option<HeldText>,
    /// The left button went down for text (to take hold of it, or to put down what Move carries): its release is the
    /// text's, even when the text was let go meanwhile (Esc, an undo, another tool), and so no tool's click and no Select box.
    text_press: bool,
    /// The text under the mouse that a press would offer the tool (see [`Tools::hover_text`]).
    hover_text: Option<TextRef>,
    op: Op,
    /// Last push/pull (original face, distance, and the model's state it left), so a value typed right after it re-does it
    /// at that distance, as in SketchUp; only while the model is still as the push left it (else the undo would take back
    /// something else).
    last_push: Option<(usize, f64, u64)>,
}

impl Default for Tools {
    fn default() -> Self {
        Tools {
            tool: Tool::Select,
            circle_segments: DEFAULT_CIRCLE_SEGMENTS,
            polygon_sides: 6,
            units: Units::Metres,
            selected: Vec::new(),
            arc_segments: DEFAULT_ARC_SEGMENTS,
            instances: Vec::new(),
            edges: Vec::new(),
            section: None,
            show_section_planes: true,
            paint_color: Some([196, 92, 64].into()),
            copy: false,
            last_copy: None,
            hover_face: None,
            hover_instance: None,
            axes: Axes::default(),
            edit_label: None,
            edit_screen_text: None,
            held_text: None,
            text_press: false,
            hover_text: None,
            solid_first: None,
            solid_made: Vec::new(),
            sheet: SheetPicks::default(),
            grid_spacing: 1.0,
            smoove_radius: 3.0,
            fillet_segments: daedalus_core::fillet::FILLET_SEGMENTS,
            op: Op::Idle,
            last_push: None,
        }
    }
}

impl Tools {
    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.solid_first = None;
        self.sheet.fold_first = None;
        if tool != Tool::SheetConvert {
            self.sheet.convert = None;
        }
        self.op = Op::Idle;
        self.hover_face = None;
        self.hover_instance = None;
        self.last_push = None;
        self.copy = false;
        self.last_copy = None;
        self.held_text = None;
        self.hover_text = None;
    }

    /// Esc: abandons the current operation (or clears the selection).
    pub fn cancel(&mut self) {
        // text being moved goes back where it was, and nothing else is let go
        if self.held_text.take().is_some() {
            return;
        }
        if matches!(self.op, Op::Idle) {
            self.selected.clear();
            self.instances.clear();
            self.solid_made.clear();
            self.edges.clear();
            self.section = None;
        }
        self.op = Op::Idle;
        self.copy = false;
        // a Solid Tool's, Stamp's or Drape's first pick, and Convert to Sheet Metal's picks and the Fold tool's first point,
        // are let go too: the next click starts again
        self.solid_first = None;
        self.sheet = SheetPicks::default();
    }

    /// Call after anything outside the tools changed the mesh (undo, repair):
    /// face indices may no longer mean the same faces.
    pub fn model_changed(&mut self) {
        self.op = Op::Idle;
        self.section = None;
        self.selected.clear();
        self.instances.clear();
        self.edges.clear();
        self.hover_face = None;
        self.hover_instance = None;
        self.last_push = None;
        self.last_copy = None;
        // an instance number may mean another group now, and a text's number another text
        self.solid_first = None;
        self.held_text = None;
        self.hover_text = None;
        self.sheet = SheetPicks::default();
        self.solid_made.clear();
    }

    /// A Solid Tool's click on instance `clicked` of the open context. With two or more groups selected, Outer Shell, Union
    /// and Intersect work on all of them and the clicked one, as SketchUp does with a selection of several (if that fails,
    /// the selection stays, to be put right); Subtract, Trim and Split take two solids, so with more than two selected by
    /// the user they say so and nothing changes. Otherwise the first click picks a solid and the second applies the tool to
    /// the two. Returns the message for the status bar (None: the hint says what comes next).
    pub fn solid_click(&mut self, model: &mut Model, clicked: usize) -> Option<String> {
        use daedalus_core::model::SolidTool;
        let kind = self.tool.solid()?;
        let label = self.tool.label();
        let selected = self.instances.len();
        if selected >= 2 && kind.takes_many() {
            self.solid_first = None;
            let n = selected + usize::from(!self.instances.contains(&clicked));
            let mut members = self.instances.clone();
            members.push(clicked);
            return Some(match model.solid_tool_all(&members, kind) {
                Ok(made) => {
                    self.show_made(vec![made]);
                    match kind {
                        SolidTool::OuterShell => format!("Made one group from the outer shell of {n} solids."),
                        SolidTool::Intersect => format!("Made one group from what all {n} solids share."),
                        _ => format!("Joined {n} solids into one group."),
                    }
                }
                Err(e) => format!("Couldn't use {label}: {e}."),
            });
        }
        if self.too_many_for_two() {
            return Some(format!("{label} works on two solids at a time, and {selected} are selected. Press Esc, then click two solids."));
        }
        match self.solid_first.take() {
            None => {
                self.solid_first = Some(clicked);
                self.selected.clear();
                self.edges.clear();
                self.instances = vec![clicked];
                None
            }
            Some(first) => Some(match model.solid_tool(first, clicked, kind) {
                Ok(made) => {
                    let msg = match made.len() {
                        1 => "Made 1 solid group.".into(),
                        n => format!("Made {n} solid groups."),
                    };
                    self.show_made(made);
                    msg
                }
                Err(e) => {
                    self.instances.clear();
                    format!("Couldn't use {label}: {e}.")
                }
            }),
        }
    }

    /// After a Solid Tool changed the model: the groups it made are selected, to show them.
    fn show_made(&mut self, made: Vec<usize>) {
        self.model_changed();
        self.instances = made.clone();
        self.solid_made = made;
    }

    /// More than two groups are selected, and not just as the last Solid Tool's results: too many for Subtract, Trim and
    /// Split, which take two.
    fn too_many_for_two(&self) -> bool {
        self.instances.len() > 2 && self.instances != self.solid_made
    }

    /// The selection by identity, to find it again after an edit (see [`Tools::reselect`]).
    pub fn selected_ids(&self, model: &Model) -> SelectionIds {
        let mesh = model.mesh();
        SelectionIds {
            open: model.open_path().to_vec(),
            faces: self.selected.iter().filter_map(|&f| mesh.face_ids().get(f).copied()).collect(),
            edges: self.edges.iter().map(|&e| mesh.edge_id(e)).collect(),
            instances: self.instances.iter().filter_map(|&i| model.instances().get(i)).map(|i| i.id).collect(),
        }
    }

    /// Selects what `ids` names that is still in the model, wherever its number went: Push/Pull, Mirror, undo and redo keep a
    /// selected face, edge, group or component selected while it exists, in the group or component that was open. `ids` is
    /// the selection as it was right before the last change: an edge that change left known by other ends is followed to
    /// them (see [`Model::edges_after`]).
    pub fn reselect(&mut self, model: &Model, ids: &SelectionIds) {
        if ids.open != model.open_path() {
            return;
        }
        let mesh = model.mesh();
        self.selected = mesh.face_indices(&ids.faces).into_iter().flatten().collect();
        self.selected.sort_unstable();
        self.edges = mesh.edge_indices(&model.edges_after(&ids.edges)).into_iter().flatten().collect();
        self.edges.sort_unstable();
        self.edges.dedup();
        let at: std::collections::HashMap<InstanceId, usize> =
            model.instances().iter().enumerate().filter(|(_, i)| i.id != 0).map(|(k, i)| (i.id, k)).collect();
        self.instances = ids.instances.iter().filter_map(|id| at.get(id).copied()).collect();
        self.instances.sort_unstable();
    }

    /// Mirror on the selection across the plane through `point` with `normal` (see [`Model::mirror`]). Flipped in place it is
    /// the same faces, lines and groups, and they stay selected; a copy lets the selection go.
    pub fn mirror_selection(&mut self, model: &mut Model, point: [f64; 3], normal: [f64; 3], copy: bool) -> Result<usize, String> {
        let keep = self.selected_ids(model);
        let n = model
            .mirror(&self.selected, &self.edges, &self.instances, point, normal, copy)
            .map_err(|e| format!("Couldn't mirror the selection: {e}."))?;
        self.model_changed();
        if !copy {
            self.reselect(model, &keep);
        }
        Ok(n)
    }

    /// Whether anything is selected (faces, edges or groups).
    pub fn has_selection(&self) -> bool {
        !self.selected.is_empty() || !self.instances.is_empty() || !self.edges.is_empty()
    }

    /// Select tool click on a curve: all its `edges` at once (replacing the selection; with `add` added; with `toggle` taken
    /// out if they were all in, else put in).
    pub fn select_edges(&mut self, edges: &[[u32; 2]], add: bool, toggle: bool) {
        self.section = None;
        let norm: Vec<[u32; 2]> = edges.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        if !add && !toggle {
            self.selected.clear();
            self.instances.clear();
            self.edges.clear();
        }
        let all_in = norm.iter().all(|e| self.edges.binary_search(e).is_ok());
        if toggle && all_in {
            self.edges.retain(|e| !norm.contains(e));
            return;
        }
        self.edges.extend(norm);
        self.edges.sort_unstable();
        self.edges.dedup();
    }

    /// Select tool click on an edge or loose line (vertices `a`, `b` of the open context): it replaces the selection; with
    /// `add` (Ctrl) it is added, with `toggle` (Shift) it goes in or out.
    pub fn select_edge(&mut self, [a, b]: [u32; 2], add: bool, toggle: bool) {
        self.section = None;
        let e = [a.min(b), a.max(b)];
        if !add && !toggle {
            self.selected.clear();
            self.instances.clear();
            self.edges.clear();
        }
        match self.edges.binary_search(&e) {
            Ok(k) if toggle => {
                self.edges.remove(k);
            }
            Ok(_) => {}
            Err(k) => self.edges.insert(k, e),
        }
    }

    /// Select tool click: `face` replaces the selection; with `add` (Ctrl) it is added, with `toggle` (Shift) it goes in
    /// or out; `connected` (a triple-click) takes every face joined to it. Clicking empty space clears the selection.
    pub fn select(&mut self, model: &Model, face: Option<usize>, instance: Option<usize>, add: bool, toggle: bool, connected: bool) {
        self.section = None;
        if let (None, Some(i)) = (face, instance) {
            // a group or component is picked whole
            if !add && !toggle {
                self.selected.clear();
                self.instances.clear();
                self.edges.clear();
            }
            match self.instances.binary_search(&i) {
                Ok(k) if toggle => {
                    self.instances.remove(k);
                }
                Ok(_) => {}
                Err(k) => self.instances.insert(k, i),
            }
            return;
        }
        let Some(face) = face else {
            if !add && !toggle {
                self.selected.clear();
                self.instances.clear();
                self.edges.clear();
            }
            return;
        };
        let faces = if connected { connected_faces(model.mesh(), face) } else { vec![face] };
        if toggle && !connected {
            match self.selected.binary_search(&face) {
                Ok(i) => {
                    self.selected.remove(i);
                }
                Err(i) => self.selected.insert(i, face),
            }
            return;
        }
        if !add && !toggle {
            self.selected.clear();
            self.instances.clear();
            self.edges.clear();
        }
        self.selected.extend(faces);
        self.selected.sort_unstable();
        self.selected.dedup();
    }

    /// Select tool drag box: what it took replaces the selection; with `add` (Ctrl) it is added, with `toggle` (Shift)
    /// each item goes in or out, with both (Ctrl+Shift) it is taken out, as in SketchUp.
    pub fn select_box(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize], add: bool, toggle: bool) {
        fn merge<T: Ord + Copy>(set: &mut Vec<T>, items: &[T], add: bool, toggle: bool) {
            match (add, toggle) {
                (true, true) => set.retain(|x| !items.contains(x)),
                (false, true) => {
                    for &x in items {
                        match set.binary_search(&x) {
                            Ok(k) => {
                                set.remove(k);
                            }
                            Err(k) => set.insert(k, x),
                        }
                    }
                }
                (add, false) => {
                    if !add {
                        set.clear();
                    }
                    set.extend_from_slice(items);
                    set.sort_unstable();
                    set.dedup();
                }
            }
        }
        self.section = None;
        let edges: Vec<[u32; 2]> = edges.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        merge(&mut self.selected, faces, add, toggle);
        merge(&mut self.edges, &edges, add, toggle);
        merge(&mut self.instances, instances, add, toggle);
    }

    /// Ctrl+A.
    pub fn select_all(&mut self, model: &Model, show_hidden: bool) {
        self.section = None;
        self.selected =
            (0..model.mesh().face_count()).filter(|&f| !model.mesh().face_off(f) && (show_hidden || !model.mesh().hide_flag(f))).collect();
        self.instances = (0..model.instances().len())
            .filter(|&i| !model.layer_off(model.instances()[i].layer) && (show_hidden || !model.instances()[i].hidden))
            .collect();
    }

    /// Mirror on the selection across the face under the mouse (the Mirror tool's click, and Edit > Mirror > across a face):
    /// the plane of the face `hit` is on, a face of the geometry being edited, of a group or component (as it is placed in
    /// the model) or of what lies outside the open group; copied with `copy`. One undo step (see [`Tools::mirror_selection`]).
    /// Returns the number of things flipped, or why nothing was.
    pub fn mirror_across(&mut self, model: &mut Model, hit: Option<&Hit>, copy: bool) -> Result<usize, String> {
        if !self.has_selection() {
            return Err("Select what to mirror first.".into());
        }
        let Some(h) = hit.filter(|h| h.face.is_some() || h.instance.is_some() || h.snap == Snap::OnFace) else {
            return Err("Nothing was mirrored. Click a face to mirror across.".into());
        };
        self.mirror_selection(model, h.point, h.plane.normal, copy)
    }

    /// What Move, Rotate and Scale work on: the selection, else the face or group under the mouse.
    fn target(&self, model: &Model, c: &Cursor) -> Option<Target> {
        let (faces, inst): (Vec<usize>, Vec<usize>) = if self.has_selection() {
            (self.selected.clone(), self.instances.clone())
        } else {
            (c.hit.and_then(|h| h.face).into_iter().collect(), c.hit.and_then(|h| h.instance).into_iter().collect())
        };
        let faces: Vec<usize> = faces.into_iter().filter(|&f| f < model.mesh().face_count()).collect();
        let inst: Vec<usize> = inst.into_iter().filter(|&i| i < model.instances().len()).collect();
        let mut verts: Vec<u32> = faces.iter().flat_map(|&f| model.mesh().face_vertices(f)).collect();
        if self.has_selection() {
            let n = model.mesh().vertex_count() as u32;
            verts.extend(self.edges.iter().flatten().copied().filter(|&v| v < n));
        }
        verts.sort_unstable();
        verts.dedup();
        (!verts.is_empty() || !inst.is_empty()).then_some(Target { faces, verts, inst })
    }

    /// Ends a Move, Rotate or Scale: the faces keep their numbers, so the selection stays. With `copy` (Move with Ctrl),
    /// a copy is moved instead and becomes the selection.
    fn transform(&mut self, model: &mut Model, t: &Target, f: impl Fn([f64; 3]) -> [f64; 3]) -> Result<(), String> {
        let xf = Xform::from_fn(f);
        if self.copy && self.tool == Tool::Move {
            let (faces, inst) = model.copy_all(&t.faces, &t.inst, &[xf]).map_err(|e| e.to_string())?;
            self.selected = faces;
            self.instances = inst;
            self.last_copy = Some((t.clone(), xf.origin(), model.state()));
            self.copy = false;
        } else {
            model.transform_all(&t.verts, &t.inst, &xf).map_err(|e| e.to_string())?;
        }
        self.op = Op::Idle;
        Ok(())
    }

    /// 3D Text: the words chosen in its window; the mouse now places them.
    pub fn begin_text3d(&mut self, text: &str, height: f64, depth: Option<f64>, font: Option<&std::path::Path>) -> Result<(), String> {
        if height.is_nan() || height <= 0.0 {
            return Err("the text needs a height".into());
        }
        let letters = crate::text3d::outlines(text, height, font).ok_or("the font can't be read")?;
        if letters.is_empty() {
            return Err("there's no text to draw".into());
        }
        self.set_tool(Tool::Text3D);
        self.op = Op::Place3D { text: text.to_string(), height, depth, font: font.map(|f| f.to_path_buf()), letters, at: None };
        Ok(())
    }

    /// Whether 3D Text is waiting for its words (the viewer shows its window).
    pub fn wants_text3d(&self) -> bool {
        self.tool == Tool::Text3D && matches!(self.op, Op::Idle)
    }

    /// Whether `x5` or `/5` typed now would make an array of the last copy.
    pub fn can_array(&self) -> bool {
        self.last_copy.is_some() && matches!(self.op, Op::Idle)
    }

    /// `x5` (or `5x`, `*5`): four more copies at the same spacing, five in all; `/5`: copies spaced evenly between the
    /// original and the copy, five spaces in all.
    fn array(&mut self, model: &mut Model, text: &str) -> Option<Result<(), String>> {
        let (src, d, state) = self.last_copy.clone()?;
        let t = text.trim();
        let (n, divide) = if let Some(n) = t.strip_prefix('/') {
            (n.trim().parse::<u32>().ok()?, true)
        } else {
            let n = t.strip_prefix(['x', 'X', '*']).or_else(|| t.strip_suffix(['x', 'X'])).map(str::trim)?;
            (n.parse::<u32>().ok()?, false)
        };
        if !(2..=1000).contains(&n) {
            return Some(Err("an array can have 2 to 1000 copies".into()));
        }
        if state != model.state() {
            self.last_copy = None;
            return Some(Err("the model has changed since the copy. To make an array, copy again".into()));
        }
        let steps: Vec<Xform> = if divide {
            (1..n).map(|k| Xform::translation(scale(d, k as f64 / n as f64))).collect()
        } else {
            (2..=n).map(|k| Xform::translation(scale(d, k as f64))).collect()
        };
        Some(match model.copy_all(&src.faces, &src.inst, &steps) {
            Ok((faces, inst)) => {
                self.selected = faces;
                self.instances = inst;
                self.last_copy = None;
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        })
    }

    /// Move, Rotate or Scale live on groups: which instances, the transform so far, and whether they are copies.
    pub fn preview_instances(&self) -> Option<(Vec<usize>, Xform, bool)> {
        let (t, xf) = self.live_transform()?;
        (!t.inst.is_empty()).then(|| (t.inst.clone(), xf, self.copy && self.tool == Tool::Move))
    }

    /// The Move, Rotate or Scale under way, and the transform it would make now.
    fn live_transform(&self) -> Option<(&Target, Xform)> {
        match &self.op {
            Op::Move { t, base, cursor: Some(c), .. } => Some((t, Xform::translation(sub(*c, *base)))),
            Op::Rotate { t, plane, center, start: Some(_), angle } => {
                let (center, n, a) = (*center, plane.normal, *angle);
                Some((t, Xform::from_fn(|q| rotate_about(q, center, n, a))))
            }
            Op::Scale { t, anchor, factor, axes, .. } => {
                let (anchor, f, axes) = (*anchor, *factor, *axes);
                Some((t, Xform::from_fn(|q| scale_axes(q, anchor, f, axes))))
            }
            _ => None,
        }
    }

    /// The open context's section planes' outlines, by plane: a square in each plane around its point, `size` across, and
    /// an arrow the way it looks (into what it keeps). None while View > Section Planes is off: nothing to draw or pick.
    pub fn section_segments(&self, model: &Model, size: f64) -> Vec<(usize, [f64; 3], [f64; 3])> {
        let mut out = Vec::new();
        if !self.show_section_planes {
            return out;
        }
        for (i, Section { point: o, normal: n, .. }) in model.sections().into_iter().enumerate() {
            let Some(p) = Plane::from_point_normal(o, n) else { continue };
            let h = size / 2.0;
            let corners = [p.to_world(-h, -h), p.to_world(h, -h), p.to_world(h, h), p.to_world(-h, h)];
            out.extend((0..4).map(|k| (i, corners[k], corners[(k + 1) % 4])));
            out.push((i, o, sub(o, scale(p.normal, h * 0.4))));
        }
        out
    }

    /// [`Tools::section_segments`] drawn: the selected plane in the selection colour, the one cutting orange, the others grey.
    pub fn section_outline(&self, model: &Model, size: f64) -> Vec<([f64; 3], [f64; 3], [f32; 4])> {
        let planes = model.sections();
        let selected = self.selected_section(model);
        let color = |i: usize| {
            if selected == Some(i) {
                crate::render::SELECTED_EDGE
            } else if planes[i].active {
                [0.9, 0.5, 0.15, 1.0]
            } else {
                [0.6, 0.6, 0.65, 1.0]
            }
        };
        self.section_segments(model, size).into_iter().map(|(i, a, b)| (a, b, color(i))).collect()
    }

    /// Select on a section plane's outline: plane `i` of the open context is the selection.
    pub fn select_section(&mut self, i: usize) {
        self.selected.clear();
        self.instances.clear();
        self.edges.clear();
        self.section = Some(i);
    }

    /// The selected section plane, while it is still there and nothing else is selected: a face, line or group selected
    /// after it (also by a panel or a tool that selects what it works on) takes the selection's place.
    pub fn selected_section(&self, model: &Model) -> Option<usize> {
        self.section.filter(|&i| !self.has_selection() && i < model.sections().len())
    }

    /// Erase on the selected section plane: it goes (one undo step).
    pub fn erase_section(&mut self, model: &mut Model) -> bool {
        let Some(i) = self.selected_section(model) else { return false };
        model.edit_sections(|s| {
            s.remove(i);
        });
        self.section = None;
        true
    }

    /// Reverse on the selected section plane: it cuts away the other side.
    pub fn reverse_section(&self, model: &mut Model) {
        if let Some(i) = self.selected_section(model) {
            model.edit_sections(|s| s[i].normal = s[i].normal.map(|c| -c));
        }
    }

    /// Active Cut on the selected section plane (or a double-click on it): it cuts, the others in its context stop; or it
    /// stops when it cut.
    pub fn toggle_cut(&self, model: &mut Model) {
        if let Some(i) = self.selected_section(model) {
            model.edit_sections(|s| {
                let on = !s[i].active;
                scene::activate_section(s, on.then_some(i));
            });
        }
    }

    /// The placed dimensions' lines (extension lines and the dimension line), in `color`.
    pub fn dim_lines(&self, model: &Model, color: [f32; 4]) -> Vec<([f64; 3], [f64; 3], [f32; 4])> {
        model.notes().dims.iter().flat_map(|d| dim_lines(d.a, d.b, d.offset, color)).collect()
    }

    /// Each placed dimension's label: where it goes (the middle of its dimension line) and the length, in the units shown.
    pub fn dim_labels(&self, model: &Model) -> Vec<([f64; 3], String)> {
        model.notes().dims.iter().map(|d| (add(scale(add(d.a, d.b), 0.5), d.offset), fmt(dist(d.a, d.b), self.units))).collect()
    }

    #[cfg(test)]
    fn is_busy(&self) -> bool {
        !matches!(self.op, Op::Idle)
    }

    /// Points that are not in the model yet but should still be snap targets
    /// (the Line tool's own corners, so the loop can be closed).
    pub fn pending_points(&self) -> Vec<[f64; 3]> {
        match &self.op {
            Op::Line { last, .. } => vec![*last],
            Op::Rect { start, .. } => vec![*start],
            Op::Round { center, .. } | Op::Pie { center, .. } => vec![*center],
            Op::Arc2 { a, b, .. } => std::iter::once(*a).chain(*b).collect(),
            Op::Arc3 { a, m, .. } => std::iter::once(*a).chain(*m).collect(),
            Op::RotRect { a, b, .. } => std::iter::once(*a).chain(*b).collect(),
            Op::Move { base, .. } => vec![*base],
            Op::Tape { start, .. } => vec![*start],
            _ => Vec::new(),
        }
    }

    /// Faces to draw highlighted: the selection, or the face a click would act on.
    pub fn highlight_instances(&self) -> Vec<usize> {
        match (self.tool, &self.op) {
            (Tool::Eraser, Op::Idle) => self.hover_instance.into_iter().collect(),
            // what Move would take under the mouse is not lit while it moves text, nor behind text it would take
            (t, Op::Idle) if t.transforms() && !self.has_selection() && self.lit_text().is_none() => {
                self.hover_instance.into_iter().collect()
            }
            (t, _) if t.transforms() && !self.has_selection() => self.live_transform().map(|(t, _)| t.inst.clone()).unwrap_or_default(),
            _ => self.instances.clone(),
        }
    }

    pub fn highlight(&self) -> Vec<usize> {
        match (self.tool, &self.op) {
            (Tool::PushPull, Op::Idle) => self.hover_face.into_iter().collect(),
            (Tool::Eraser, Op::Idle) => Vec::new(),
            (Tool::PushPull, _) => Vec::new(),
            (t, Op::Idle) if t.transforms() && !self.has_selection() && self.lit_text().is_none() => self.hover_face.into_iter().collect(),
            _ => self.selected.clone(),
        }
    }

    /// Cursor position and snap after the tool's own inference (axis locks,
    /// keeping to the workplane), for the marker and tooltip.
    pub fn marker(&self, c: &Cursor) -> Option<([f64; 3], Snap)> {
        match &self.op {
            Op::Line { plane, last, .. } => {
                // a snap wins; then the red, green or blue axis through the last point; then the face or ground under the
                // mouse, locked onto an axis of its plane when close to one
                if let Some(h) = c.hit.filter(|h| matches!(h.snap, Snap::Endpoint | Snap::Midpoint | Snap::OnGuide | Snap::Origin)) {
                    return Some((h.point, h.snap));
                }
                if let Some((p, a)) = ray_axis_lock(*last, c, &self.axes.dirs) {
                    return Some((p, Snap::OnAxis(a)));
                }
                let (p, snap) = match c.hit {
                    Some(h) => (h.point, h.snap),
                    None => on_plane(&Plane { origin: *last, ..*plane }, c)?,
                };
                let level = Plane { origin: *last, ..Plane::from_point_normal(*last, plane.normal).unwrap_or(*plane) };
                if dot(sub(p, *last), level.normal).abs() <= 1e-4 * (1.0 + len(p)) {
                    let (q, axis) = axis_lock(&level, *last, p, &self.axes.dirs);
                    return Some((q, axis.map_or(snap, Snap::OnAxis)));
                }
                Some((p, snap))
            }
            Op::Rect { plane, .. } | Op::Round { plane, .. } | Op::RotRect { plane, .. } | Op::Pie { plane, .. } => on_plane(plane, c),
            Op::Arc2 { plane, .. } | Op::Arc3 { plane, .. } | Op::Free { plane, .. } => on_plane(plane, c),
            Op::Rotate { plane, .. } | Op::Protract { plane, .. } => on_plane(plane, c),
            Op::Move { base, .. } | Op::Tape { start: base, .. } | Op::Axes { origin: base, .. } => {
                // a snap wins; else the mouse locks onto an axis through the start point when it is close to one
                match c.hit {
                    Some(h) if matches!(h.snap, Snap::Endpoint | Snap::Midpoint | Snap::OnGuide) => Some((h.point, h.snap)),
                    _ => ray_axis_lock(*base, c, &self.axes.dirs).map(|(p, a)| (p, Snap::OnAxis(a))).or(c.hit.map(|h| (h.point, h.snap))),
                }
            }
            Op::Text { point, .. } => {
                // on what is under the mouse, else on a plane through the point facing the eye
                c.hit.map(|h| (h.point, h.snap)).or_else(|| on_plane(&Plane::from_point_normal(*point, scale(c.dir, -1.0))?, c))
            }
            Op::Push { .. } | Op::Scale { .. } | Op::Offset { .. } => None,
            Op::Follow { .. } | Op::Dim { .. } | Op::Place3D { .. } => c.hit.map(|h| (h.point, h.snap)),
            // From Scratch: on the level of the first corner
            Op::Scratch { start, .. } => c
                .hit
                .filter(|h| matches!(h.snap, Snap::Endpoint | Snap::Midpoint))
                .map(|h| (h.point, h.snap))
                .or_else(|| on_plane(&Plane { origin: *start, ..Plane::ground() }, c)),
            Op::Smoove { .. } => None,
            Op::Idle => c.hit.map(|h| (h.point, h.snap)),
        }
    }

    /// Mouse moved: updates the rubber band or the push/pull distance.
    pub fn hover(&mut self, c: &Cursor) {
        let marker = self.marker(c);
        self.hover_face = c.hit.and_then(|h| h.face);
        self.hover_instance = c.hit.and_then(|h| h.instance);
        match &mut self.op {
            Op::Line { cursor, axis, .. } => {
                *cursor = marker.map(|m| m.0);
                *axis = match marker {
                    Some((_, Snap::OnAxis(a))) => Some(a),
                    _ => None,
                };
            }
            Op::Rect { cursor, .. } | Op::Round { cursor, .. } | Op::RotRect { cursor, .. } | Op::Pie { cursor, .. } => {
                *cursor = marker.map(|m| m.0)
            }
            Op::Tape { cursor, .. } | Op::Arc2 { cursor, .. } | Op::Arc3 { cursor, .. } | Op::Dim { cursor, .. } => {
                *cursor = marker.map(|m| m.0)
            }
            Op::Text { cursor, .. } | Op::Axes { cursor, .. } => *cursor = marker.map(|m| m.0),
            Op::Place3D { at, .. } => *at = c.hit.map(|h| Plane { origin: marker.map_or(h.point, |m| m.0), ..h.plane }),
            Op::Free { points, .. } => {
                // a new point once the mouse has moved a little way from the last
                if let (Some((p, _)), Some(&last)) = (marker, points.last()) {
                    let reach = points.first().map_or(1.0, |&f| dist(f, last)).max(0.02);
                    if dist(p, last) > reach * 0.02 && points.len() < 2000 {
                        points.push(p);
                    }
                }
            }
            Op::Move { cursor, axis, base, glue, .. } => {
                // a glued component slides in its face's plane
                *cursor = marker.map(|m| match glue {
                    Some(n) => {
                        let d = sub(m.0, *base);
                        sub(m.0, scale(*n, dot(d, *n)))
                    }
                    None => m.0,
                });
                *axis = match marker {
                    Some((_, Snap::OnAxis(a))) => Some(a),
                    _ => None,
                };
            }
            Op::Rotate { plane, center, start: Some(start), angle, .. } | Op::Protract { plane, center, start: Some(start), angle } => {
                if let Some(a) = marker.and_then(|(p, _)| sketch::angle_between(plane, *center, *start, p)) {
                    *angle = snap_angle(a);
                }
            }
            Op::Scale { anchor, start, factor, .. } => {
                let axis = sub(*start, *anchor);
                let l = len(axis);
                if let (Some(dir), true) = (normalize(axis), l > 1e-9) {
                    if let Some(t) = closest_on_line(*anchor, dir, c.origin, c.dir) {
                        if t > 1e-6 {
                            *factor = t / l;
                        }
                    }
                }
            }
            Op::Push { base, normal, distance, refused, .. } => {
                if let Some(d) = closest_on_line(*base, *normal, c.origin, c.dir) {
                    // a reason belongs to the distance it was found at
                    if d != *distance {
                        *refused = None;
                    }
                    *distance = d;
                }
            }
            Op::Offset { ring, normal, d, .. } => {
                // how far the mouse is inside the outline (negative outside), in the face's plane
                if let Some(p) = Plane::from_point_normal(ring[0], *normal).and_then(|pl| pl.intersect_ray(c.origin, c.dir)) {
                    *d = inside_distance(ring, *normal, p);
                }
            }
            Op::Scratch { cursor, .. } => *cursor = marker.map(|m| m.0),
            Op::Smoove { center, height } => {
                if let Some(h) = closest_on_line(*center, [0.0, 0.0, 1.0], c.origin, c.dir) {
                    *height = h;
                }
            }
            Op::Rotate { .. } | Op::Protract { .. } | Op::Follow { .. } | Op::Idle => {}
        }
    }

    /// Whether a click here would make screen text: the Text tool, at its first click, in empty space (nothing of the model
    /// under the mouse, only the ground or the sky), as SketchUp's Text tool does.
    pub fn makes_screen_text(&self, c: &Cursor) -> bool {
        self.tool == Tool::Text
            && matches!(self.op, Op::Idle)
            && c.hit.is_none_or(|h| h.face.is_none() && h.instance.is_none() && h.line.is_none() && h.snap == Snap::Ground)
    }

    /// Screen text at (`x`, `y`), fractions of the view's width and height from the top left: it goes into the notes and the
    /// viewer opens it for typing.
    pub fn add_screen_text(&mut self, model: &mut Model, x: f64, y: f64) {
        model.edit_notes(|n| n.screen_texts.push(ScreenText { x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), text: "Enter text".into() }));
        self.edit_screen_text = Some(model.notes().screen_texts.len() - 1);
    }

    /// Whether a press on text takes hold of it: Select's and Move's when no move is under way, and Move's only with nothing
    /// selected (with a selection, Move's press moves that from wherever it is, as in SketchUp).
    fn takes_text(&self) -> bool {
        match self.tool {
            Tool::Select => matches!(self.op, Op::Idle),
            Tool::Move => matches!(self.op, Op::Idle) && !self.has_selection(),
            _ => false,
        }
    }

    /// The left button goes down, the mouse at `p`, on text `under` if any. Select and Move take hold of that text to drag
    /// it (and Move to carry it after a click), when no move is under way and Move has nothing selected; while Move carries
    /// text, the press is the click that puts it down. Returns whether the press is the text's (see
    /// [`Tools::text_pressed`]).
    pub fn press_text(&mut self, model: &Model, under: Option<TextRef>, p: Pointer) -> bool {
        if self.held_text.is_none() && self.takes_text() {
            let notes = model.notes();
            let text = match under {
                Some(TextRef::Model(i)) => notes.labels.get(i).map(|l| (i, TextAt::Model(l.at))),
                Some(TextRef::Screen(i)) => notes.screen_texts.get(i).map(|t| (i, TextAt::Screen([t.x, t.y]))),
                None => None,
            };
            self.held_text = text.map(|(index, from)| HeldText { index, from, grab: p, carried: false });
        }
        self.text_press = self.held_text.is_some();
        self.text_press
    }

    /// Whether text is being moved (dragged, or carried by Move).
    pub fn holds_text(&self) -> bool {
        self.held_text.is_some()
    }

    /// Whether the left button is down for text: until it comes up, the mouse is the text's, even when Esc, an undo or
    /// another tool let the text go meanwhile.
    pub fn text_pressed(&self) -> bool {
        self.text_press
    }

    /// The text being moved, with the mouse at `p`: its number, and where it is drawn, as far from where it was as the mouse
    /// went from where it took hold. Screen text goes across the view and is kept inside it. The words of text with a leader
    /// stay as far from the mouse on the screen as they were when it took hold, at their depth in the view as it is now (a
    /// plane through where they were, facing the eye), so they stay by the mouse when the view is turned or zoomed meanwhile;
    /// where that plane cannot be met (it is behind the eye) they are drawn where they were.
    pub fn held_text_at(&self, p: Pointer) -> Option<(usize, TextAt)> {
        let h = self.held_text?;
        let at = match h.from {
            TextAt::Screen([x, y]) => {
                let x = x + f64::from((p.at.0 - h.grab.at.0) / p.view.0.max(1.0));
                let y = y + f64::from((p.at.1 - h.grab.at.1) / p.view.1.max(1.0));
                TextAt::Screen([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)])
            }
            TextAt::Model(from) => {
                let (grab, camera) = (h.grab, p.camera);
                let plane = Plane::from_point_normal(from, (camera.eye() - camera.target).into());
                let on_plane = |at: Option<(f32, f32)>| {
                    let (x, y) = at?;
                    let (origin, dir) = camera.ray(x, y, p.view.0, p.view.1);
                    plane?.intersect_ray(origin.into(), dir.into())
                };
                // where they were drawn when the mouse took hold, moved on the screen as far as the mouse went since
                let to = grab.camera.project(DVec3::from(from), grab.view.0, grab.view.1);
                let to = to.map(|(x, y)| (x + (p.at.0 - grab.at.0), y + (p.at.1 - grab.at.1)));
                // measured from where they were as drawn now, so a mouse back where it took hold leaves them exactly there
                let now = camera.project(DVec3::from(from), p.view.0, p.view.1);
                let went = on_plane(to).zip(on_plane(now)).map(|(to, now)| sub(to, now));
                TextAt::Model(went.map_or(from, |d| add(from, d)))
            }
        };
        Some((h.index, at))
    }

    /// The left button comes up; `moved`: the mouse went far enough to make it a drag. A drag puts the text it held down
    /// under the mouse, as one undo step, and so does the click after Move picked it up; text with a leader keeps the point
    /// it points at. A click picks it up with Move (it follows the mouse until the next click) and lets it go where it was
    /// with Select. Returns whether the release was the text's (false: a press that was not, or a plain click, for the tool
    /// to take); a press whose text was let go meanwhile (Esc, an undo, another tool) ends here and does nothing more.
    pub fn release_text(&mut self, model: &mut Model, p: Pointer, moved: bool) -> bool {
        if !std::mem::take(&mut self.text_press) {
            return false;
        }
        let Some(h) = self.held_text else { return true };
        if !moved && !h.carried {
            if self.tool == Tool::Move {
                self.held_text = Some(HeldText { carried: true, ..h });
                return true;
            }
            self.held_text = None;
            return false;
        }
        let to = self.held_text_at(p);
        self.held_text = None;
        let notes = model.notes();
        match to {
            Some((i, TextAt::Model(at))) if notes.labels.get(i).is_some_and(|l| l.at != at) => model.edit_notes(|n| n.labels[i].at = at),
            Some((i, TextAt::Screen([x, y]))) if notes.screen_texts.get(i).is_some_and(|t| [t.x, t.y] != [x, y]) => {
                model.edit_notes(|n| (n.screen_texts[i].x, n.screen_texts[i].y) = (x, y))
            }
            _ => {}
        }
        true
    }

    /// The text under the mouse, as it moves: what a press there would offer the tool (none in a model that cannot be
    /// changed, or while words are being typed). Move with nothing selected lights it rather than the face or group behind it,
    /// as SketchUp does.
    pub fn hover_text(&mut self, under: Option<TextRef>) {
        self.hover_text = under;
    }

    /// The text to draw lit: the text being moved, else the text under the mouse that a press of Move would take hold of.
    pub fn lit_text(&self) -> Option<TextRef> {
        match self.held_text {
            Some(h) => Some(h.text()),
            None => self.hover_text.filter(|_| self.tool == Tool::Move && self.takes_text()),
        }
    }

    /// Paint Bucket's Alt+click: takes up the paint that shows where the mouse is (see [`paint_shown`]; `show_hidden`: View >
    /// Hidden Geometry is on); off every face it keeps the one it has.
    pub fn pick_up_paint(&mut self, model: &mut Model, c: &Cursor, show_hidden: bool) {
        if let Some(p) = paint_shown(model, c, show_hidden) {
            self.paint_color = p;
        }
    }

    /// Left click. Returns a status message for errors the user should see.
    pub fn click(&mut self, model: &mut Model, c: &Cursor) -> Result<(), String> {
        self.hover(c);
        let marker = self.marker(c);
        match (self.tool, std::mem::replace(&mut self.op, Op::Idle)) {
            (Tool::Select, _) => self.select(model, c.hit.and_then(|h| h.face), c.hit.and_then(|h| h.instance), false, false, false),
            (Tool::RotatedRectangle, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::RotRect { plane: h.plane, a: h.point, b: None, cursor: None };
                }
            }
            (Tool::RotatedRectangle, Op::RotRect { plane, a, b, .. }) => match (b, marker) {
                (None, Some((p, _))) if dist(a, p) > 1e-6 => self.op = Op::RotRect { plane, a, b: Some(p), cursor: None },
                (Some(b), Some((p, _))) => self.commit(model, sketch::rotated_rectangle(&plane, a, b, p))?,
                (b, _) => self.op = Op::RotRect { plane, a, b, cursor: None },
            },
            (Tool::FollowMe, Op::Idle) => {
                let face = c.hit.and_then(|h| h.face).ok_or("click the face to sweep along the path")?;
                self.op = Op::Follow { face };
            }
            (Tool::FollowMe, Op::Follow { face }) => {
                let Some(line) = c.hit.and_then(|h| h.line) else {
                    self.op = Op::Follow { face };
                    return Err("now click a line of the path".into());
                };
                let mesh = model.mesh();
                let centre = {
                    let vs = mesh.face_vertices(face);
                    let mut c = [0.0f64; 3];
                    for &v in &vs {
                        c = add(c, mesh.positions[v as usize]);
                    }
                    scale(c, 1.0 / vs.len().max(1) as f64)
                };
                let (path, closed) = path_through(&mesh.lines, &mesh.positions, line, centre).ok_or("that line isn't part of a path")?;
                model.follow_me(face, &path, closed).map_err(|e| e.to_string())?;
                self.model_changed();
            }
            (Tool::Dimensions, Op::Idle) => {
                if let Some((p, _)) = marker {
                    self.op = Op::Dim { a: p, b: None, cursor: None };
                }
            }
            (Tool::Dimensions, Op::Dim { a, b, cursor }) => match (b, marker) {
                (None, Some((p, _))) if dist(a, p) > 1e-6 => self.op = Op::Dim { a, b: Some(p), cursor: None },
                (Some(b), Some((p, _))) => {
                    let offset = dim_offset(a, b, p);
                    model.edit_notes(|n| n.dims.push(Dimension { a, b, offset }));
                }
                (b, _) => self.op = Op::Dim { a, b, cursor },
            },
            (Tool::SectionPlane, _) => {
                // on the face clicked, cutting away what is in front of it, in the open context: inside a group it cuts only
                // that group
                let face = c.hit.and_then(|h| h.face).ok_or("click a face to put the section plane on it")?;
                let n = model.mesh().face_normal(face);
                if let (Some(h), true) = (c.hit, n != [0.0; 3]) {
                    model.edit_sections(|s| scene::add_section(s, h.point, n));
                    self.section = None;
                }
            }
            (Tool::PaintBucket, _) => {
                // a click on what is selected paints the whole selection, as in SketchUp: its faces, and its groups and
                // components, whose paint shows on what has no colour of its own inside them
                let (face, instance) = (c.hit.and_then(|h| h.face), c.hit.and_then(|h| h.instance));
                let selected = face.is_some_and(|f| self.selected.binary_search(&f).is_ok())
                    || instance.is_some_and(|i| self.instances.binary_search(&i).is_ok());
                let painted = match (face, instance) {
                    _ if selected => Some((self.selected.clone(), self.instances.clone())),
                    (Some(f), _) => Some((vec![f], Vec::new())),
                    (None, Some(i)) => Some((Vec::new(), vec![i])),
                    (None, None) => None,
                };
                if let Some((faces, instances)) = painted {
                    model.paint_all(&faces, &instances, self.paint_color).map_err(|e| e.to_string())?;
                }
            }
            (Tool::SandboxScratch, Op::Idle) => {
                if let Some((p, _)) = marker {
                    self.op = Op::Scratch { start: p, cursor: None };
                }
            }
            (Tool::SandboxScratch, Op::Scratch { start, cursor }) => {
                let end = marker.map(|m| m.0).or(cursor).ok_or("click the opposite corner")?;
                let i = model.sandbox_from_scratch(start, end, self.grid_spacing)?;
                self.model_changed();
                self.instances = vec![i];
            }
            (Tool::Smoove, Op::Idle) => {
                let h = c.hit.filter(|h| h.face.is_some()).ok_or("double-click the ground first, then click on it")?;
                self.op = Op::Smoove { center: h.point, height: 0.0 };
            }
            (Tool::Smoove, Op::Smoove { center, height }) => {
                model.smoove(center, self.smoove_radius, height).map_err(|e| e.to_string())?;
                self.model_changed();
            }
            (Tool::Offset, Op::Idle) => {
                let face = c.hit.and_then(|h| h.face).ok_or("click a face to offset its edges")?;
                let ring: Vec<[f64; 3]> = model.mesh().face_vertices(face).iter().map(|&v| model.mesh().positions[v as usize]).collect();
                let normal = model.mesh().face_normal(face);
                if normal != [0.0; 3] {
                    self.op = Op::Offset { face, ring, normal, d: 0.0 };
                    self.hover(c);
                }
            }
            (Tool::Offset, Op::Offset { face, ring, normal, d }) => self.offset(model, face, &ring, normal, d)?,
            (Tool::TwoPointArc, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Arc2 { plane: Plane { origin: h.point, ..h.plane }, a: h.point, b: None, cursor: None };
                }
            }
            (Tool::TwoPointArc, Op::Arc2 { plane, a, b, .. }) => match (b, marker) {
                (None, Some((p, _))) if dist(a, p) > 1e-6 => self.op = Op::Arc2 { plane, a, b: Some(p), cursor: None },
                (Some(b), Some((p, _))) => {
                    let bulge = bulge_toward(&plane, a, b, p);
                    self.draw_arc(model, sketch::arc_by_bulge(&plane, a, b, bulge, self.arc_segments))?
                }
                (b, _) => self.op = Op::Arc2 { plane, a, b, cursor: None },
            },
            (Tool::ThreePointArc, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Arc3 { plane: Plane { origin: h.point, ..h.plane }, a: h.point, m: None, cursor: None };
                }
            }
            (Tool::ThreePointArc, Op::Arc3 { plane, a, m, .. }) => match (m, marker) {
                (None, Some((p, _))) if dist(a, p) > 1e-6 => self.op = Op::Arc3 { plane, a, m: Some(p), cursor: None },
                (Some(m), Some((p, _))) => self.draw_arc(model, sketch::arc_three_points(&plane, a, m, p, self.arc_segments))?,
                (m, _) => self.op = Op::Arc3 { plane, a, m, cursor: None },
            },
            (Tool::Arc, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Pie { plane: Plane { origin: h.point, ..h.plane }, center: h.point, start: None, cursor: None };
                }
            }
            (Tool::Arc, Op::Pie { plane, center, start, .. }) => match (start, marker) {
                (None, Some((p, _))) if dist(center, p) > 1e-6 => self.op = Op::Pie { plane, center, start: Some(p), cursor: None },
                (Some(st), Some((p, _))) => {
                    let sweep = sketch::angle_between(&plane, center, st, p).map(snap_angle).unwrap_or(0.0);
                    self.draw_arc(model, sketch::arc_from_center(&plane, center, st, sweep, self.arc_segments))?
                }
                (start, _) => self.op = Op::Pie { plane, center, start, cursor: None },
            },
            (Tool::Pie, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Pie { plane: h.plane, center: h.point, start: None, cursor: None };
                }
            }
            (Tool::Pie, Op::Pie { plane, center, start, .. }) => match (start, marker) {
                (None, Some((p, _))) if dist(center, p) > 1e-6 => self.op = Op::Pie { plane, center, start: Some(p), cursor: None },
                (Some(st), Some((p, _))) => {
                    let sweep = sketch::angle_between(&plane, center, st, p).map(snap_angle).unwrap_or(0.0);
                    self.commit(model, sketch::pie(&plane, center, st, sweep, self.arc_segments))?
                }
                (start, _) => self.op = Op::Pie { plane, center, start, cursor: None },
            },
            (Tool::Move, Op::Idle) => {
                let t = self.target(model, c).ok_or("select something to move, or point at a face or group")?;
                if let Some(h) = c.hit {
                    // one glued component on its own: it stays on its face
                    let glue =
                        if t.faces.is_empty() && t.verts.is_empty() && t.inst.len() == 1 { model.glue_normal(t.inst[0]) } else { None };
                    self.op = Op::Move { t, base: h.point, cursor: None, axis: None, glue };
                }
            }
            (Tool::Move, Op::Move { t, base, cursor, axis, glue }) => match marker {
                Some((p, _)) => {
                    let to = if glue.is_some() { cursor.unwrap_or(p) } else { p };
                    let d = sub(to, base);
                    self.transform(model, &t, |q| add(q, d))?;
                }
                None => self.op = Op::Move { t, base, cursor, axis, glue },
            },
            (Tool::Rotate, Op::Idle) => {
                let t = self.target(model, c).ok_or("select something to rotate, or point at a face or group")?;
                if let Some(h) = c.hit {
                    self.op = Op::Rotate { t, plane: Plane { origin: h.point, ..h.plane }, center: h.point, start: None, angle: 0.0 };
                }
            }
            (Tool::Rotate, Op::Rotate { t, plane, center, start, angle }) => match (start, marker) {
                (None, Some((p, _))) if dist(center, p) > 1e-6 => self.op = Op::Rotate { t, plane, center, start: Some(p), angle: 0.0 },
                (Some(_), _) => {
                    let n = plane.normal;
                    self.transform(model, &t, |q| rotate_about(q, center, n, angle))?;
                }
                (start, _) => self.op = Op::Rotate { t, plane, center, start, angle },
            },
            (Tool::Scale, Op::Idle) => {
                let t = self.target(model, c).ok_or("select something to scale, or point at a face or group")?;
                if let Some(h) = c.hit {
                    // the grip: which ways it scales, as SketchUp's grips (a corner all ways, an edge's middle two, a face's
                    // middle one)
                    let pts = target_points(model, &t);
                    let axes = grip_axes(&pts, h.point);
                    let anchor = opposite_corner(&pts, h.point);
                    // the grip moved only along the ways it scales
                    let start = std::array::from_fn(|i| if axes[i] { h.point[i] } else { anchor[i] });
                    if !axes.contains(&true) || dist(anchor, start) < 1e-9 {
                        return Err("click a point farther from the middle of what you're scaling".into());
                    }
                    self.op = Op::Scale { t, anchor, start, factor: 1.0, axes };
                }
            }
            (Tool::Scale, Op::Scale { t, anchor, factor, axes, .. }) => {
                self.transform(model, &t, |q| scale_axes(q, anchor, factor, axes))?
            }
            (Tool::TapeMeasure, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Tape { start: h.point, cursor: None };
                }
            }
            (Tool::TapeMeasure, Op::Tape { start, cursor }) => match marker {
                Some((p, _)) => self.add_tape_guides(model, start, p),
                None => self.op = Op::Tape { start, cursor },
            },
            (Tool::Protractor, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Protract { plane: Plane { origin: h.point, ..h.plane }, center: h.point, start: None, angle: 0.0 };
                }
            }
            (Tool::Protractor, Op::Protract { plane, center, start, angle }) => match (start, marker) {
                (None, Some((p, _))) if dist(center, p) > 1e-6 => self.op = Op::Protract { plane, center, start: Some(p), angle: 0.0 },
                (Some(st), _) => self.add_protractor_guide(model, &plane, center, st, angle),
                (start, _) => self.op = Op::Protract { plane, center, start, angle },
            },
            (Tool::Text3D, Op::Place3D { text, height, depth, font, letters, at }) => {
                let Some(plane) = at else {
                    self.op = Op::Place3D { text, height, depth, font, letters, at };
                    return Err("click a face or the ground to place the text".into());
                };
                let mesh = crate::text3d::geometry(&text, height, depth, &plane, font.as_deref())?;
                let i = model.place_group(&mesh, false).map_err(|e| e.to_string())?;
                self.set_tool(Tool::Select);
                self.model_changed();
                self.instances = vec![i];
            }
            (Tool::Text, Op::Idle) => {
                let h = c.hit.ok_or("click a point, edge or face for the text to point at")?;
                self.op = Op::Text { point: h.point, text: self.default_text(model, &h), cursor: None };
            }
            (Tool::Text, Op::Text { point, text, cursor }) => {
                let at = marker.map(|m| m.0).or(cursor).unwrap_or(point);
                model.edit_notes(|n| n.labels.push(Label { point, at, text }));
                self.edit_label = Some(model.notes().labels.len() - 1);
            }
            (Tool::Axes, Op::Idle) => {
                if let Some((p, _)) = marker {
                    self.op = Op::Axes { origin: p, red: None, cursor: None };
                }
            }
            (Tool::Axes, Op::Axes { origin, red: None, cursor }) => match marker.and_then(|(p, _)| normalize(sub(p, origin))) {
                Some(d) => self.op = Op::Axes { origin, red: Some(d), cursor: None },
                None => self.op = Op::Axes { origin, red: None, cursor },
            },
            (Tool::Axes, Op::Axes { origin, red: Some(red), cursor }) => {
                // green: the way to the click, square to red; blue makes a right-handed set
                let to = marker.map(|m| sub(m.0, origin)).unwrap_or([0.0; 3]);
                match normalize(sub(to, scale(red, dot(to, red)))) {
                    Some(green) => {
                        let blue = cross(red, green);
                        model.edit_notes(|n| n.axes = Axes { origin, dirs: [red, green, blue] });
                        self.axes = model.notes().axes;
                        self.set_tool(Tool::Select);
                    }
                    None => {
                        self.op = Op::Axes { origin, red: Some(red), cursor };
                        return Err("click a green direction that isn't along the red axis".into());
                    }
                }
            }
            // the Eraser takes a line under the mouse before the face behind it
            (Tool::Eraser, _) if c.hit.and_then(|h| h.line).is_some() => {
                model.erase_line(c.hit.and_then(|h| h.line).expect("checked")).map_err(|e| e.to_string())?;
            }
            (Tool::Eraser, _) if c.hit.and_then(|h| h.instance).is_some() => {
                model.erase_instances(&[c.hit.and_then(|h| h.instance).expect("checked")]).map_err(|e| e.to_string())?;
                self.model_changed();
            }
            // a face under the pointer is left alone: faces go only through the right-click menu (SketchUp)
            (Tool::Eraser, _) => {}
            (Tool::Line, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Line { plane: h.plane, last: h.point, cursor: None, axis: None };
                }
            }
            (Tool::Line, Op::Line { plane, last, .. }) => match marker {
                Some((p, _)) => self.add_line_point(model, plane, last, p)?,
                None => self.op = Op::Line { plane, last, cursor: None, axis: None },
            },
            (Tool::Rectangle, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Rect { plane: h.plane, start: h.point, cursor: None };
                }
            }
            (Tool::Rectangle, Op::Rect { plane, start, .. }) => match marker {
                Some((p, _)) => self.commit(model, sketch::rectangle(&plane, start, p))?,
                None => self.op = Op::Rect { plane, start, cursor: None },
            },
            (Tool::Circle | Tool::Polygon, Op::Idle) => {
                if let Some(h) = c.hit {
                    self.op = Op::Round { plane: h.plane, center: h.point, cursor: None };
                }
            }
            (Tool::Circle | Tool::Polygon, Op::Round { plane, center, .. }) => match marker {
                Some((p, _)) => self.commit(model, sketch::regular_polygon(&plane, center, p, self.sides()))?,
                None => self.op = Op::Round { plane, center, cursor: None },
            },
            (Tool::PushPull, Op::Idle) => {
                if let Some(Hit { face: Some(face), point, .. }) = c.hit {
                    let normal = model.mesh().face_normal(face);
                    if normal != [0.0; 3] {
                        self.op = Op::Push { face, base: point, normal, distance: 0.0, refused: None };
                    }
                }
            }
            (Tool::PushPull, Op::Push { face, distance, .. }) => self.push(model, face, distance)?,
            (_, op) => self.op = op,
        }
        Ok(())
    }

    /// Enter in the Measurements box.
    pub fn type_entry(&mut self, model: &mut Model, text: &str) -> Result<(), String> {
        // angles (Rotate, Protractor, a pie's sweep) and scale factors are plain numbers, not lengths
        if let Some(r) = self.type_number(model, text) {
            return r;
        }
        if let Some(r) = self.array(model, text) {
            return r;
        }
        let entry = parse_entry(text, self.units).ok_or_else(|| format!("\"{text}\" isn't a size you can use here"))?;
        match (entry, std::mem::replace(&mut self.op, Op::Idle)) {
            (Entry::Sides(n), op) if matches!(self.tool, Tool::Circle | Tool::Polygon) => {
                match self.tool {
                    Tool::Circle => self.circle_segments = n,
                    _ => self.polygon_sides = n,
                }
                self.op = op;
            }
            (Entry::Value(len), Op::Line { plane, last, cursor, axis }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, last)));
                let Some(dir) = dir else {
                    self.op = Op::Line { plane, last, cursor, axis };
                    return Err("move the mouse in the direction you want first".into());
                };
                self.add_line_point(model, plane, last, add(last, scale(dir, len)))?;
            }
            (Entry::Pair(w, h), Op::Rect { plane, start, cursor }) => {
                // Typed sizes follow the side of the start point the mouse is on.
                let (sx, sy) = match cursor {
                    Some(c) => {
                        let (a, b) = (plane.to_local(start), plane.to_local(c));
                        (sign(b[0] - a[0]), sign(b[1] - a[1]))
                    }
                    None => (1.0, 1.0),
                };
                let a = plane.to_local(start);
                let corner = plane.to_world(a[0] + sx * w.abs(), a[1] + sy * h.abs());
                self.commit(model, sketch::rectangle(&plane, start, corner))?;
            }
            (Entry::Value(r), Op::Round { plane, center, cursor }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, center))).unwrap_or(plane.u);
                let rim = add(center, scale(dir, r.abs()));
                self.commit(model, sketch::regular_polygon(&plane, center, rim, self.sides()))?;
            }
            (Entry::Value(d), Op::Push { face, .. }) => self.push(model, face, d)?,
            (Entry::Sides(n), op @ Op::Pie { .. }) => {
                self.arc_segments = n;
                self.op = op;
            }
            (Entry::Sides(n), Op::Idle) if matches!(self.tool, Tool::Pie | Tool::Arc | Tool::TwoPointArc | Tool::ThreePointArc) => {
                self.arc_segments = n
            }
            (Entry::Sides(n), op @ (Op::Arc2 { .. } | Op::Arc3 { .. })) => {
                self.arc_segments = n;
                self.op = op;
            }
            (Entry::Value(d), Op::Offset { face, ring, normal, d: shown }) => {
                // typed: in or out as the mouse is
                self.offset(model, face, &ring, normal, d.abs() * if shown < 0.0 { -1.0 } else { 1.0 })?
            }
            // Fillet: a number followed by s sets the arc's segments
            (Entry::Sides(n), Op::Idle) if self.tool == Tool::Fillet => {
                if n as usize > daedalus_core::fillet::MAX_SEGMENTS {
                    return Err(format!("a fillet can have up to {} segments", daedalus_core::fillet::MAX_SEGMENTS));
                }
                self.fillet_segments = n as usize;
            }
            // Chamfer and Fillet: the distance or radius, applied to the selected edges
            (Entry::Value(d), Op::Idle) if matches!(self.tool, Tool::Chamfer | Tool::Fillet) => {
                if self.edges.is_empty() {
                    return Err("click the edges first".into());
                }
                let edges = self.edges.clone();
                match self.tool {
                    Tool::Chamfer => model.chamfer(&edges, d),
                    _ => model.fillet(&edges, d, self.fillet_segments),
                }?;
                self.model_changed();
            }
            // Sandbox: typed before the first click, From Scratch's grid spacing and Smoove's radius; during Smoove, its height
            (Entry::Value(d), Op::Idle) if self.tool == Tool::SandboxScratch => {
                if d <= 0.0 {
                    return Err("the grid spacing has to be more than 0".into());
                }
                self.grid_spacing = d;
            }
            (Entry::Value(d), Op::Idle) if self.tool == Tool::Smoove => {
                if d <= 0.0 {
                    return Err("the radius has to be more than 0".into());
                }
                self.smoove_radius = d;
            }
            (Entry::Value(d), Op::Smoove { center, .. }) => {
                model.smoove(center, self.smoove_radius, d).map_err(|e| e.to_string())?;
                self.model_changed();
            }
            (Entry::Value(d), Op::Idle) if self.tool == Tool::SectionPlane && !model.sections().is_empty() => {
                // typed: the selected plane, else the current one, moves that far into the model
                let pick = self.selected_section(model);
                model.edit_sections(|s| {
                    if let Some(i) = pick.or(scene::current_section(s)) {
                        s[i].point = sub(s[i].point, scale(s[i].normal, d));
                    }
                });
            }
            (Entry::Value(l), Op::Arc2 { plane, a, b: None, cursor }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, a))).unwrap_or(plane.u);
                self.op = Op::Arc2 { plane, a, b: Some(add(a, scale(dir, l.abs()))), cursor };
            }
            (Entry::Value(h), Op::Arc2 { plane, a, b: Some(b), cursor }) => {
                // the bulge, to the side of the chord the mouse is on
                let side = cursor.map(|c| bulge_toward(&plane, a, b, c).signum()).unwrap_or(1.0);
                self.draw_arc(model, sketch::arc_by_bulge(&plane, a, b, h.abs() * side, self.arc_segments))?;
            }
            (Entry::Value(r), Op::Pie { plane, center, start: None, cursor }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, center))).unwrap_or(plane.u);
                self.op = Op::Pie { plane, center, start: Some(add(center, scale(dir, r.abs()))), cursor };
            }
            (Entry::Value(l), Op::RotRect { plane, a, b: None, cursor }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, a))).unwrap_or(plane.u);
                self.op = Op::RotRect { plane, a, b: Some(add(a, scale(dir, l.abs()))), cursor };
            }
            (Entry::Value(h), Op::RotRect { plane, a, b: Some(b), cursor }) => {
                // the height goes to the side of the first edge the mouse is on
                let along = normalize(sub(b, a)).ok_or("the first side has no length")?;
                let mut side = cross(plane.normal, along);
                if let Some(c) = cursor {
                    if dot(sub(c, a), side) < 0.0 {
                        side = scale(side, -1.0);
                    }
                }
                self.commit(model, sketch::rotated_rectangle(&plane, a, b, add(a, scale(side, h.abs()))))?;
            }
            (Entry::Value(d), Op::Move { t, base, cursor, .. }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, base))).ok_or("move the mouse in the direction you want first")?;
                let v = scale(dir, d);
                self.transform(model, &t, |q| add(q, v))?;
            }
            (Entry::Value(d), Op::Tape { start, cursor }) => {
                let dir = cursor.and_then(|c| normalize(sub(c, start))).ok_or("move the mouse in the direction you want first")?;
                self.add_tape_guides(model, start, add(start, scale(dir, d)));
            }
            (Entry::Value(d), Op::Idle) if self.tool == Tool::PushPull && self.last_push.is_some() => {
                let (face, _, state) = self.last_push.expect("checked");
                if state != model.state() {
                    // something else was done (or undone) since: taking back the last step would take back that
                    self.last_push = None;
                    return Err("the model has changed since the last Push/Pull. Push or pull a face first".into());
                }
                if d == 0.0 {
                    return Err("type a distance other than 0".into());
                }
                // the selection as it is now, found again once the push is taken back and made again: its edges as the
                // undo leaves them known, which the new push then follows
                let mut keep = self.selected_ids(model);
                model.undo();
                keep.edges = model.edges_after(&keep.edges);
                if let Err(e) = self.push_keeping(model, face, d, &keep) {
                    // the refused distance leaves the push as it was (a failed edit leaves the redo step in place)
                    model.redo();
                    return Err(e);
                }
            }
            (_, op) => {
                self.op = op;
                return Err(format!("\"{text}\" doesn't work here"));
            }
        }
        Ok(())
    }

    /// A plain number typed while it means an angle in degrees (Rotate, Protractor, a pie's sweep) or a scale factor.
    /// None when the text is not that, so it is read as a length.
    fn type_number(&mut self, model: &mut Model, text: &str) -> Option<Result<(), String>> {
        let t = text.trim().trim_end_matches('°');
        let n: f64 = t.parse().ok().filter(|n: &f64| n.is_finite())?;
        let rad = n.to_radians();
        Some(match std::mem::replace(&mut self.op, Op::Idle) {
            Op::Rotate { t, plane, center, start: Some(_), .. } => {
                self.transform(model, &t, |q| rotate_about(q, center, plane.normal, rad))
            }
            Op::Protract { plane, center, start: Some(st), .. } => {
                self.add_protractor_guide(model, &plane, center, st, rad);
                Ok(())
            }
            Op::Pie { plane, center, start: Some(st), .. } if self.tool == Tool::Arc => {
                self.draw_arc(model, sketch::arc_from_center(&plane, center, st, rad, self.arc_segments))
            }
            Op::Pie { plane, center, start: Some(st), .. } => self.commit(model, sketch::pie(&plane, center, st, rad, self.arc_segments)),
            Op::Scale { t, anchor, axes, .. } if n != 0.0 => self.transform(model, &t, |q| scale_axes(q, anchor, n, axes)),
            Op::Scale { .. } => Err("the scale can't be 0".into()),
            op => {
                self.op = op;
                return None;
            }
        })
    }

    /// Offset: the face's outline copied `d` inside it, as lines (so the face gets an inner face and a ring around it).
    fn offset(&mut self, model: &mut Model, face: usize, ring: &[[f64; 3]], normal: [f64; 3], d: f64) -> Result<(), String> {
        self.op = Op::Idle;
        if d < 0.0 {
            // outward: a ring face round the face, its hole the face's outline
            let r = sketch::offset_ring(ring, normal, d).ok_or("that offset doesn't fit around this face")?;
            return model.offset_outward(face, &r).map(|_| ()).map_err(|e| e.to_string());
        }
        let r = sketch::offset_ring(ring, normal, d).ok_or("that's too far in for this face")?;
        self.commit(model, Some(r))
    }

    /// Draws an arc (open, as lines) into the model.
    fn draw_arc(&mut self, model: &mut Model, arc: Option<Vec<[f64; 3]>>) -> Result<(), String> {
        let arc = arc.ok_or("the arc has no size")?;
        model.add_polyline(&arc).map_err(|e| e.to_string())?;
        self.op = Op::Idle;
        Ok(())
    }

    /// Freehand: the button went down here.
    pub fn freehand_press(&mut self, c: &Cursor) {
        if self.tool == Tool::Freehand {
            if let Some(h) = c.hit {
                self.op = Op::Free { plane: Plane { origin: h.point, ..h.plane }, points: vec![h.point] };
            }
        }
    }

    /// Freehand: the button came up; the stroke goes into the model as lines.
    pub fn freehand_release(&mut self, model: &mut Model) -> Result<(), String> {
        let Op::Free { points, .. } = std::mem::replace(&mut self.op, Op::Idle) else { return Ok(()) };
        if points.len() < 2 {
            return Ok(());
        }
        model.add_polyline(&points).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn add_tape_guides(&mut self, model: &mut Model, start: [f64; 3], end: [f64; 3]) {
        if let Some(dir) = normalize(sub(end, start)) {
            model.edit_notes(|n| n.guides.extend([Guide::Line(start, dir), Guide::Point(end)]));
        }
        self.op = Op::Idle;
    }

    fn add_protractor_guide(&mut self, model: &mut Model, plane: &Plane, center: [f64; 3], start: [f64; 3], angle: f64) {
        if let Some(dir) = normalize(sub(start, center)) {
            let g = Guide::Line(center, rotate_about(dir, [0.0; 3], plane.normal, angle));
            model.edit_notes(|n| n.guides.push(g));
        }
        self.op = Op::Idle;
    }

    /// Mesh to draw instead of the model while push/pull, Move, Rotate or Scale is live. A push/pull the model refuses at the
    /// distance it is dragged to shows none, and leaves the reason in [`Tools::refusal`].
    pub fn preview_mesh(&mut self, model: &Model) -> Option<HalfEdgeMesh> {
        let moved = |verts: &[u32], f: &dyn Fn([f64; 3]) -> [f64; 3]| {
            let mut m = model.mesh().clone();
            for &v in verts {
                if let Some(p) = m.positions.get_mut(v as usize) {
                    *p = f(*p);
                }
            }
            Some(m)
        };
        match &mut self.op {
            Op::Push { face, distance, refused, .. } if *distance != 0.0 => {
                // the same edit as the commit, merge included
                match model.push_pull_preview(*face, *distance) {
                    Ok(m) => {
                        *refused = None;
                        Some(m)
                    }
                    Err(e) => {
                        *refused = Some(format!("Can't push or pull this far: {e}."));
                        None
                    }
                }
            }
            // Move with Ctrl: the faces stay, and a copy follows the mouse
            Op::Move { t, base, cursor: Some(c), .. } if self.copy && !t.faces.is_empty() => {
                let mesh = model.mesh().to_mesh();
                let (_, part) = mesh.extract(&t.faces);
                let mut both = mesh.clone();
                both.append(&part.transformed(&Xform::translation(sub(*c, *base))));
                HalfEdgeMesh::from_mesh(&both).ok()
            }
            Op::Move { t, base, cursor: Some(c), .. } if !t.verts.is_empty() && !self.copy => {
                let d = sub(*c, *base);
                moved(&t.verts, &|q| add(q, d))
            }
            Op::Rotate { t, plane, center, start: Some(_), angle } if *angle != 0.0 && !t.verts.is_empty() => {
                moved(&t.verts, &|q| rotate_about(q, *center, plane.normal, *angle))
            }
            Op::Scale { t, anchor, factor, axes, .. } if *factor != 1.0 && !t.verts.is_empty() => {
                moved(&t.verts, &|q| scale_axes(q, *anchor, *factor, *axes))
            }
            _ => None,
        }
    }

    /// Why the push/pull being dragged cannot be made where it is now (found by [`Tools::preview_mesh`]), for the status bar;
    /// None while it can, and once the drag is over.
    pub fn refusal(&self) -> Option<&str> {
        match &self.op {
            Op::Push { refused, .. } => refused.as_deref(),
            _ => None,
        }
    }

    /// Mouse moved ([`Tools::hover`]): whether the view must be built again for what the tool shows of the model. It must
    /// while a preview follows the mouse, and once when a push/pull is first refused (its last preview gives way to the
    /// model as it is). While it stays refused the view stays as it is; only the reason in the status bar changes.
    pub fn hover_preview(&mut self, model: &Model, c: &Cursor) -> bool {
        let was_refused = self.refusal().is_some();
        self.hover(c);
        let preview = self.preview_mesh(model).is_some() || self.preview_instances().is_some();
        preview || (!was_refused && self.refusal().is_some())
    }

    /// Guides to draw: the ones placed, plus the one Tape Measure or Protractor would place now.
    pub fn guide_preview(&self) -> Option<Guide> {
        match &self.op {
            Op::Protract { plane, center, start: Some(st), angle } => {
                normalize(sub(*st, *center)).map(|d| Guide::Line(*center, rotate_about(d, [0.0; 3], plane.normal, *angle)))
            }
            _ => None,
        }
    }

    /// Rubber-band lines drawn over the scene.
    pub fn preview_lines(&self) -> Vec<([f64; 3], [f64; 3], [f32; 4])> {
        let mut out = Vec::new();
        match &self.op {
            Op::Text { point, cursor: Some(c), .. } => out.push((*point, *c, RUBBER_BAND)),
            Op::Place3D { letters, at: Some(plane), .. } => {
                for ring in letters.iter().flatten() {
                    let r: Vec<[f64; 3]> = ring.iter().map(|p| plane.to_world(p[0], p[1])).collect();
                    ring_lines(&r, &mut out);
                }
            }
            Op::Axes { origin, red, cursor } => {
                let reach = cursor.map_or(1.0, |c| dist(*origin, c)).max(0.2);
                match (red, cursor) {
                    (None, Some(c)) => out.push((*origin, *c, AXIS_COLORS[0])),
                    (Some(r), c) => {
                        out.push((*origin, add(*origin, scale(*r, reach)), AXIS_COLORS[0]));
                        if let Some(c) = c {
                            let to = sub(*c, *origin);
                            if let Some(g) = normalize(sub(to, scale(*r, dot(to, *r)))) {
                                out.push((*origin, add(*origin, scale(g, reach)), AXIS_COLORS[1]));
                                out.push((*origin, add(*origin, scale(cross(*r, g), reach)), AXIS_COLORS[2]));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Op::Line { last, cursor: Some(c), axis, .. } => {
                out.push((*last, *c, axis.map_or(RUBBER_BAND, |a| AXIS_COLORS[a as usize])));
            }
            Op::Rect { plane, start, cursor: Some(c) } => {
                if let Some(r) = sketch::rectangle(plane, *start, *c) {
                    ring_lines(&r, &mut out);
                }
            }
            Op::Round { plane, center, cursor: Some(c) } => {
                out.push((*center, *c, RUBBER_BAND));
                if let Some(r) = sketch::regular_polygon(plane, *center, *c, self.sides()) {
                    ring_lines(&r, &mut out);
                }
            }
            Op::Push { base, normal, distance, .. } => {
                out.push((*base, add(*base, scale(*normal, *distance)), PUSH_GUIDE));
            }
            Op::RotRect { plane, a, b, cursor: Some(c) } => match b {
                None => out.push((*a, *c, RUBBER_BAND)),
                Some(b) => {
                    out.push((*a, *b, RUBBER_BAND));
                    if let Some(r) = sketch::rotated_rectangle(plane, *a, *b, *c) {
                        ring_lines(&r, &mut out);
                    }
                }
            },
            Op::Arc2 { plane, a, b, cursor: Some(c) } => match b {
                None => out.push((*a, *c, RUBBER_BAND)),
                Some(b) => {
                    if let Some(arc) = sketch::arc_by_bulge(plane, *a, *b, bulge_toward(plane, *a, *b, *c), self.arc_segments) {
                        chain_lines(&arc, &mut out);
                    }
                }
            },
            Op::Arc3 { plane, a, m, cursor: Some(c) } => match m {
                None => out.push((*a, *c, RUBBER_BAND)),
                Some(m) => match sketch::arc_three_points(plane, *a, *m, *c, self.arc_segments) {
                    Some(arc) => chain_lines(&arc, &mut out),
                    None => out.push((*a, *c, RUBBER_BAND)),
                },
            },
            Op::Free { points, .. } => chain_lines(points, &mut out),
            Op::Dim { a, b, cursor: Some(c) } => match b {
                None => out.push((*a, *c, PUSH_GUIDE)),
                Some(b) => out.extend(dim_lines(*a, *b, dim_offset(*a, *b, *c), PUSH_GUIDE)),
            },
            Op::Scratch { start, cursor: Some(c) } => {
                let z = start[2];
                let r = [*start, [c[0], start[1], z], [c[0], c[1], z], [start[0], c[1], z]];
                ring_lines(&r, &mut out);
            }
            Op::Smoove { center, height } => {
                let r: Vec<[f64; 3]> = (0..48)
                    .map(|k| {
                        let t = std::f64::consts::TAU * k as f64 / 48.0;
                        [center[0] + self.smoove_radius * t.cos(), center[1] + self.smoove_radius * t.sin(), center[2]]
                    })
                    .collect();
                ring_lines(&r, &mut out);
                out.push((*center, add(*center, [0.0, 0.0, *height]), PUSH_GUIDE));
            }
            Op::Offset { ring, normal, d, .. } => {
                if let Some(r) = sketch::offset_ring(ring, *normal, *d) {
                    ring_lines(&r, &mut out);
                }
            }
            Op::Pie { plane, center, start: Some(st), cursor: Some(c) } if self.tool == Tool::Arc => {
                out.push((*center, *st, PUSH_GUIDE));
                let sweep = sketch::angle_between(plane, *center, *st, *c).map(snap_angle).unwrap_or(0.0);
                if let Some(arc) = sketch::arc_from_center(plane, *center, *st, sweep, self.arc_segments) {
                    chain_lines(&arc, &mut out);
                }
            }
            Op::Pie { plane, center, start, cursor: Some(c) } => match start {
                None => out.push((*center, *c, RUBBER_BAND)),
                Some(st) => {
                    let sweep = sketch::angle_between(plane, *center, *st, *c).map(snap_angle).unwrap_or(0.0);
                    match sketch::pie(plane, *center, *st, sweep, self.arc_segments) {
                        Some(r) => ring_lines(&r, &mut out),
                        None => out.push((*center, *st, RUBBER_BAND)),
                    }
                }
            },
            Op::Move { base, cursor: Some(c), axis, .. } => {
                out.push((*base, *c, axis.map_or(PUSH_GUIDE, |a| AXIS_COLORS[a as usize])));
            }
            Op::Tape { start, cursor: Some(c) } => out.push((*start, *c, PUSH_GUIDE)),
            Op::Rotate { plane, center, start, angle, .. } | Op::Protract { plane, center, start, angle } => {
                // the protractor: a circle in the plane, the start direction and the turned one
                let r = start.map(|s| dist(s, *center)).unwrap_or(0.25).max(0.05);
                let ring: Vec<[f64; 3]> = (0..36)
                    .map(|i| {
                        let a = std::f64::consts::TAU * i as f64 / 36.0;
                        add(*center, add(scale(plane.u, r * a.cos()), scale(plane.v, r * a.sin())))
                    })
                    .collect();
                for i in 0..ring.len() {
                    out.push((ring[i], ring[(i + 1) % ring.len()], PROTRACTOR));
                }
                if let Some(st) = start {
                    out.push((*center, *st, RUBBER_BAND));
                    if let Some(d) = normalize(sub(*st, *center)) {
                        out.push((*center, add(*center, scale(rotate_about(d, [0.0; 3], plane.normal, *angle), r)), PUSH_GUIDE));
                    }
                }
            }
            Op::Scale { anchor, start, factor, .. } => {
                out.push((*anchor, add(*anchor, scale(sub(*start, *anchor), *factor)), PUSH_GUIDE));
            }
            _ => {}
        }
        out
    }

    /// SketchUp-style hint for the status bar.
    pub fn status(&self) -> &'static str {
        match self.held_text {
            Some(HeldText { carried: true, .. }) => return "Click where the text should go. Press Esc to put it back.",
            Some(_) => return "Let go where the text should go. Press Esc to put it back.",
            None => {}
        }
        match (self.tool, &self.op) {
            (Tool::Select, _) => "Click or drag to select (right to left also takes what the box touches). Ctrl adds, Shift toggles, and a triple-click takes everything connected. Double-click a group to edit it.",
            (Tool::RotatedRectangle, Op::Idle) => "Click the first corner.",
            (Tool::RotatedRectangle, Op::RotRect { b: None, .. }) => "Click the second corner, or type a length. This side can point in any direction.",
            (Tool::RotatedRectangle, _) => "Click to set the height, or type it.",
            (Tool::Pie | Tool::Arc, Op::Idle) => "Click the center. To set the segments, type a number followed by s.",
            (Tool::Arc, Op::Pie { start: None, .. }) => "Click where the arc starts, or type a radius.",
            (Tool::Arc, _) => "Click where the arc ends, or type an angle in degrees.",
            (Tool::TwoPointArc, Op::Idle) => "Click the start point. To set the segments, type a number followed by s.",
            (Tool::TwoPointArc, Op::Arc2 { b: None, .. }) => "Click the end point, or type the length.",
            (Tool::TwoPointArc, _) => "Move to bend the arc and click, or type the bulge.",
            (Tool::ThreePointArc, Op::Idle) => "Click the start point.",
            (Tool::ThreePointArc, Op::Arc3 { m: None, .. }) => "Click a point on the arc.",
            (Tool::ThreePointArc, _) => "Click the end point.",
            (Tool::Freehand, _) => "Hold the mouse button and draw.",
            (Tool::Offset, Op::Idle) => "Click a face to offset its edges.",
            (Tool::FollowMe, Op::Idle) => "Click the face to sweep along the path. Draw the path with lines first.",
            (Tool::FollowMe, _) => "Click a line of the path. The face follows all the lines connected to it.",
            (Tool::Dimensions, Op::Idle) => "Click the first point to measure. It snaps to endpoints.",
            (Tool::Dimensions, Op::Dim { b: None, .. }) => "Click the second point.",
            (Tool::Dimensions, _) => "Click where the dimension line should go.",
            (Tool::SectionPlane, _) => "Click a face to cut away everything in front of it. To move the plane in, type a distance.",
            (Tool::PaintBucket, _) => {
                "Click a face, group, or component to paint it, or click the selection to paint all of it. A group's paint shows on \
                 its unpainted faces. Alt+click copies the color under the mouse."
            }
            (Tool::Offset, _) => "Move to set the distance and click, or type it.",
            (Tool::Pie, Op::Pie { start: None, .. }) => "Click where the arc starts, or type a radius.",
            (Tool::Pie, _) => "Click where the arc ends, or type an angle in degrees.",
            (Tool::Move, Op::Idle) => "Click a point to move the selection, or the face under the mouse, from there. You can also drag or click text.",
            (Tool::Move, _) if self.copy => "Click where the copy should go, or type a distance. Then type x5 for five copies in a row, or /5 to divide the distance.",
            (Tool::Move, _) => "Click the point to move to, or type a distance. It locks to an axis when you're close. Ctrl makes a copy.",
            (Tool::Rotate, Op::Idle) => "Click the center of rotation. This turns the selection, or the face under the mouse.",
            (Tool::Rotate, Op::Rotate { start: None, .. }) => "Click a point to turn from.",
            (Tool::Rotate, _) => "Move to the angle and click, or type degrees. It snaps every 15 degrees.",
            (Tool::Scale, Op::Idle) => "Click a corner, or the middle of an edge or face. It scales from the opposite side.",
            (Tool::Scale, _) => "Move to scale and click, or type a factor (2 doubles the size) or a length.",
            (Tool::Mirror, _) if !self.has_selection() => "Click what you want to mirror.",
            (Tool::Mirror, _) => {
                "Click a face to mirror across it, or press the Right, Left, or Up arrow key for the red, green, or blue plane through the middle of the selection. Ctrl makes a copy."
            }
            (Tool::TapeMeasure, Op::Idle) => "Click a point to measure from.",
            (Tool::TapeMeasure, _) => "Click the point to measure to, or type a length. This adds a guide line and a guide point.",
            (Tool::Protractor, Op::Idle) => "Click the center of the angle.",
            (Tool::Protractor, Op::Protract { start: None, .. }) => "Click a point to measure the angle from.",
            (Tool::Protractor, _) => "Move to the angle and click, or type degrees. This adds a guide line.",
            (Tool::ZoomWindow, _) => "Drag a box around what you want to zoom in on.",
            (Tool::Text, Op::Idle) => {
                "Click what the text should point at (a face shows its area, a corner its position), or click empty space for text that stays on the screen."
            }
            (Tool::Text, _) => "Click where the text should go, then type it. Enter starts a new line. To finish, click somewhere else or press Ctrl+Enter.",
            (Tool::Axes, Op::Idle) => "Click the new origin of the drawing axes. To put them back, use Tools > Reset Axes.",
            (Tool::Axes, Op::Axes { red: None, .. }) => "Click the direction of the red axis.",
            (Tool::Axes, _) => "Click the direction of the green axis. The blue axis follows.",
            (Tool::Text3D, Op::Idle) => "Type the text in the 3D Text window, then click Place.",
            (Tool::SandboxScratch, Op::Idle) => "Click the first corner of the ground. To set the grid spacing, type a number first.",
            (Tool::SandboxScratch, _) => "Click the opposite corner. This makes a flat grid as a group, which you can shape with Smoove.",
            (Tool::Smoove, Op::Idle) => "Click where to raise or lower the ground. To set the radius, type a number first.",
            (Tool::Smoove, _) => "Move up or down and click, or type the height.",
            (Tool::Stamp, _) => "Click the object to stamp with, then the ground below it.",
            (Tool::Drape, _) => "Click the object whose edges you want on the ground, then the ground.",
            (Tool::FlipEdge, _) => "Click an edge between two triangles of the ground to turn it the other way.",
            (Tool::Interact, _) => "Click a dynamic component to run its onClick actions. You can set them in Component Attributes.",
            (Tool::Flange, _) => "Click an edge of a sheet-metal part to add a flange. Set its height, angle, and position in the Sheet Metal panel.",
            (Tool::SheetConvert, _) => "Click the face of a solid group that stays in place, then each edge that should bend. Then click Convert in the Sheet Metal panel.",
            (Tool::Hole, _) => "Click a flat face of a sheet-metal part to center a hole or cutout there. Set its shape and size on the 3D tab of the Sheet Metal panel.",
            (Tool::Fold, _) => "Click two points on a face of a sheet-metal part to fold along that line. The smaller side moves. Choose fold or jog, and its size, on the 3D tab of the Sheet Metal panel.",
            (Tool::Chamfer, _) => "Click the edges of a solid to cut, then type the distance across the faces and press Enter. Click an edge again to deselect it. If edges meet at a corner, choose them together.",
            (Tool::Fillet, _) => "Click the edges of a solid to round, then type the radius and press Enter. Click an edge again to deselect it. To set the segments, type a number followed by s. If edges meet at a corner, choose them together.",
            (Tool::Trim, _) => "Click the part of a line or edge to remove. It's removed up to the nearest crossing on each side, or to the end of the line. Faces that need the edge are erased too.",
            (Tool::Extend, _) => "Click a line or edge near the end you want to extend. It runs to the next line or edge, splits any face it crosses, and closes a face it completes.",
            (Tool::Stress, _) => "Click a solid group or component to test, then the faces that hold it (supports) and the faces that get pushed (loads). Then click Run in the Stress Test panel.",
            // with several groups selected, a click takes them all, or is refused by the tools that take two
            (t, _) if t.solid().is_some_and(|k| k.takes_many()) && self.instances.len() >= 2 => match t {
                Tool::OuterShell => "Click one of the selected solids to make one group from their outer shell. Click another solid to include it too.",
                Tool::SolidIntersect => "Click one of the selected solids to keep only what they all share. Click another solid to include it too.",
                _ => "Click one of the selected solids to join them into one group. Click another solid to include it too.",
            },
            (t, _) if t.solid().is_some() && self.too_many_for_two() => {
                "This tool works on two solids at a time. Press Esc, then click the two solids."
            }
            (t, _) if t.solid().is_some() && self.solid_first.is_none() => match t {
                Tool::SolidSubtract => "Click the solid to subtract, then the solid to subtract it from. The first one is removed.",
                Tool::SolidTrim => "Click the solid to trim with, then the solid to trim. The first one stays.",
                Tool::OuterShell => {
                    "Click two solid groups or components to make one group from their outer shell. For more than two, select several first, then click one."
                }
                Tool::SolidUnion => {
                    "Click two solid groups or components to join them into one group. For more than two, select several first, then click one."
                }
                Tool::SolidIntersect => {
                    "Click two solid groups or components to keep only what they share. For more than two, select several first, then click one."
                }
                _ => "Click a solid group or component, then another.",
            },
            (Tool::OuterShell | Tool::SolidIntersect | Tool::SolidUnion | Tool::SolidSubtract | Tool::SolidTrim | Tool::SolidSplit, _) => {
                "Now click the second solid."
            }
            (Tool::Text3D, _) => "Click a face or the ground to place the text. It becomes a group.",
            (Tool::PositionCamera, _) => "Click where you want to stand. Your eye level is 1.68 m above that point.",
            (Tool::LookAround, _) => "Drag to look around from where you are.",
            (Tool::Walk, _) => "Drag up or down to walk, and left or right to turn. You can also use the arrow keys.",
            (Tool::Line, Op::Idle) => "Click the start point.",
            (Tool::Line, _) => "Click the end point, or type a length. A closed outline becomes a face. Press Esc to stop and keep what you've drawn.",
            (Tool::Rectangle, Op::Idle) => "Click the first corner.",
            (Tool::Rectangle, _) => "Click the opposite corner, or type width,height.",
            (Tool::Circle, Op::Idle) => "Click the center. To set the segments, type a number followed by s.",
            (Tool::Polygon, Op::Idle) => "Click the center. To set the sides, type a number followed by s.",
            (Tool::Circle | Tool::Polygon, _) => "Click to set the radius, or type it.",
            (Tool::PushPull, Op::Idle) => "Click a face to push or pull.",
            (Tool::PushPull, _) => "Move to set the distance and click, or type it.",
            (Tool::Eraser, _) => "Click an edge, line, or group to erase it. To erase a face, right-click it.",
            (Tool::Orbit, _) => "Drag to orbit.",
            (Tool::Pan, _) => "Drag to pan.",
            (Tool::Zoom, _) => "Drag up or down to zoom.",
        }
    }

    /// Label and current value for the Measurements box.
    pub fn measurement(&self) -> (&'static str, String) {
        match &self.op {
            Op::Line { last, cursor: Some(c), .. } => ("Length", fmt(dist(*last, *c), self.units)),
            Op::Line { .. } => ("Length", String::new()),
            Op::Rect { plane, start, cursor: Some(c) } => {
                let (a, b) = (plane.to_local(*start), plane.to_local(*c));
                ("Dimensions", format!("{}, {}", fmt((b[0] - a[0]).abs(), self.units), fmt((b[1] - a[1]).abs(), self.units)))
            }
            Op::Rect { .. } => ("Dimensions", String::new()),
            Op::Round { center, cursor, .. } => ("Radius", cursor.map(|c| fmt(dist(*center, c), self.units)).unwrap_or_default()),
            Op::Push { distance, .. } => ("Distance", fmt(*distance, self.units)),
            Op::RotRect { a, b: None, cursor, .. } => ("Length", cursor.map(|c| fmt(dist(*a, c), self.units)).unwrap_or_default()),
            Op::RotRect { plane, a, b: Some(b), cursor } => (
                "Height",
                cursor
                    .and_then(|c| normalize(sub(*b, *a)).map(|d| dot(sub(c, *a), cross(plane.normal, d)).abs()))
                    .map(|h| fmt(h, self.units))
                    .unwrap_or_default(),
            ),
            Op::Arc2 { a, b: None, cursor, .. } => ("Length", cursor.map(|c| fmt(dist(*a, c), self.units)).unwrap_or_default()),
            Op::Arc2 { plane, a, b: Some(b), cursor } => {
                ("Bulge", cursor.map(|c| fmt(bulge_toward(plane, *a, *b, c).abs(), self.units)).unwrap_or_default())
            }
            Op::Arc3 { .. } | Op::Free { .. } | Op::Follow { .. } | Op::Text { .. } | Op::Axes { .. } | Op::Place3D { .. } => {
                ("Measurements", String::new())
            }
            Op::Scratch { .. } => ("Grid spacing", fmt(self.grid_spacing, self.units)),
            Op::Smoove { height, .. } => ("Height", fmt(*height, self.units)),
            Op::Dim { a, b, cursor } => ("Length", b.or(*cursor).map(|b| fmt(dist(*a, b), self.units)).unwrap_or_default()),
            Op::Offset { d, .. } => ("Distance", fmt(d.abs(), self.units)),
            Op::Pie { center, start: None, cursor, .. } => {
                ("Radius", cursor.map(|c| fmt(dist(*center, c), self.units)).unwrap_or_default())
            }
            Op::Pie { plane, center, start: Some(st), cursor } => (
                "Angle",
                cursor
                    .and_then(|c| sketch::angle_between(plane, *center, *st, c))
                    .map(|a| format!("{:.1}°", snap_angle(a).to_degrees()))
                    .unwrap_or_default(),
            ),
            Op::Move { base, cursor, .. } => ("Length", cursor.map(|c| fmt(dist(*base, c), self.units)).unwrap_or_default()),
            Op::Tape { start, cursor } => ("Length", cursor.map(|c| fmt(dist(*start, c), self.units)).unwrap_or_default()),
            Op::Rotate { angle, .. } | Op::Protract { angle, .. } => ("Angle", format!("{:.1}°", angle.to_degrees())),
            Op::Scale { factor, .. } => ("Scale", format!("{factor:.3}")),
            Op::Idle => match self.tool {
                Tool::Circle => ("Segments", self.circle_segments.to_string()),
                Tool::Polygon => ("Sides", self.polygon_sides.to_string()),
                Tool::Pie | Tool::Arc | Tool::TwoPointArc | Tool::ThreePointArc => ("Segments", self.arc_segments.to_string()),
                Tool::PushPull => ("Distance", self.last_push.map(|(_, d, _)| fmt(d, self.units)).unwrap_or_default()),
                Tool::Chamfer => ("Distance", String::new()),
                Tool::Fillet => ("Radius", String::new()),
                _ => ("Measurements", String::new()),
            },
        }
    }

    /// What new text says before it is typed over, as in SketchUp: a group's name, a corner's position, a face's area.
    fn default_text(&self, model: &Model, h: &Hit) -> String {
        if let Some(def) = h.instance.and_then(|i| model.instances().get(i)).and_then(|i| model.definition(i.def)) {
            return def.name.clone();
        }
        if matches!(h.snap, Snap::Endpoint | Snap::Origin | Snap::Midpoint) {
            let p = h.point;
            return format!("({}, {}, {})", fmt(p[0], self.units), fmt(p[1], self.units), fmt(p[2], self.units));
        }
        if let Some(f) = h.face.filter(|&f| f < model.mesh().face_count()) {
            let mesh = model.mesh();
            let ring: Vec<[f64; 3]> = mesh.face_vertices(f).iter().map(|&v| mesh.positions[v as usize]).collect();
            return units::format_area(polygon_area(&ring), self.units);
        }
        "Enter text".into()
    }

    fn sides(&self) -> u32 {
        if self.tool == Tool::Circle {
            self.circle_segments
        } else {
            self.polygon_sides
        }
    }

    /// Draws the line from `last` to `p` into the model and goes on from `p`; when it closes a face the chain ends, as
    /// in SketchUp.
    fn add_line_point(&mut self, model: &mut Model, plane: Plane, last: [f64; 3], p: [f64; 3]) -> Result<(), String> {
        if dist(last, p) <= 1e-6 * (1.0 + len(p)) {
            self.op = Op::Line { plane, last, cursor: None, axis: None };
            return Ok(());
        }
        match model.add_line(last, p) {
            Ok(Some(_)) => self.op = Op::Idle,
            Ok(None) => self.op = Op::Line { plane, last: p, cursor: None, axis: None },
            Err(e) => {
                self.op = Op::Line { plane, last, cursor: None, axis: None };
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    fn commit(&mut self, model: &mut Model, outline: Option<Vec<[f64; 3]>>) -> Result<(), String> {
        let outline = outline.ok_or("the shape has no area")?;
        // drawn as lines, so a shape on a face splits it or cuts a hole in it, as in SketchUp
        model.add_outline(&outline).map_err(|e| e.to_string())?;
        self.model_changed();
        Ok(())
    }

    fn push(&mut self, model: &mut Model, face: usize, distance: f64) -> Result<(), String> {
        let keep = self.selected_ids(model);
        self.push_keeping(model, face, distance, &keep)
    }

    /// [`Tools::push`], what `keep` names staying selected.
    fn push_keeping(&mut self, model: &mut Model, face: usize, distance: f64, keep: &SelectionIds) -> Result<(), String> {
        if distance == 0.0 {
            return Ok(());
        }
        model.push_pull(face, distance).map_err(|e| e.to_string())?;
        self.model_changed();
        self.reselect(model, keep);
        self.last_push = Some((face, distance, model.state()));
        Ok(())
    }
}

/// The cursor on a workplane: a snap that lies on it, else the ray's crossing.
fn on_plane(plane: &Plane, c: &Cursor) -> Option<([f64; 3], Snap)> {
    if let Some(h) = c.hit {
        let off = dot(sub(h.point, plane.origin), plane.normal).abs();
        if matches!(h.snap, Snap::Endpoint | Snap::Midpoint) && off <= 1e-4 * (1.0 + len(h.point)) {
            return Some((h.point, h.snap));
        }
    }
    plane.intersect_ray(c.origin, c.dir).map(|p| (p, Snap::InPlane))
}

/// Locks `p` onto the plane axis through `from` when within about 3 degrees of it.
fn axis_lock(plane: &Plane, from: [f64; 3], p: [f64; 3], axes: &[[f64; 3]; 3]) -> ([f64; 3], Option<u8>) {
    let tol = 3f64.to_radians().tan();
    let d = sub(p, from);
    for axis in [plane.u, plane.v] {
        let along = dot(d, axis);
        let across = len(sub(d, scale(axis, along)));
        if along.abs() > 1e-9 && across <= tol * along.abs() {
            let world = (0..3).find(|&i| dot(axis, axes[i]).abs() > 0.999).map_or(3, |i| i as u8);
            return (add(from, scale(axis, along)), Some(world));
        }
    }
    (p, None)
}

/// Rounds an angle to a multiple of 15 degrees when within 2 degrees of it, as the protractor does in SketchUp.
fn snap_angle(a: f64) -> f64 {
    let step = 15f64.to_radians();
    let near = (a / step).round() * step;
    if (a - near).abs() <= 2f64.to_radians() {
        near
    } else {
        a
    }
}

/// `p` turned `angle` radians about the line through `center` along unit `axis` (right-handed).
fn rotate_about(p: [f64; 3], center: [f64; 3], axis: [f64; 3], angle: f64) -> [f64; 3] {
    let v = sub(p, center);
    let (s, c) = angle.sin_cos();
    // Rodrigues: v cos + (k x v) sin + k (k . v)(1 - cos)
    let r = add(add(scale(v, c), scale(cross(axis, v), s)), scale(axis, dot(axis, v) * (1.0 - c)));
    add(center, r)
}

/// Scales `p` about `anchor` by `factor` along the world axes in `axes` only.
fn scale_axes(p: [f64; 3], anchor: [f64; 3], factor: f64, axes: [bool; 3]) -> [f64; 3] {
    std::array::from_fn(|i| if axes[i] { anchor[i] + (p[i] - anchor[i]) * factor } else { p[i] })
}

/// Which world axes a Scale grip at `grip` scales: those along which it is near an end of the bounding box (in its outer
/// quarter either side); along an axis where it is near the middle, or where the box has no size, it does not.
fn grip_axes(pts: &[[f64; 3]], grip: [f64; 3]) -> [bool; 3] {
    let lo = pts.iter().fold([f64::MAX; 3], |m, p| std::array::from_fn(|i| m[i].min(p[i])));
    let hi = pts.iter().fold([f64::MIN; 3], |m, p| std::array::from_fn(|i| m[i].max(p[i])));
    std::array::from_fn(|i| {
        let size = hi[i] - lo[i];
        if size <= 1e-12 {
            return false;
        }
        let at = (grip[i] - lo[i]) / size;
        !(0.25..=0.75).contains(&at)
    })
}

/// The corner of the vertices' bounding box opposite `grip`: on each axis, the far side from it (or the grip's own
/// coordinate when the box has no size that way, so a flat shape scales in its plane).
fn opposite_corner(pts: &[[f64; 3]], grip: [f64; 3]) -> [f64; 3] {
    let mut out = grip;
    for i in 0..3 {
        let lo = pts.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min);
        let hi = pts.iter().map(|p| p[i]).fold(f64::NEG_INFINITY, f64::max);
        if hi - lo > 1e-6 {
            out[i] = if (grip[i] - lo).abs() < (grip[i] - hi).abs() { hi } else { lo };
        }
    }
    out
}

/// The points of what is transformed: its vertices, and the corners of its groups as they stand in the model.
fn target_points(model: &Model, t: &Target) -> Vec<[f64; 3]> {
    let mut pts: Vec<[f64; 3]> = t.verts.iter().filter_map(|&v| model.mesh().positions.get(v as usize).copied()).collect();
    let (inside, _) = if t.inst.is_empty() { (Vec::new(), daedalus_core::Mesh::new()) } else { model.parts() };
    for (i, m) in inside {
        if t.inst.contains(&i) {
            pts.extend(m.positions);
        }
    }
    pts
}

/// The paint that shows where the mouse is, as it is drawn (`Some(None)`: the default material), or None when it is over
/// no face. On the geometry being edited, the face's own, else the paint round the open group (`Model::open_paint`); on a
/// group or component that is not open, that of the face inside it the mouse ray meets first (a hidden one too when
/// `show_hidden`: View > Hidden Geometry draws it, and a click on it is on the group): its own, else the paint of the
/// nearest painted group round it, a Dynamic Component's Material before any (`Piece::paint`).
fn paint_shown(model: &mut Model, c: &Cursor, show_hidden: bool) -> Option<Option<daedalus_core::Paint>> {
    let hit = c.hit?;
    if let Some(f) = hit.face {
        return Some(model.mesh().colors.get(f).copied().flatten().or(model.open_paint()));
    }
    let i = hit.instance?;
    model.with_part_pieces(|inside, _| {
        let (_, pieces) = inside.iter().find(|(k, _)| *k == i)?;
        let mut nearest: Option<(f64, Option<daedalus_core::Paint>)> = None;
        for p in pieces {
            // the ray in the piece's own coordinates: an affine map keeps how far along the ray each point is
            let Some(back) = p.xf.inverse() else { continue };
            let origin = back.apply(c.origin);
            let dir = sub(back.apply(add(c.origin, c.dir)), origin);
            if let Some((f, t)) = p.mesh.pick_triangles(&p.mesh.face_triangles_with(show_hidden), origin, dir) {
                if nearest.is_none_or(|(near, _)| t < near) {
                    nearest = Some((t, p.mesh.color_of(f).or(p.paint)));
                }
            }
        }
        nearest.map(|(_, paint)| paint)
    })
}

/// Every face joined to `face` through shared vertices.
fn connected_faces(mesh: &HalfEdgeMesh, face: usize) -> Vec<usize> {
    let n = mesh.face_count();
    if face >= n || mesh.face_off(face) {
        return Vec::new();
    }
    let verts: Vec<Vec<u32>> = (0..n).map(|f| mesh.face_vertices(f)).collect();
    let mut by_vertex: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    for (f, vs) in verts.iter().enumerate() {
        for &v in vs {
            by_vertex.entry(v).or_default().push(f);
        }
    }
    let mut seen = vec![false; n];
    let mut stack = vec![face];
    seen[face] = true;
    // a face on a layer that is off is not there to pick, nor to reach others through
    while let Some(f) = stack.pop() {
        for v in &verts[f] {
            for &g in &by_vertex[v] {
                if !seen[g] && !mesh.face_off(g) {
                    seen[g] = true;
                    stack.push(g);
                }
            }
        }
    }
    (0..n).filter(|&f| seen[f]).collect()
}

/// Locks the mouse onto the red, green or blue axis through `from` when the ray passes close to it (within about 1.5
/// degrees as seen from the eye): the point on the axis, and which axis.
fn ray_axis_lock(from: [f64; 3], c: &Cursor, axes: &[[f64; 3]; 3]) -> Option<([f64; 3], u8)> {
    let tol = 1.5f64.to_radians().tan();
    let mut best: Option<([f64; 3], u8, f64)> = None;
    for (i, &axis) in axes.iter().enumerate() {
        let Some(t) = closest_on_line(from, axis, c.origin, c.dir) else { continue };
        let p = add(from, scale(axis, t));
        let along = dot(sub(p, c.origin), c.dir);
        if along <= 0.0 || t.abs() < 1e-6 {
            continue;
        }
        let gap = len(sub(sub(p, c.origin), scale(c.dir, along)));
        let ratio = gap / along;
        if ratio <= tol && best.is_none_or(|b| ratio < b.2) {
            best = Some((p, i as u8, ratio));
        }
    }
    best.map(|(p, a, _)| (p, a))
}

/// Parameter along the line `base + s * dir_line` closest to the ray.
fn closest_on_line(base: [f64; 3], dir_line: [f64; 3], origin: [f64; 3], dir: [f64; 3]) -> Option<f64> {
    let w0 = sub(base, origin);
    let b = dot(dir_line, dir);
    let denom = 1.0 - b * b;
    if denom.abs() < 1e-6 {
        return None;
    }
    Some((b * dot(dir, w0) - dot(dir_line, w0)) / denom)
}

/// Follow Me's path: the chain of loose lines through line `line` (as far as it runs without branching), as points in
/// order starting from the end nearest `near` (the profile), and whether it closes on itself.
fn path_through(lines: &[[u32; 2]], positions: &[[f64; 3]], line: usize, near: [f64; 3]) -> Option<(Vec<[f64; 3]>, bool)> {
    let &[a, b] = lines.get(line)?;
    let mut by_vertex: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    for (i, &[x, y]) in lines.iter().enumerate() {
        by_vertex.entry(x).or_default().push(i);
        by_vertex.entry(y).or_default().push(i);
    }
    // from `start` (an end of the clicked line), on along the chain while it does not branch; `back` is the clicked
    // line's other end: reaching it means the chain closes
    let walk = |start: u32, back: u32| -> (Vec<u32>, bool) {
        let (mut v, mut l, mut out) = (start, line, vec![]);
        loop {
            let others: Vec<usize> = by_vertex[&v].iter().copied().filter(|&o| o != l).collect();
            if others.len() != 1 || out.len() > lines.len() {
                return (out, false);
            }
            l = others[0];
            let [x, y] = lines[l];
            let next = if x == v { y } else { x };
            if next == back {
                return (out, true);
            }
            out.push(next);
            v = next;
        }
    };
    let (ahead, closed) = walk(b, a);
    if closed {
        let mut pts: Vec<[f64; 3]> = [a, b].iter().chain(ahead.iter()).map(|&v| positions[v as usize]).collect();
        // start at the corner nearest the profile
        let start = (0..pts.len()).min_by(|&i, &j| dist(pts[i], near).total_cmp(&dist(pts[j], near)))?;
        pts.rotate_left(start);
        return Some((pts, true));
    }
    let (behind, _) = walk(a, b);
    let mut chain: Vec<u32> = behind.into_iter().rev().collect();
    chain.push(a);
    chain.push(b);
    chain.extend(ahead);
    let mut pts: Vec<[f64; 3]> = chain.iter().map(|&v| positions[v as usize]).collect();
    if dist(*pts.last()?, near) < dist(pts[0], near) {
        pts.reverse();
    }
    Some((pts, false))
}

/// Where a dimension's line sits: the part of `p - a` square to the measured line `a`-`b`.
fn dim_offset(a: [f64; 3], b: [f64; 3], p: [f64; 3]) -> [f64; 3] {
    let v = sub(p, a);
    match normalize(sub(b, a)) {
        Some(d) => sub(v, scale(d, dot(v, d))),
        None => v,
    }
}

/// A dimension's lines: one out from each point, and the dimension line between them with small ticks at its ends.
fn dim_lines(a: [f64; 3], b: [f64; 3], off: [f64; 3], color: [f32; 4]) -> Vec<([f64; 3], [f64; 3], [f32; 4])> {
    let (a2, b2) = (add(a, off), add(b, off));
    let mut out = vec![(a, a2, color), (b, b2, color), (a2, b2, color)];
    if let (Some(d), Some(o)) = (normalize(sub(b, a)), normalize(off)) {
        let tick = dist(a, b) * 0.03;
        for p in [a2, b2] {
            out.push((sub(p, scale(add(d, o), tick)), add(p, scale(add(d, o), tick)), color));
        }
    }
    out
}

/// How far `p` lies inside the outline `ring` (in its plane): the distance to the nearest side, negative outside.
fn inside_distance(ring: &[[f64; 3]], normal: [f64; 3], p: [f64; 3]) -> f64 {
    let Some(plane) = Plane::from_point_normal(ring[0], normal) else { return 0.0 };
    let pts: Vec<[f64; 2]> = ring.iter().map(|&q| plane.to_local(q)).collect();
    let q = plane.to_local(p);
    let n = pts.len();
    let mut nearest = f64::INFINITY;
    let mut inside = false;
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 0.0 { (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
        nearest = nearest.min((q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy));
        if (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * dx {
            inside = !inside;
        }
    }
    if inside {
        nearest
    } else {
        -nearest
    }
}

/// The area of a flat polygon.
fn polygon_area(ring: &[[f64; 3]]) -> f64 {
    let mut n = [0.0f64; 3];
    for i in 0..ring.len() {
        n = add(n, cross(ring[i], ring[(i + 1) % ring.len()]));
    }
    len(n) / 2.0
}

fn chain_lines(r: &[[f64; 3]], out: &mut Vec<([f64; 3], [f64; 3], [f32; 4])>) {
    for w in r.windows(2) {
        out.push((w[0], w[1], RUBBER_BAND));
    }
}

/// The bulge of a 2 Point Arc from `a` to `b` toward `p`: how far `p` is from the chord, positive on its left.
fn bulge_toward(plane: &Plane, a: [f64; 3], b: [f64; 3], p: [f64; 3]) -> f64 {
    let (la, lb, lp) = (plane.to_local(a), plane.to_local(b), plane.to_local(p));
    let (dx, dy) = (lb[0] - la[0], lb[1] - la[1]);
    let l = dx.hypot(dy);
    if l < 1e-9 {
        return 0.0;
    }
    ((lp[0] - la[0]) * -dy + (lp[1] - la[1]) * dx) / l
}

fn ring_lines(r: &[[f64; 3]], out: &mut Vec<([f64; 3], [f64; 3], [f32; 4])>) {
    for i in 0..r.len() {
        out.push((r[i], r[(i + 1) % r.len()], RUBBER_BAND));
    }
}

fn fmt(v: f64, u: Units) -> String {
    units::format(v, u)
}

fn sign(v: f64) -> f64 {
    if v < 0.0 {
        -1.0
    } else {
        1.0
    }
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    len(sub(a, b))
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let l = len(a);
    (l > 1e-9).then(|| scale(a, 1.0 / l))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cursor looking straight down at (x, y) on the ground.
    fn at(x: f64, y: f64) -> Cursor {
        ground_hit([x, y, 0.0], Snap::Ground)
    }

    fn ground_hit(point: [f64; 3], snap: Snap) -> Cursor {
        Cursor {
            origin: [point[0], point[1], 10.0],
            dir: [0.0, 0.0, -1.0],
            hit: Some(Hit { point, plane: Plane::ground(), face: None, line: None, instance: None, snap }),
        }
    }

    /// The mouse at pixel (`x`, `y`) of a view 1024 by 512 pixels looking straight down at the ground (parallel projection),
    /// a pixel to a centimetre, the view's bottom left corner over the origin: pixel (`x`, `y`) is over (`x` / 100,
    /// (512 - `y`) / 100).
    fn mouse(x: f32, y: f32) -> Pointer {
        let half_tall = 2.56;
        let distance = half_tall / (crate::camera::FOV_Y / 2.0).tan();
        let mut camera = Camera { target: DVec3::new(5.12, half_tall, 0.0), distance, yaw: 0.0, pitch: 0.0, ortho: true };
        camera.top();
        Pointer { at: (x, y), view: (1024.0, 512.0), camera }
    }

    /// A point to the nearest micrometre: what a camera's sums give, compared.
    fn rounded(p: [f64; 3]) -> [f64; 3] {
        p.map(|v| (v * 1e6).round() / 1e6)
    }

    fn with(tool: Tool) -> (Tools, Model) {
        let mut t = Tools::default();
        t.set_tool(tool);
        (t, Model::new())
    }

    #[test]
    fn parses_measurement_entries() {
        let m = Units::Metres;
        assert_eq!(parse_entry(" 2.5 ", m), Some(Entry::Value(2.5)));
        assert_eq!(parse_entry("3,2", m), Some(Entry::Pair(3.0, 2.0)));
        assert_eq!(parse_entry("3; -2", m), Some(Entry::Pair(3.0, -2.0)));
        assert_eq!(parse_entry("24s", m), Some(Entry::Sides(24)));
        assert_eq!(parse_entry("2s", m), None, "fewer than 3 sides");
        assert_eq!(parse_entry("abc", m), None);
        assert_eq!(parse_entry("inf", m), None);
        // units: a bare number in the chosen unit, a written one wins
        assert_eq!(parse_entry("300", Units::Millimetres), Some(Entry::Value(0.3)));
        assert_eq!(parse_entry("300mm, 2m", Units::Inches), Some(Entry::Pair(0.3, 2.0)));
        match parse_entry("4'6\"", Units::Metres) {
            Some(Entry::Value(v)) => assert!((v - 54.0 * 0.0254).abs() < 1e-6),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_drag_box_replaces_adds_toggles_or_takes_out() {
        let mut t = Tools::default();
        t.select_box(&[3, 1], &[[5, 2]], &[0], false, false);
        assert_eq!((t.selected.clone(), t.edges.clone(), t.instances.clone()), (vec![1, 3], vec![[2, 5]], vec![0]));
        // Ctrl adds
        t.select_box(&[2], &[], &[], true, false);
        assert_eq!(t.selected, vec![1, 2, 3]);
        // Shift: 3 goes out, 4 comes in
        t.select_box(&[3, 4], &[], &[], false, true);
        assert_eq!(t.selected, vec![1, 2, 4]);
        // Ctrl+Shift takes out, and does not put in
        t.select_box(&[1, 9], &[[2, 5]], &[], true, true);
        assert_eq!((t.selected.clone(), t.edges.clone(), t.instances.clone()), (vec![2, 4], vec![], vec![0]));
        // plain replaces, an empty box clears
        t.select_box(&[], &[], &[], false, false);
        assert!(!t.has_selection());
    }

    #[test]
    fn shortcuts_match_sketchup() {
        assert_eq!(Tool::from_key("r"), Some(Tool::Rectangle));
        assert_eq!(Tool::from_key("P"), Some(Tool::PushPull));
        assert_eq!(Tool::from_key("space"), Some(Tool::Select));
        assert_eq!(Tool::from_key("q"), Some(Tool::Rotate));
        assert_eq!(Tool::from_key("m"), Some(Tool::Move));
        assert_eq!(Tool::from_key("S"), Some(Tool::Scale));
        assert_eq!(Tool::from_key("t"), Some(Tool::TapeMeasure));
        assert_eq!(Tool::from_key("x"), None);
    }

    #[test]
    fn the_mirror_tool_flips_the_selection_across_a_face_of_a_group_as_it_is_placed() {
        // a 2 x 1 x 1 box group made at x 5 and moved 1 m on (x 6 to 8), and a loose 1 m square at the origin
        let mut m = Model::new();
        let f = m.add_rectangle([5.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        m.transform_instances(&[g], &Xform::translation([1.0, 0.0, 0.0])).unwrap();
        let square = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        // the mouse on the group's near side, found as the viewer finds it: on the group as it is drawn, placed in the model
        let (parts, _) = m.parts();
        let placed = &parts.iter().find(|(i, _)| *i == g).unwrap().1;
        let (origin, dir) = ([3.0, 0.5, 0.5], [1.0, 0.0, 0.0]);
        let (face, d) = placed.pick_face(origin, dir).unwrap();
        let point = [origin[0] + d, 0.5, 0.5];
        let normal = HalfEdgeMesh::from_mesh(placed).unwrap().face_normal(face);
        let on_group = Hit {
            point,
            plane: Plane::from_point_normal(point, normal).unwrap(),
            face: None,
            line: None,
            instance: Some(g),
            snap: Snap::OnFace,
        };
        // the geometry being edited, its bounds to a nanometre (the plane is found by a ray, exact only to rounding)
        let edited = |m: &Model| {
            let r = |p: [f64; 3]| p.map(|c| (c * 1e9).round() / 1e9 + 0.0);
            m.mesh().to_mesh().bounds().map(|(lo, hi)| (r(lo), r(hi)))
        };
        let (mut t, _) = with(Tool::Mirror);
        assert!(t.mirror_across(&mut m, Some(&on_group), false).is_err(), "nothing selected");
        t.select(&m, Some(square), None, false, false, false);
        // the ground is no face to flip across: nothing changes
        let ground = at(0.5, 0.5).hit.unwrap();
        assert!(t.mirror_across(&mut m, Some(&ground), false).is_err());
        assert!(t.mirror_across(&mut m, None, false).is_err());
        assert_eq!(edited(&m), Some(([0.0; 3], [1.0, 1.0, 0.0])));
        // across the group's side at x = 6: the square lands at x 11 to 12
        assert_eq!(t.mirror_across(&mut m, Some(&on_group), false), Ok(1));
        assert_eq!(edited(&m), Some(([11.0, 0.0, 0.0], [12.0, 1.0, 0.0])));
        assert_eq!(t.selected, vec![0], "the same face, still selected");
        // with Ctrl a copy: both stay, and the selection is let go
        t.mirror_across(&mut m, Some(&on_group), true).unwrap();
        assert_eq!(m.mesh().face_count(), 2);
        assert_eq!(edited(&m), Some(([0.0; 3], [12.0, 1.0, 0.0])));
        assert!(!t.has_selection());
    }

    /// DAE-96: Paint Bucket on a group paints the group, and a click on the selection paints all of it, its faces and its
    /// groups, in one undo step; the faces inside a group keep their own colour.
    #[test]
    fn paint_bucket_paints_a_group_and_a_click_on_the_selection_paints_all_of_it() {
        let mut m = Model::new();
        let mut group_at = |x: f64| {
            let f = m.add_rectangle([x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.make_group(&[f], &[], false).unwrap()
        };
        let (g0, g1) = (group_at(0.0), group_at(2.0));
        let loose = m.add_rectangle([4.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::PaintBucket);
        let (red, blue) = (Some(daedalus_core::Paint::from([255, 0, 0])), Some(daedalus_core::Paint::from([0, 0, 255])));
        let on = |face: Option<usize>, instance: Option<usize>| {
            let mut c = at(0.5, 0.5);
            c.hit = c.hit.map(|h| Hit { face, instance, ..h });
            c
        };
        t.paint_color = red;
        t.click(&mut m, &on(None, Some(g0))).unwrap();
        let paints = |m: &Model| m.instances().iter().map(|i| i.paint).collect::<Vec<_>>();
        assert_eq!(paints(&m), [red, None]);
        assert_eq!(m.mesh().to_mesh().color_of(loose), None);
        // the loose face and the second group selected: a click on the group paints both
        (t.selected, t.instances) = (vec![loose], vec![g1]);
        t.paint_color = blue;
        t.click(&mut m, &on(None, Some(g1))).unwrap();
        assert_eq!(paints(&m), [red, blue]);
        assert_eq!(m.mesh().to_mesh().color_of(loose), blue);
        assert!(m.undo());
        assert_eq!((paints(&m), m.mesh().to_mesh().color_of(loose)), (vec![red, None], None), "one undo step");
        // a click on a group outside the selection paints just it
        t.click(&mut m, &on(None, Some(g0))).unwrap();
        assert_eq!(paints(&m), [blue, None]);
    }

    /// DAE-103: Paint Bucket's Alt+click picks up the paint that shows where the mouse is, as it is drawn: on a group or
    /// component that is not open, that of the face inside it the mouse is over, its own, else the nearest painted group's
    /// round it, a Dynamic Component's Material before both; on the geometry being edited, the face's own, else the open
    /// group's; off every face, nothing. A hidden face inside a group counts only while View > Hidden Geometry draws it. The
    /// model is not changed.
    #[test]
    fn alt_click_picks_up_the_paint_that_shows_on_a_group_or_component() {
        use daedalus_core::Paint;
        let (red, green, blue, yellow) =
            (Paint::from([255, 0, 0]), Paint::from([0, 255, 0]), Paint::from([0, 0, 255]), Paint::from([255, 255, 0]));
        let mut m = Model::new();
        // a 2 x 2 x 2 box standing at x, its top painted blue or not, made a group or component of
        let boxed = |m: &mut Model, x: f64, top: bool, component: bool| {
            let f = m.add_rectangle([x, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
            m.push_pull(f, 2.0).unwrap();
            if top {
                let up = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
                m.paint(&[up], Some(blue)).unwrap();
            }
            let faces: Vec<usize> = (0..m.mesh().face_count()).collect();
            m.make_group(&faces, &[], component).unwrap()
        };
        let g = boxed(&mut m, 0.0, true, false);
        m.paint_all(&[], &[g], Some(red)).unwrap();
        let inner = boxed(&mut m, 4.0, false, false);
        let outer = m.make_group(&[], &[inner], false).unwrap();
        m.paint_all(&[], &[outer], Some(green)).unwrap();
        let dc = boxed(&mut m, 8.0, false, true);
        let material = daedalus_core::dynamic::Attribute { name: "Material".into(), formula: "#ffff00".into(), label: None };
        m.set_attributes(m.instances()[dc].def, vec![material]).unwrap();
        m.paint_all(&[], &[dc], Some(red)).unwrap();
        let state = m.state();
        let (mut t, _) = with(Tool::PaintBucket);
        let ray = |origin: [f64; 3], dir: [f64; 3], face: Option<usize>, instance: Option<usize>| Cursor {
            origin,
            dir,
            hit: Some(Hit { point: origin, plane: Plane::ground(), face, line: None, instance, snap: Snap::OnFace }),
        };
        let down = [0.0, 0.0, -1.0];
        let mut picked_with = |m: &mut Model, c: Cursor, show_hidden: bool| {
            t.paint_color = Some(Paint::from([1, 2, 3]));
            t.pick_up_paint(m, &c, show_hidden);
            t.paint_color
        };
        let mut picked = |m: &mut Model, c: Cursor| picked_with(m, c, false);
        assert_eq!(picked(&mut m, ray([1.0, 1.0, 10.0], down, None, Some(g))), Some(blue), "the face's own");
        assert_eq!(picked(&mut m, ray([1.0, -10.0, 1.0], [0.0, 1.0, 0.0], None, Some(g))), Some(red), "the group's");
        assert_eq!(picked(&mut m, ray([5.0, 1.0, 10.0], down, None, Some(outer))), Some(green), "the group's round it");
        assert_eq!(picked(&mut m, ray([9.0, 1.0, 10.0], down, None, Some(dc))), Some(yellow), "the Material before the paint");
        let unchanged = Some(Paint::from([1, 2, 3]));
        assert_eq!(picked(&mut m, ray([1.0, 1.0, 10.0], [0.0, 0.0, 1.0], None, Some(g))), unchanged, "a ray meeting none of it");
        assert_eq!(picked(&mut m, Cursor { origin: [1.0, 1.0, 10.0], dir: down, hit: None }), unchanged, "nothing under the mouse");
        assert_eq!(m.state(), state, "the model is not changed");
        // inside the group: its faces show their own paint, else the group's
        m.open(g).unwrap();
        let facing = |m: &Model, axis: usize| (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[axis] > 0.9).unwrap();
        let (top, side) = (facing(&m, 2), facing(&m, 0));
        assert_eq!(picked(&mut m, ray([1.0, 1.0, 10.0], down, Some(top), None)), Some(blue));
        assert_eq!(picked(&mut m, ray([10.0, 1.0, 1.0], [-1.0, 0.0, 0.0], Some(side), None)), Some(red));
        // a face of no colour with no paint round it: the default material
        m.close();
        let loose = m.add_rectangle([0.0, 5.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(picked(&mut m, ray([0.5, 5.5, 10.0], down, Some(loose), None)), None);
        // the group's blue top hidden: the mouse ray goes through it to the bottom, of no colour, unless View > Hidden
        // Geometry draws it
        m.open(g).unwrap();
        m.hide(&[top], &[], &[]).unwrap();
        m.close();
        let at_top = ray([1.0, 1.0, 10.0], down, None, Some(g));
        assert_eq!(picked_with(&mut m, at_top, false), Some(red), "the hidden top left out");
        assert_eq!(picked_with(&mut m, at_top, true), Some(blue), "the hidden top drawn");
    }

    /// A 2 x 2 x 2 box standing on the ground at the origin, and the cursor on its top face.
    fn box_model() -> (Model, Cursor) {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(0, 2.0).unwrap();
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        let c = Cursor {
            origin: [1.0, 1.0, 10.0],
            dir: [0.0, 0.0, -1.0],
            hit: Some(Hit {
                point: [1.0, 1.0, 2.0],
                plane: Plane::from_point_normal([1.0, 1.0, 2.0], [0.0, 0.0, 1.0]).unwrap(),
                face: Some(top),
                line: None,
                instance: None,
                snap: Snap::OnFace,
            }),
        };
        (m, c)
    }

    fn bounds(m: &Model) -> ([f64; 3], [f64; 3]) {
        let mesh = m.mesh().to_mesh();
        mesh.bounds().unwrap()
    }

    #[test]
    fn edges_are_selected_and_erased_like_faces() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        // a top edge: two corners of the top face that follow each other round it
        let ring = m.mesh().face_vertices(top.hit.unwrap().face.unwrap());
        let edge = [ring[1], ring[0]];
        t.select_edge(edge, false, false);
        assert_eq!(t.edges, vec![[ring[0].min(ring[1]), ring[0].max(ring[1])]]);
        assert!(t.has_selection());
        // a face click replaces it; Ctrl adds it back; Shift takes it out again
        t.select(&m, top.hit.unwrap().face, None, false, false, false);
        assert!(t.edges.is_empty());
        t.select_edge(edge, true, false);
        assert_eq!((t.selected.len(), t.edges.len()), (1, 1));
        t.select_edge(edge, false, true);
        assert!(t.edges.is_empty());
        // Delete on the edge alone: the two faces on it go (box edges are not between faces in one plane)
        t.select_edge(edge, false, false);
        assert_eq!(m.erase_all(&t.selected, &t.edges, &t.instances), Ok(0));
        assert_eq!(m.mesh().face_count(), 4);
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), 6);
    }

    #[test]
    fn a_grip_in_the_middle_of_the_top_scales_only_the_height() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.select(&m, top.hit.unwrap().face, None, false, false, true);
        t.set_tool(Tool::Scale);
        // the top face's middle: (1, 1, 2)
        t.click(&mut m, &top).unwrap();
        t.type_entry(&mut m, "2").unwrap();
        assert_eq!(bounds(&m), ([0.0; 3], [2.0, 2.0, 4.0]), "twice as tall, as wide as before");
        // a corner grip scales every way
        let corner = Cursor { hit: Some(Hit { point: [2.0, 2.0, 4.0], ..top.hit.unwrap() }), ..top };
        t.click(&mut m, &corner).unwrap();
        t.type_entry(&mut m, "0.5").unwrap();
        assert_eq!(bounds(&m), ([0.0; 3], [1.0, 1.0, 2.0]));
    }

    #[test]
    fn triple_click_selects_the_whole_box_and_move_carries_it() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.select(&m, top.hit.unwrap().face, None, false, false, true);
        assert_eq!(t.selected.len(), 6, "every face of the box");
        t.set_tool(Tool::Move);
        t.click(&mut m, &top).unwrap();
        // the mouse off to +X, then 3 m typed
        t.hover(&ground_hit([5.0, 1.0, 0.0], Snap::Ground));
        t.type_entry(&mut m, "3").unwrap();
        let (lo, hi) = bounds(&m);
        let v = (m.mesh().signed_volume() - 8.0).abs();
        assert!(v < 1e-4, "still 8 cubic metres");
        // the direction was from (1,1,2) toward (5,1,0): mostly +X, a little down
        assert!(lo[0] > 2.0 && hi[0] > 4.5, "moved toward +X: {lo:?} {hi:?}");
        assert_eq!(t.selected.len(), 6, "the selection stays after a move");
        assert!(m.undo());
        assert_eq!(bounds(&m), ([0.0; 3], [2.0, 2.0, 2.0]));
    }

    /// DAE-46: a triple-click takes the faces joined to the one clicked, but none on a layer that is off.
    #[test]
    fn triple_click_leaves_out_faces_on_a_layer_that_is_off() {
        let (mut m, top) = box_model();
        let bottom = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] < -0.9).unwrap();
        let l = m.add_layer("Floor").unwrap();
        m.assign_layer(&[bottom], &[], &[], l).unwrap();
        m.set_layer_visible(l, false).unwrap();
        let mut t = Tools::default();
        t.select(&m, top.hit.unwrap().face, None, false, false, true);
        assert_eq!(t.selected.len(), 5);
        assert!(!t.selected.contains(&bottom));
    }

    #[test]
    fn move_locks_onto_the_blue_axis() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::Move);
        t.click(&mut m, &top).unwrap();
        // a ray passing just beside the vertical line through (1,1,2), at height 5
        let c = Cursor { origin: [1.0, -20.0, 5.0], dir: [0.0, 1.0, 0.0], hit: None };
        t.hover(&c);
        let (p, snap) = t.marker(&c).unwrap();
        assert_eq!(snap, Snap::OnAxis(2));
        assert!((p[2] - 5.0).abs() < 1e-4 && (p[0] - 1.0).abs() < 1e-5);
        t.click(&mut m, &c).unwrap();
        // nothing selected: only the top face moved, the box is now 5 m tall
        let (_, hi) = bounds(&m);
        assert!((hi[2] - 5.0).abs() < 1e-4);
        assert!((m.mesh().signed_volume() - 20.0).abs() < 1e-3);
    }

    #[test]
    fn rotate_by_typed_degrees() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.select(&m, top.hit.unwrap().face, None, false, false, true);
        t.set_tool(Tool::Rotate);
        // centre at the origin corner on the ground, start along +X
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([1.0, 0.0, 0.0], Snap::Ground)).unwrap();
        t.type_entry(&mut m, "90").unwrap();
        let (lo, hi) = bounds(&m);
        assert!((lo[0] + 2.0).abs() < 1e-4 && hi[0].abs() < 1e-4, "turned onto -X: {lo:?} {hi:?}");
        assert!((m.mesh().signed_volume() - 8.0).abs() < 1e-3, "a turn keeps the volume and the winding");
    }

    #[test]
    fn select_all_leaves_out_what_is_hidden_unless_it_is_shown() {
        let (mut m, _) = box_model();
        m.hide(&[0], &[], &[]).unwrap();
        let n = m.mesh().face_count();
        let mut t = Tools::default();
        t.select_all(&m, false);
        assert_eq!(t.selected.len(), n - 1);
        assert!(!t.selected.contains(&0));
        t.select_all(&m, true);
        assert_eq!(t.selected.len(), n);
    }

    #[test]
    fn select_all_leaves_out_what_is_on_a_layer_that_is_off_even_with_hidden_geometry_shown() {
        let (mut m, _) = box_model();
        let l = m.add_layer("Off").unwrap();
        m.assign_layer(&[0], &[], &[], l).unwrap();
        m.set_layer_visible(l, false).unwrap();
        let n = m.mesh().face_count();
        let mut t = Tools::default();
        for show_hidden in [false, true] {
            t.select_all(&m, show_hidden);
            assert_eq!(t.selected.len(), n - 1);
            assert!(!t.selected.contains(&0));
        }
    }

    #[test]
    fn rotate_snaps_to_15_degrees() {
        assert!((snap_angle(44.0f64.to_radians()) - 45f64.to_radians()).abs() < 1e-6);
        assert!((snap_angle(40.0f64.to_radians()) - 40f64.to_radians()).abs() < 1e-6);
    }

    #[test]
    fn scale_by_a_factor_from_the_opposite_corner() {
        let (mut m, _) = box_model();
        let mut t = Tools::default();
        t.select_all(&m, false);
        t.set_tool(Tool::Scale);
        // grip the top corner at (2,2,2): the anchor is the corner at the origin
        let grip = Cursor {
            origin: [2.0, 2.0, 10.0],
            dir: [0.0, 0.0, -1.0],
            hit: Some(Hit { point: [2.0, 2.0, 2.0], plane: Plane::ground(), face: None, line: None, instance: None, snap: Snap::Endpoint }),
        };
        t.click(&mut m, &grip).unwrap();
        t.type_entry(&mut m, "1.5").unwrap();
        assert_eq!(bounds(&m), ([0.0; 3], [3.0, 3.0, 3.0]));
        assert!((m.mesh().signed_volume() - 27.0).abs() < 1e-3);
    }

    #[test]
    fn tape_measure_leaves_a_guide_line_and_point() {
        let (mut t, mut m) = with(Tool::TapeMeasure);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.hover(&at(3.0, 4.0));
        assert_eq!(t.measurement(), ("Length", "5 m".into()));
        t.type_entry(&mut m, "10").unwrap();
        assert_eq!(m.notes().guides.len(), 2);
        match m.notes().guides[1] {
            Guide::Point(p) => assert!((p[0] - 6.0).abs() < 1e-5 && (p[1] - 8.0).abs() < 1e-5),
            g => panic!("{g:?}"),
        }
        assert_eq!(m.mesh().face_count(), 0, "guides are not geometry");
        m.edit_notes(|n| n.guides.clear());
        assert!(m.notes().guides.is_empty());
    }

    #[test]
    fn protractor_guide_at_a_typed_angle() {
        let (mut t, mut m) = with(Tool::Protractor);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.click(&mut m, &at(1.0, 0.0)).unwrap();
        t.type_entry(&mut m, "30").unwrap();
        match m.notes().guides[0] {
            Guide::Line(p, d) => {
                assert_eq!(p, [0.0; 3]);
                assert!((d[0] - 30f64.to_radians().cos()).abs() < 1e-5 && (d[1] - 0.5).abs() < 1e-5);
            }
            g => panic!("{g:?}"),
        }
    }

    #[test]
    fn rotated_rectangle_and_pie_by_clicks_and_typing() {
        let (mut t, mut m) = with(Tool::RotatedRectangle);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.click(&mut m, &at(3.0, 4.0)).unwrap();
        t.hover(&at(-4.0, 3.0));
        t.type_entry(&mut m, "2").unwrap();
        m.push_pull(0, 1.0).unwrap();
        assert!((m.mesh().signed_volume().abs() - 10.0).abs() < 1e-3, "5 x 2 x 1");

        let (mut t, mut m) = with(Tool::Pie);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.hover(&at(1.0, 0.0));
        t.type_entry(&mut m, "2").unwrap();
        t.type_entry(&mut m, "90").unwrap();
        assert_eq!(m.mesh().face_count(), 1);
        assert_eq!(m.mesh().face_vertices(0).len(), 14);
    }

    #[test]
    fn rectangle_by_two_clicks() {
        let (mut t, mut m) = with(Tool::Rectangle);
        t.click(&mut m, &at(1.0, 1.0)).unwrap();
        t.hover(&at(4.0, 3.0));
        assert_eq!(t.measurement(), ("Dimensions", "3 m, 2 m".into()));
        t.units = Units::Millimetres;
        assert_eq!(t.measurement(), ("Dimensions", "3000 mm, 2000 mm".into()));
        t.units = Units::Metres;
        t.click(&mut m, &at(4.0, 3.0)).unwrap();
        assert_eq!(m.mesh().face_count(), 1);
        assert_eq!(m.mesh().face_normal(0), [0.0, 0.0, 1.0]);
        assert!(!t.is_busy());
    }

    #[test]
    fn typed_rectangle_follows_the_mouse_side() {
        let (mut t, mut m) = with(Tool::Rectangle);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.hover(&at(-1.0, 1.0));
        t.type_entry(&mut m, "3,2").unwrap();
        let (lo, hi) = m.mesh().to_mesh().bounds().unwrap();
        assert_eq!((lo, hi), ([-3.0, 0.0, 0.0], [0.0, 2.0, 0.0]));
    }

    #[test]
    fn line_tool_closes_an_l_shaped_room() {
        let (mut t, mut m) = with(Tool::Line);
        for (x, y) in [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (1.0, 1.0), (1.0, 2.0), (0.0, 2.0)] {
            t.click(&mut m, &at(x, y)).unwrap();
        }
        assert_eq!(m.mesh().face_count(), 0, "still open");
        assert_eq!(m.mesh().lines.len(), 5, "every segment is in the model already");
        // the viewer snaps onto the start point (an endpoint of the first line)
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        assert_eq!(m.mesh().face_count(), 1);
        assert_eq!(m.mesh().face_vertices(0).len(), 6);
        assert!(m.mesh().lines.is_empty());
        assert!(!t.is_busy(), "closing a face ends the chain");

        // Pull it into an L-shaped solid of area 3 x height 2.
        let (mut p, _) = with(Tool::PushPull);
        let down = Cursor {
            origin: [0.5, 0.5, 10.0],
            dir: [0.0, 0.0, -1.0],
            hit: Some(Hit {
                point: [0.5, 0.5, 0.0],
                plane: Plane::ground(),
                face: Some(0),
                line: None,
                instance: None,
                snap: Snap::OnFace,
            }),
        };
        p.click(&mut m, &down).unwrap();
        p.type_entry(&mut m, "2").unwrap();
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 6.0).abs() < 1e-4);
    }

    #[test]
    fn line_axis_lock_and_typed_length() {
        let (mut t, mut m) = with(Tool::Line);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        // 1 degree off the red axis locks onto it.
        let c = at(5.0, 5.0 * 1f64.to_radians().tan());
        assert_eq!(t.marker(&c).unwrap(), ([5.0, 0.0, 0.0], Snap::OnAxis(0)));
        t.hover(&c);
        t.type_entry(&mut m, "2").unwrap();
        assert_eq!(t.pending_points(), vec![[2.0, 0.0, 0.0]], "going on from the end of the typed line");
        assert_eq!(m.mesh().lines.len(), 1);
        // Far off any axis: no lock.
        assert_eq!(t.marker(&at(3.0, 2.0)).unwrap().1, Snap::Ground);
    }

    #[test]
    fn esc_keeps_the_lines_already_drawn() {
        let (mut t, mut m) = with(Tool::Line);
        for (x, y) in [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0)] {
            t.click(&mut m, &at(x, y)).unwrap();
        }
        t.cancel();
        assert!(!t.is_busy());
        assert_eq!(m.mesh().lines.len(), 2, "Esc stops the next line only");
    }

    #[test]
    fn a_line_goes_up_the_blue_axis() {
        let (mut t, mut m) = with(Tool::Line);
        t.click(&mut m, &at(1.0, 1.0)).unwrap();
        // looking from the front at height 2.5, just beside the upright line through (1, 1, 0)
        let c = Cursor { origin: [1.02, -20.0, 2.5], dir: [0.0, 1.0, 0.0], hit: None };
        let (p, snap) = t.marker(&c).unwrap();
        assert_eq!(snap, Snap::OnAxis(2));
        assert!((p[0] - 1.0).abs() < 1e-5 && (p[1] - 1.0).abs() < 1e-5 && (p[2] - 2.5).abs() < 1e-4);
        t.click(&mut m, &c).unwrap();
        let mesh = m.mesh().to_mesh();
        let [a, b] = mesh.lines[0];
        assert!((mesh.positions[b as usize][2] - mesh.positions[a as usize][2] - 2.5).abs() < 1e-4);
    }

    #[test]
    fn the_eraser_takes_a_line() {
        let (mut t, mut m) = with(Tool::Line);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.click(&mut m, &at(2.0, 0.0)).unwrap();
        t.set_tool(Tool::Eraser);
        let mut c = at(1.0, 0.0);
        c.hit.as_mut().unwrap().line = Some(0);
        t.click(&mut m, &c).unwrap();
        assert!(m.mesh().lines.is_empty());
    }

    #[test]
    fn the_eraser_leaves_a_face_alone_and_does_not_highlight_it() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::Eraser);
        let mut c = at(0.5, 0.5);
        c.hit.as_mut().unwrap().face = Some(0);
        t.hover(&c);
        assert!(t.highlight().is_empty());
        t.click(&mut m, &c).unwrap();
        assert_eq!(m.mesh().face_count(), 1);
    }

    #[test]
    fn context_menu_erase_still_removes_a_selected_face() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(m.erase_all(&[0], &[], &[]), Ok(0));
        assert_eq!(m.mesh().face_count(), 0);
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), 1);
    }

    #[test]
    fn the_eraser_takes_an_edge_of_a_face_with_the_face() {
        // an edge erased through the model (what the Eraser does near an edge): the face depending on it goes, as in SketchUp
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let e = m.mesh().to_mesh().edges()[0];
        let e = [e.0, e.1];
        m.erase_all(&[], &[e], &[]).unwrap();
        assert_eq!(m.mesh().face_count(), 0);
    }

    #[test]
    fn circle_with_typed_segments_and_radius() {
        let (mut t, mut m) = with(Tool::Circle);
        t.type_entry(&mut m, "12s").unwrap();
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.type_entry(&mut m, "2").unwrap();
        assert_eq!(m.mesh().face_vertices(0).len(), 12);
        assert_eq!(t.circle_segments, 12);
    }

    #[test]
    fn selected_faces_stay_selected_through_push_pull_and_undo() {
        let (mut m, _) = box_model();
        // a 2 m box with a 1 m square on its top face, pocketed in so new walls are made and faces change numbers
        let mut t = Tools::default();
        let n = m.mesh().face_count();
        let side = (0..n).find(|&f| m.mesh().face_normal(f)[0] > 0.9).unwrap();
        let bottom = (0..n).find(|&f| m.mesh().face_normal(f)[2] < -0.9).unwrap();
        let top = (0..n).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        let (side_id, bottom_id) = (m.mesh().face_id(side), m.mesh().face_id(bottom));
        t.selected = vec![side.min(bottom), side.max(bottom)];
        let keep = t.selected_ids(&m);
        let pts = [[0.5, 0.5, 2.0], [1.5, 0.5, 2.0], [1.5, 1.5, 2.0], [0.5, 1.5, 2.0]];
        m.add_outline(&pts).unwrap();
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!(t.selected.len(), 2, "still there after the outline cut the top");
        let inner = (0..m.mesh().face_count())
            .find(|&f| m.mesh().face_vertices(f).len() == 4 && m.mesh().face_normal(f)[2] > 0.9 && f != top)
            .unwrap();
        t.push(&mut m, inner, -0.5).unwrap();
        let now: Vec<_> = t.selected.iter().map(|&f| m.mesh().face_id(f)).collect();
        assert_eq!(t.selected.len(), 2, "the two faces are still selected after the push");
        assert!(now.contains(&side_id) && now.contains(&bottom_id), "and they are the same faces");
        // undo and redo take the selection along as well
        let keep = t.selected_ids(&m);
        assert!(m.undo());
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!(t.selected.iter().map(|&f| m.mesh().face_id(f)).collect::<Vec<_>>().len(), 2);
        assert!(m.redo());
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!(t.selected.len(), 2);
        // a face that is gone is dropped from the selection, the rest stay
        t.selected = vec![m.mesh().face_index(side_id).unwrap(), m.mesh().face_index(bottom_id).unwrap()];
        let keep = t.selected_ids(&m);
        m.erase_face(m.mesh().face_index(side_id).unwrap()).unwrap();
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!(t.selected, vec![m.mesh().face_index(bottom_id).unwrap()]);
    }

    /// DAE-50: edges and groups are selected by identity too: a group stays selected when an earlier one is erased (its number
    /// goes down), a line when a push drops unused corners (its corners' numbers change), and both through undo and redo.
    #[test]
    fn selected_lines_and_groups_stay_selected_when_their_numbers_change_and_through_undo() {
        let mut m = Model::new();
        for x in [0.0, 3.0] {
            let f = m.add_rectangle([x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            m.make_group(&all, &[], false).unwrap();
        }
        // a line drawn after one that is erased: the erased one's corners stay, unused, until a push drops them
        m.add_line([0.0, 5.0, 0.0], [1.0, 5.0, 0.0]).unwrap();
        m.add_line([0.0, 8.0, 0.0], [1.0, 8.0, 0.0]).unwrap();
        m.erase_line(0).unwrap();
        let line = m.mesh().lines[0];
        let mut t = Tools::default();
        t.select_edge(line, false, false);
        t.select(&m, None, Some(1), true, false, false);
        let keep = t.selected_ids(&m);
        m.erase_instances(&[0]).unwrap();
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!(t.instances, vec![0], "the second group, now number 0");
        let f = m.add_rectangle([6.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        t.model_changed();
        t.reselect(&m, &keep);
        t.push(&mut m, f, 1.0).unwrap();
        let now = m.mesh().lines[0];
        assert_ne!(now, line, "the line's corners have new numbers");
        let pair = |l: [u32; 2]| vec![[l[0].min(l[1]), l[0].max(l[1])]];
        assert_eq!((t.edges.clone(), t.instances.clone()), (pair(now), vec![0]), "both still selected");
        let keep = t.selected_ids(&m);
        assert!(m.undo());
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!((t.edges.clone(), t.instances.clone()), (pair(line), vec![0]), "undone: the line's old numbers");
        assert!(m.redo());
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!((t.edges.clone(), t.instances.clone()), (pair(now), vec![0]));
        // the group erased: it is let go, the line stays
        m.erase_instances(&[0]).unwrap();
        t.model_changed();
        t.reselect(&m, &keep);
        assert_eq!((t.edges.clone(), t.instances.clone()), (pair(now), vec![]));
    }

    /// DAE-50: a line flipped in place away from a line it shares a corner with stays selected: the corner is split in
    /// two, and the flipped line keeps its ends' identities.
    #[test]
    fn a_line_mirrored_away_from_a_line_it_shares_a_corner_with_stays_selected() {
        let mut m = Model::new();
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        let x = |m: &Model, v: u32| m.mesh().positions[v as usize][0];
        let up = m.mesh().lines.iter().copied().find(|&[a, b]| x(&m, a) == 1.0 && x(&m, b) == 1.0).unwrap();
        let mut t = Tools::default();
        t.select_edge(up, false, false);
        assert_eq!(t.mirror_selection(&mut m, [2.0, 0.0, 0.0], [1.0, 0.0, 0.0], false), Ok(1));
        assert_eq!(t.edges.len(), 1, "still selected");
        assert!(t.edges[0].iter().all(|&v| x(&m, v) == 3.0), "where it was flipped to");
    }

    /// DAE-98: a line flipped in place onto a corner already there stays selected, though the welded corner keeps its own
    /// identity (the line is known by other ends afterwards), and so it does through undo and redo, as the viewer does them.
    #[test]
    fn a_line_mirrored_onto_a_corner_already_there_stays_selected_through_undo_and_redo() {
        let mut m = Model::new();
        m.add_line([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        let x = |m: &Model, v: u32| m.mesh().positions[v as usize][0];
        let up = m.mesh().lines.iter().copied().find(|&[a, b]| x(&m, a) == 1.0 && x(&m, b) == 1.0).unwrap();
        let mut t = Tools::default();
        t.select_edge(up, false, false);
        assert_eq!(t.mirror_selection(&mut m, [2.0, 0.0, 0.0], [1.0, 0.0, 0.0], false), Ok(1));
        assert_eq!(t.edges.len(), 1, "still selected");
        assert!(t.edges[0].iter().all(|&v| x(&m, v) == 3.0), "where it was flipped to, on the corner there");
        for (undo, at) in [(true, 1.0), (false, 3.0)] {
            let keep = t.selected_ids(&m);
            assert!(if undo { m.undo() } else { m.redo() });
            t.model_changed();
            t.reselect(&m, &keep);
            assert_eq!(t.edges.len(), 1, "still selected (undo: {undo})");
            assert!(t.edges[0].iter().all(|&v| x(&m, v) == at), "at x = {at}");
        }
    }

    /// DAE-98: a box's side pushed onto another box has its corners welded onto the corners there: a selected edge of the side
    /// stays selected on the edge the boxes share. A distance typed then takes the push back and makes it again: the edge is
    /// followed back across the undo first, so it stays selected where the new push leaves it.
    #[test]
    fn a_selected_edge_a_push_welds_stays_selected_also_when_the_distance_is_typed_again() {
        let mut m = Model::new();
        for x in [0.0, 2.0] {
            let f = m.add_rectangle([x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
        }
        let p = |m: &Model, v: u32| m.mesh().positions[v as usize];
        // an edge along y on top at `x`
        let on_top = |m: &Model, e: [u32; 2], x: f64| e.iter().all(|&v| (p(m, v)[0] - x).abs() < 1e-9 && p(m, v)[2] == 1.0);
        let edge = m.mesh().to_mesh().edges().into_iter().map(|(a, b)| [a, b]).find(|&e| on_top(&m, e, 1.0)).unwrap();
        let side = (0..m.mesh().face_count()).find(|&f| m.mesh().face_vertices(f).iter().all(|&v| p(&m, v)[0] == 1.0)).unwrap();
        let mut t = Tools::default();
        t.set_tool(Tool::PushPull);
        t.select_edge(edge, false, false);
        t.push(&mut m, side, 1.0).unwrap();
        assert!(t.edges.len() == 1 && on_top(&m, t.edges[0], 2.0), "on the edge the boxes share");
        t.type_entry(&mut m, "0.5").unwrap();
        assert!((m.mesh().signed_volume() - 2.5).abs() < 1e-9, "the push made again, short of the other box");
        // the shared edge was the other box's too, and an undo gives back both (see `Model::edges_after`)
        assert_eq!(t.edges.len(), 2);
        assert!(t.edges.iter().any(|&e| on_top(&m, e, 1.5)), "where the new push leaves it");
        assert!(t.edges.iter().any(|&e| on_top(&m, e, 2.0)), "and the other box's");
    }

    /// The same over a sheet of 1600 faces in an opened group, where a push is made on the faces near it
    /// (`HalfEdgeMesh::edit_near`): the welds are known there as on the whole mesh, so the edge is followed the same way,
    /// through a typed distance that welds again, its undo and its redo too.
    #[test]
    fn a_selected_edge_a_push_on_a_part_welds_stays_selected_also_when_the_distance_is_typed_again() {
        let n = 40;
        let mut sheet = daedalus_core::Mesh::new();
        for j in 0..=n {
            for i in 0..=n {
                sheet.add_vertex([i as f64, j as f64, 0.0]);
            }
        }
        let at = |i: u32, j: u32| j * (n + 1) + i;
        for j in 0..n {
            for i in 0..n {
                sheet.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        let mut m = Model::new();
        let g = m.place_group(&sheet, false).unwrap();
        m.open(g).unwrap();
        // two boxes floating over the sheet
        for x in [0.0, 2.0] {
            let f = m.add_rectangle([x, 0.0, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
        }
        assert!(m.mesh().face_count() > 1600);
        let p = |m: &Model, v: u32| m.mesh().positions[v as usize];
        // an edge along y on top at `x`
        let on_top = |m: &Model, e: [u32; 2], x: f64| e.iter().all(|&v| (p(m, v)[0] - x).abs() < 1e-9 && p(m, v)[2] == 4.0);
        let edge = m.mesh().to_mesh().edges().into_iter().map(|(a, b)| [a, b]).find(|&e| on_top(&m, e, 1.0)).unwrap();
        let side = (0..m.mesh().face_count()).find(|&f| m.mesh().face_vertices(f).iter().all(|&v| p(&m, v)[0] == 1.0)).unwrap();
        let mut t = Tools::default();
        t.set_tool(Tool::PushPull);
        t.select_edge(edge, false, false);
        t.push(&mut m, side, 1.0).unwrap();
        assert!(t.edges.len() == 1 && on_top(&m, t.edges[0], 2.0), "on the edge the boxes share");
        t.type_entry(&mut m, "0.5").unwrap();
        assert!((m.mesh().signed_volume() - 2.5).abs() < 1e-9, "the push made again, short of the other box");
        assert_eq!(t.edges.len(), 2);
        assert!(t.edges.iter().any(|&e| on_top(&m, e, 1.5)), "where the new push leaves it");
        assert!(t.edges.iter().any(|&e| on_top(&m, e, 2.0)), "and the other box's");
        // typed again onto the other box: both are the shared edge once more, and two again when undone
        t.type_entry(&mut m, "1").unwrap();
        assert!(t.edges.len() == 1 && on_top(&m, t.edges[0], 2.0), "the shared edge");
        for (undo, count) in [(true, 2), (false, 1)] {
            let keep = t.selected_ids(&m);
            assert!(if undo { m.undo() } else { m.redo() });
            t.model_changed();
            t.reselect(&m, &keep);
            assert_eq!(t.edges.len(), count, "undo: {undo}");
            assert!(t.edges.iter().any(|&e| on_top(&m, e, 2.0)), "the other box's edge (undo: {undo})");
            assert!(undo == t.edges.iter().any(|&e| on_top(&m, e, 1.0)), "the side's own edge only when undone");
        }
    }

    #[test]
    fn push_pull_by_mouse_then_retype_distance() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::PushPull);
        let face_hit = Cursor {
            origin: [1.0, -10.0, 0.0],
            dir: [0.0, 1.0, 0.0],
            hit: Some(Hit {
                point: [1.0, 1.0, 0.0],
                plane: Plane::ground(),
                face: Some(0),
                line: None,
                instance: None,
                snap: Snap::OnFace,
            }),
        };
        t.click(&mut m, &face_hit).unwrap();
        // A horizontal ray at height 3 seen from the side sets distance 3.
        let side = Cursor { origin: [1.0, -10.0, 3.0], dir: [0.0, 1.0, 0.0], hit: None };
        t.hover(&side);
        assert_eq!(t.measurement(), ("Distance", "3 m".into()));
        assert!(t.preview_mesh(&m).is_some());
        assert_eq!(m.mesh().face_count(), 1, "preview does not touch the model");
        t.click(&mut m, &side).unwrap();
        assert!((m.mesh().signed_volume() - 12.0).abs() < 1e-4);

        // Typing right after replaces the last push/pull in one undo step.
        t.type_entry(&mut m, "1").unwrap();
        assert!((m.mesh().signed_volume() - 4.0).abs() < 1e-4);
        assert!(m.undo() && m.undo() && !m.can_undo());
    }

    #[test]
    fn eraser_and_errors_leave_tools_usable() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::Eraser);
        let mut c = at(0.5, 0.5);
        c.hit.as_mut().unwrap().face = Some(0);
        t.click(&mut m, &c).unwrap();
        assert_eq!(m.mesh().face_count(), 1, "the Eraser leaves a face alone");

        let (mut r, mut m) = with(Tool::Rectangle);
        assert!(r.type_entry(&mut m, "3,2").is_err(), "no first corner yet");
        r.click(&mut m, &at(0.0, 0.0)).unwrap();
        assert!(r.click(&mut m, &at(2.0, 0.0)).is_err(), "zero height");
        assert!(!r.is_busy());
        assert_eq!(m.mesh().face_count(), 0);
    }

    #[test]
    fn an_arc_and_a_line_make_a_half_disc() {
        let (mut t, mut m) = with(Tool::TwoPointArc);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.click(&mut m, &at(2.0, 0.0)).unwrap();
        t.hover(&at(1.0, 0.5));
        t.type_entry(&mut m, "1").unwrap();
        assert_eq!(m.mesh().lines.len(), 12, "a 12-piece arc");
        let mesh = m.mesh().to_mesh();
        assert!(mesh.positions.iter().any(|p| (p[0] - 1.0).abs() < 1e-5 && (p[1] - 1.0).abs() < 1e-5), "bowed toward the mouse");
        // close it with a line along the chord
        t.set_tool(Tool::Line);
        t.click(&mut m, &ground_hit([2.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        assert_eq!(m.mesh().face_count(), 1);
        m.push_pull(0, 1.0).unwrap();
        let half_disc = 0.5 * 12.0 * (std::f64::consts::PI / 12.0).sin();
        assert!((m.mesh().signed_volume() - half_disc).abs() < 1e-3, "{}", m.mesh().signed_volume());
    }

    #[test]
    fn three_point_arc_and_freehand() {
        let (mut t, mut m) = with(Tool::ThreePointArc);
        for (x, y) in [(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)] {
            t.click(&mut m, &at(x, y)).unwrap();
        }
        assert_eq!(m.mesh().lines.len(), 12);

        let (mut t, mut m) = with(Tool::Freehand);
        t.freehand_press(&at(0.0, 0.0));
        for i in 1..=50 {
            let x = i as f64 * 0.05;
            t.hover(&at(x, (x * 3.0).sin()));
        }
        t.freehand_release(&mut m).unwrap();
        assert!(m.mesh().lines.len() > 10, "a stroke of many short lines: {}", m.mesh().lines.len());
        assert!(!t.is_busy());
    }

    #[test]
    fn offset_outward_puts_a_ring_round_the_face() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
        let mut t = Tools::default();
        t.set_tool(Tool::Offset);
        let mut c = at(2.0, 2.0);
        c.hit.as_mut().unwrap().face = Some(0);
        t.click(&mut m, &c).unwrap();
        // the mouse 1 m outside the left side
        t.hover(&at(-1.0, 2.0));
        t.click(&mut m, &at(-1.0, 2.0)).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.faces.len(), 2);
        let ring = (0..2).find(|&f| !mesh.holes_of(f).is_empty()).expect("a ring with the square as its hole");
        let area: f64 = mesh
            .triangulate_face(ring)
            .iter()
            .map(|tri| {
                let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum();
        assert!((area - 20.0).abs() < 1e-9, "{area}");
    }

    #[test]
    fn offset_a_face_then_push_the_middle_up() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
        let mut t = Tools::default();
        t.set_tool(Tool::Offset);
        let mut c = at(2.0, 2.0);
        c.hit.as_mut().unwrap().face = Some(0);
        t.click(&mut m, &c).unwrap();
        // the mouse 1 m in from the left side
        t.hover(&at(1.0, 2.0));
        assert_eq!(t.measurement(), ("Distance", "1 m".into()));
        t.click(&mut m, &at(1.0, 2.0)).unwrap();
        assert_eq!(m.mesh().face_count(), 2, "the middle, and the ring around it (one face with a hole)");
        assert!(m.mesh().has_holes(0) || m.mesh().has_holes(1));
        let middle = (0..2).find(|&f| {
            m.mesh().face_vertices(f).len() == 4 && {
                let p = m.mesh().positions[m.mesh().face_vertices(f)[0] as usize];
                (1.0..=3.0).contains(&p[0]) && (1.0..=3.0).contains(&p[1])
            }
        });
        let middle = middle.expect("the 2 x 2 middle face");
        m.push_pull(middle, 1.0).unwrap();
        // the ring stays flat; the middle is a 2 x 2 x 1 block standing on it
        let up: f64 = m.mesh().positions.iter().filter(|p| p[2] > 0.5).count() as f64;
        assert_eq!(up, 4.0);
        // too far in
        t.click(&mut m, &c).unwrap();
        t.hover(&at(2.0, 2.0));
        assert!(t.type_entry(&mut m, "3").is_err());
    }

    #[test]
    fn follow_me_sweeps_a_profile_along_drawn_lines() {
        let mut m = Model::new();
        // the profile: a 1 x 1 square standing at the start of the path, across it
        m.add_rectangle([0.0, -0.5, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        // the path, drawn with the Line tool: 3 m along +X, then 2 m along +Y
        let mut t = Tools::default();
        t.set_tool(Tool::Line);
        t.click(&mut m, &at(0.0, 0.0)).unwrap();
        t.click(&mut m, &at(3.0, 0.0)).unwrap();
        t.click(&mut m, &at(3.0, 2.0)).unwrap();
        t.cancel();
        assert_eq!(m.mesh().lines.len(), 2);
        t.set_tool(Tool::FollowMe);
        let mut c = at(0.0, 0.0);
        c.hit.as_mut().unwrap().face = Some(0);
        t.click(&mut m, &c).unwrap();
        // the second line of the path: the whole chain is followed
        let mut c = at(3.0, 1.0);
        c.hit.as_mut().unwrap().line = Some(1);
        t.click(&mut m, &c).unwrap();
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 5.0).abs() < 1e-3, "{}", m.mesh().signed_volume());
    }

    #[test]
    fn a_section_plane_on_a_face_moves_in_by_a_typed_distance() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::SectionPlane);
        t.click(&mut m, &top).unwrap();
        let (o, n) = {
            let s = m.notes().cutting().unwrap();
            (s.point, s.normal)
        };
        assert_eq!(n, [0.0, 0.0, 1.0], "it cuts away what is above the top");
        assert!((o[2] - 2.0).abs() < 1e-6);
        t.type_entry(&mut m, "0.5").unwrap();
        assert!((m.notes().cutting().unwrap().point[2] - 1.5).abs() < 1e-6, "half a metre down into the box");
        assert_eq!(t.section_outline(&m, 1.0).len(), 5);
        assert_eq!(m.mesh().face_count(), 6, "the model is not changed");
    }

    #[test]
    fn a_section_plane_placed_inside_an_open_group_is_the_group_s_and_cuts_only_it() {
        let (mut m, top) = box_model();
        let all: Vec<usize> = (0..6).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        // a second box beside it, a group of its own
        let f = m.add_rectangle([4.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(f, 2.0).unwrap();
        let other = m.make_group(&(0..6).collect::<Vec<_>>(), &[], false).unwrap();
        m.open(g).unwrap();
        let top_face = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        let mut c = top;
        c.hit.as_mut().unwrap().face = Some(top_face);
        let mut t = Tools::default();
        t.set_tool(Tool::SectionPlane);
        t.click(&mut m, &c).unwrap();
        t.type_entry(&mut m, "0.5").unwrap();
        assert_eq!(m.sections().len(), 1);
        assert!((m.sections()[0].point[2] - 1.5).abs() < 1e-9);
        assert!(m.notes().sections.is_empty(), "not the model's own plane");
        assert_eq!(m.cut_around().map(|s| s.normal), Some([0.0, 0.0, 1.0]), "it cuts the group's own geometry");
        m.close();
        assert!(m.sections().is_empty() && t.section_outline(&m, 1.0).is_empty(), "outside the group its planes are not shown");
        let cuts: Vec<(usize, Vec<Option<Section>>)> =
            m.with_part_pieces(|inside, _| inside.iter().map(|(i, p)| (*i, p.iter().map(|p| p.cut).collect())).collect());
        assert_eq!(cuts.len(), 2);
        let cut_of = |i: usize| cuts.iter().find(|c| c.0 == i).unwrap().1.clone();
        assert_eq!(cut_of(g).len(), 1);
        assert!(cut_of(g)[0].is_some_and(|s| (s.point[2] - 1.5).abs() < 1e-9), "and still cuts the group closed");
        assert_eq!(cut_of(other), vec![None], "the other group is not cut");
    }

    #[test]
    fn a_selected_section_plane_is_cut_with_reversed_and_erased() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::SectionPlane);
        t.click(&mut m, &top).unwrap();
        t.type_entry(&mut m, "1").unwrap();
        t.click(&mut m, &top).unwrap();
        assert_eq!(m.sections().iter().map(|s| s.active).collect::<Vec<_>>(), vec![false, true], "the newest cuts");
        t.set_tool(Tool::Select);
        t.select_section(0);
        let outline = t.section_outline(&m, 1.0);
        assert_eq!(outline[0].2, crate::render::SELECTED_EDGE, "the selected plane is drawn in the selection colour");
        assert_eq!(t.section_segments(&m, 1.0).iter().filter(|s| s.0 == 0).count(), 5, "its square and its arrow");
        // Active Cut: the selected plane cuts and the other stops; again, and none cuts
        t.toggle_cut(&mut m);
        assert_eq!(m.sections().iter().map(|s| s.active).collect::<Vec<_>>(), vec![true, false]);
        t.toggle_cut(&mut m);
        assert!(m.notes().cutting().is_none());
        // Reverse: it cuts away the other side
        t.reverse_section(&mut m);
        assert_eq!(m.sections()[0].normal, [0.0, 0.0, -1.0]);
        assert!((m.sections()[0].point[2] - 1.0).abs() < 1e-9, "where it was");
        m.undo();
        assert_eq!(m.sections()[0].normal, [0.0, 0.0, 1.0], "one undo step");
        // selecting a face lets go of the plane; Erase then leaves the planes alone
        t.select(&m, Some(0), None, false, false, false);
        assert_eq!(t.section, None);
        assert!(!t.erase_section(&mut m));
        t.select_section(0);
        assert!(t.erase_section(&mut m));
        assert_eq!(m.sections().len(), 1);
        assert!((m.sections()[0].point[2] - 2.0).abs() < 1e-9, "the other is left");
        assert_eq!(m.mesh().face_count(), 6, "the model is not changed");
    }

    #[test]
    fn esc_select_all_a_drag_box_or_another_selection_lets_go_of_a_section_plane() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::SectionPlane);
        t.click(&mut m, &top).unwrap();
        t.set_tool(Tool::Select);
        let plane_drawn_selected = |t: &Tools, m: &Model| t.section_outline(m, 1.0)[0].2 == crate::render::SELECTED_EDGE;
        t.select_section(0);
        assert!(plane_drawn_selected(&t, &m));
        t.cancel();
        assert_eq!(t.selected_section(&m), None, "Esc");
        assert!(!plane_drawn_selected(&t, &m));
        t.select_section(0);
        t.select_all(&m, false);
        assert_eq!(t.selected_section(&m), None, "Ctrl+A");
        t.cancel();
        assert_eq!(t.selected_section(&m), None, "and it does not come back when the faces are let go");
        t.select_section(0);
        t.select_box(&[0, 1], &[], &[], false, false);
        assert_eq!(t.selected_section(&m), None, "a drag box");
        assert!(!t.erase_section(&mut m), "Erase then leaves the plane alone, for the faces the box took");
        // what a panel or tool selects itself (as the Outliner or a sheet-metal tool does) takes the plane's place too
        t.select_section(0);
        t.instances = vec![0];
        assert_eq!(t.selected_section(&m), None);
        assert!(!plane_drawn_selected(&t, &m) && !t.erase_section(&mut m));
        assert_eq!(m.sections().len(), 1, "nothing erased the plane");
    }

    #[test]
    fn with_view_section_planes_off_no_outline_is_drawn_or_picked() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::SectionPlane);
        t.click(&mut m, &top).unwrap();
        assert_eq!(t.section_segments(&m, 1.0).len(), 5, "its square and its arrow, to draw and to pick");
        t.show_section_planes = false;
        assert!(t.section_segments(&m, 1.0).is_empty() && t.section_outline(&m, 1.0).is_empty());
        assert!(m.notes().cutting().is_some(), "the plane is still there, and still cuts");
    }

    #[test]
    fn a_dimension_between_two_points() {
        let (mut t, mut m) = with(Tool::Dimensions);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([3.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        // placed 1 m out to the side (the mouse a little along the line too: only the square part counts)
        t.click(&mut m, &at(2.0, -1.0)).unwrap();
        assert_eq!(m.notes().dims.len(), 1);
        assert_eq!(m.notes().dims[0].offset, [0.0, -1.0, 0.0]);
        let labels = t.dim_labels(&m);
        assert_eq!(labels[0], ([1.5, -1.0, 0.0], "3 m".to_string()));
        t.units = Units::Millimetres;
        assert_eq!(t.dim_labels(&m)[0].1, "3000 mm", "it reads in the units shown");
        assert_eq!(m.mesh().face_count() + m.mesh().lines.len(), 0, "not geometry");
    }

    #[test]
    fn a_retyped_push_never_takes_back_more_than_the_push() {
        // a 2 m box with a 1 m square drawn on its top, pushed 0.5 m in as a pocket
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::PushPull);
        t.push(&mut m, 0, 2.0).unwrap();
        m.add_outline(&[[0.5, 0.5, 2.0], [1.5, 0.5, 2.0], [1.5, 1.5, 2.0], [0.5, 1.5, 2.0]]).unwrap();
        t.model_changed();
        let inner = (0..m.mesh().face_count())
            .find(|&f| m.mesh().face_vertices(f).len() == 4 && m.mesh().face_normal(f)[2] > 0.9 && m.mesh().face_holes(f).is_empty())
            .unwrap();
        t.push(&mut m, inner, -0.5).unwrap();
        assert!((m.mesh().signed_volume() - 7.5).abs() < 1e-4);
        // 0, twice: the pocket stays, and so does the box under it
        for _ in 0..2 {
            assert!(t.type_entry(&mut m, "0").is_err());
            assert!((m.mesh().signed_volume() - 7.5).abs() < 1e-4, "the push is still there");
        }
        // a distance the push refuses (the pocket out through the bottom) leaves it as it was, and it can still be retyped
        assert!(t.type_entry(&mut m, "-5").is_err());
        assert!((m.mesh().signed_volume() - 7.5).abs() < 1e-4);
        t.type_entry(&mut m, "-1").unwrap();
        assert!((m.mesh().signed_volume() - 7.0).abs() < 1e-4);
        assert!(
            m.undo() && m.undo() && m.undo() && m.undo() && !m.can_undo(),
            "the pocket, the square, the box and the rectangle: nothing else was taken back"
        );
    }

    /// A 2 m box with a pocket 0.5 deep in its top, and Push/Pull started on the pocket's floor (at 1.5).
    fn pushing_a_pocket_floor() -> (Model, Tools) {
        let (mut m, _) = box_model();
        m.add_outline(&[[0.5, 0.5, 2.0], [1.5, 0.5, 2.0], [1.5, 1.5, 2.0], [0.5, 1.5, 2.0]]).unwrap();
        let inner = (0..m.mesh().face_count())
            .find(|&f| m.mesh().face_vertices(f).len() == 4 && m.mesh().face_normal(f)[2] > 0.9 && m.mesh().face_holes(f).is_empty())
            .unwrap();
        let floor = m.push_pull(inner, -0.5).unwrap();
        let (mut t, _) = with(Tool::PushPull);
        let on_floor = Cursor {
            origin: [1.0, 1.0, 10.0],
            dir: [0.0, 0.0, -1.0],
            hit: Some(Hit {
                point: [1.0, 1.0, 1.5],
                plane: Plane::from_point_normal([1.0, 1.0, 1.5], [0.0, 0.0, 1.0]).unwrap(),
                face: Some(floor),
                line: None,
                instance: None,
                snap: Snap::OnFace,
            }),
        };
        t.click(&mut m, &on_floor).unwrap();
        (m, t)
    }

    /// The mouse seen from the side at height `z`: the pocket's floor is dragged to that height (by `z` less 1.5).
    fn from_the_side(z: f64) -> Cursor {
        Cursor { origin: [1.0, -10.0, z], dir: [0.0, 1.0, 0.0], hit: None }
    }

    #[test]
    fn a_push_dragged_to_a_refused_distance_says_why() {
        let (m, mut t) = pushing_a_pocket_floor();
        // down 0.5: a deeper pocket, shown, nothing refused
        t.hover(&from_the_side(1.0));
        assert!(t.preview_mesh(&m).is_some());
        assert_eq!(t.refusal(), None);
        // down 5, out through the bottom: no preview, and the reason for the status bar
        t.hover(&from_the_side(-3.5));
        assert!(t.preview_mesh(&m).is_none());
        let why = t.refusal().expect("a reason to show").to_string();
        assert!(why.contains(&daedalus_core::TopologyError::PushedThrough.to_string()), "{why}");
        // back to a distance that works: the reason goes
        t.hover(&from_the_side(1.0));
        assert!(t.preview_mesh(&m).is_some());
        assert_eq!(t.refusal(), None);
        // and with the push given up
        t.hover(&from_the_side(-3.5));
        t.preview_mesh(&m);
        assert!(t.refusal().is_some());
        t.cancel();
        assert_eq!(t.refusal(), None);
    }

    #[test]
    fn a_push_that_stays_refused_builds_the_view_again_only_when_first_refused() {
        let (m, mut t) = pushing_a_pocket_floor();
        // a deeper pocket follows the mouse
        assert!(t.hover_preview(&m, &from_the_side(1.0)));
        // out through the bottom: the last preview gives way to the model as it is
        assert!(t.hover_preview(&m, &from_the_side(-3.5)));
        // further out, still refused: the view stays as it is, only the reason is found again
        assert!(!t.hover_preview(&m, &from_the_side(-4.0)));
        assert!(t.refusal().is_some());
        // back to a pocket: its preview is drawn
        assert!(t.hover_preview(&m, &from_the_side(1.0)));
        assert_eq!(t.refusal(), None);
    }

    #[test]
    fn a_push_retyped_after_another_change_takes_nothing_back() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let (mut t, _) = with(Tool::PushPull);
        t.push(&mut m, 0, 3.0).unwrap();
        // made while Push/Pull stays the tool (Entity Info, Edit > Delete Guides... do the same)
        m.add_line([5.0, 0.0, 0.0], [6.0, 0.0, 0.0]).unwrap();
        assert!(t.type_entry(&mut m, "1").is_err());
        assert_eq!(m.mesh().to_mesh().lines.len(), 1, "the line is still there");
        assert!((m.mesh().signed_volume() - 12.0).abs() < 1e-4, "and the push as it was made");
        assert_eq!(t.measurement().1, "", "nothing left to retype");
    }

    #[test]
    fn an_array_after_another_change_is_refused() {
        let (mut t, mut m) = grouped_box();
        t.set_tool(Tool::Move);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.copy = true;
        t.click(&mut m, &ground_hit([3.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        m.undo();
        assert_eq!(m.instances().len(), 1, "the copy taken back");
        assert!(t.type_entry(&mut m, "x4").is_err());
        assert_eq!(m.instances().len(), 1, "no array of a copy that is gone");
    }

    /// The 2 m box of `box_model`, made into a component and selected.
    fn grouped_box() -> (Tools, Model) {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.select(&m, top.hit.unwrap().face, None, false, false, true);
        let g = m.make_group(&t.selected.clone(), &[], true).unwrap();
        t.model_changed();
        t.instances = vec![g];
        (t, m)
    }

    #[test]
    fn move_carries_a_group_whole() {
        let (mut t, mut m) = grouped_box();
        t.set_tool(Tool::Move);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.hover(&ground_hit([0.0, 5.0, 0.0], Snap::Endpoint));
        let (ids, xf, copy) = t.preview_instances().unwrap();
        assert_eq!((ids, xf.origin(), copy), (vec![0], [0.0, 5.0, 0.0], false));
        t.click(&mut m, &ground_hit([0.0, 5.0, 0.0], Snap::Endpoint)).unwrap();
        let (lo, hi) = m.flatten().bounds().unwrap();
        assert_eq!((lo[1], hi[1]), (5.0, 7.0));
        assert_eq!(t.instances, vec![0], "it stays selected");
    }

    #[test]
    fn a_solid_tool_s_first_pick_is_let_go_by_esc_and_by_a_model_change() {
        let (mut t, mut m) = grouped_box();
        t.set_tool(Tool::SolidSubtract);
        t.solid_first = Some(0);
        t.cancel();
        assert!(t.solid_first.is_none(), "Esc lets the first pick go");
        t.solid_first = Some(0);
        m.undo();
        t.model_changed();
        assert!(t.solid_first.is_none(), "after an undo the number may mean another group");
    }

    /// `n` 2 m cube groups in a row along x, each `step` m after the one before; nothing selected.
    fn cube_row(n: usize, step: f64) -> (Tools, Model, Vec<usize>) {
        let mut m = Model::new();
        let mut ids = Vec::new();
        for k in 0..n {
            let f = m.add_rectangle([k as f64 * step, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
            m.push_pull(f, 2.0).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            ids.push(m.make_group(&all, &[], false).unwrap());
        }
        (Tools::default(), m, ids)
    }

    /// Groups `ids` selected as the Select tool does with Ctrl held.
    fn select_groups(t: &mut Tools, m: &Model, ids: &[usize]) {
        for &i in ids {
            t.select(m, None, Some(i), true, false, false);
        }
    }

    fn volume_of(m: &Model) -> f64 {
        daedalus_core::inspect::signed_volume(&m.flatten())
    }

    #[test]
    fn outer_shell_union_and_intersect_take_a_selection_of_two_three_or_four_solids() {
        // 2 m cubes every 0.5 m along x: n of them make one bar 2 + 0.5 (n - 1) m long, and what all n share is a block
        // 2 - 0.5 (n - 1) m long, both 2 x 2 across
        for n in 2..=4 {
            let (joined, shared) = (2.0 + 0.5 * (n - 1) as f64, 2.0 - 0.5 * (n - 1) as f64);
            for (tool, long) in [(Tool::OuterShell, joined), (Tool::SolidUnion, joined), (Tool::SolidIntersect, shared)] {
                let (mut t, mut m, ids) = cube_row(n, 0.5);
                // two or three selected; the click is on the last of them, or (the fourth) on one outside the selection
                select_groups(&mut t, &m, &ids[..n.min(3)]);
                t.set_tool(tool);
                assert!(t.status().starts_with("Click one of the selected solids"), "{}", t.status());
                let msg = t.solid_click(&mut m, ids[n - 1]).unwrap();
                assert!(msg.contains(&format!("{n} solids")) && !msg.starts_with("Couldn't"), "{msg}");
                assert_eq!(m.instances().len(), 1, "{msg}");
                assert_eq!((t.instances.clone(), t.solid_first), (vec![0], None), "the result is selected");
                let v = volume_of(&m);
                assert!((v - long * 4.0).abs() < 1e-9, "{msg}: {v}");
                assert!(m.undo());
                assert_eq!(m.instances().len(), n, "one undo step");
            }
        }
        // with nothing selected, the hint says what a selection of several does
        let mut t = Tools::default();
        for tool in [Tool::OuterShell, Tool::SolidUnion, Tool::SolidIntersect] {
            t.set_tool(tool);
            assert!(t.status().contains("select several first"), "{}", t.status());
        }
    }

    #[test]
    fn subtract_trim_and_split_with_more_than_two_selected_say_so_and_change_nothing() {
        for tool in [Tool::SolidSubtract, Tool::SolidTrim, Tool::SolidSplit] {
            let (mut t, mut m, ids) = cube_row(3, 1.0);
            select_groups(&mut t, &m, &ids);
            t.set_tool(tool);
            assert!(t.status().contains("two solids at a time"), "{}", t.status());
            let state = m.state();
            let msg = t.solid_click(&mut m, ids[1]).unwrap();
            assert!(msg.starts_with(&format!("{} works on two solids at a time", tool.label())) && msg.contains("3 are selected"), "{msg}");
            assert_eq!((m.state(), m.instances().len()), (state, 3), "nothing changed");
            assert_eq!((t.instances.clone(), t.solid_first), (ids.clone(), None), "the selection stays");
        }
    }

    #[test]
    fn subtract_with_two_selected_still_takes_one_click_after_the_other() {
        // cubes at x 0..2 and 1..3: the first clicked is taken from the second, leaving 1 x 2 x 2
        let (mut t, mut m, ids) = cube_row(2, 1.0);
        select_groups(&mut t, &m, &ids);
        t.set_tool(Tool::SolidSubtract);
        assert_eq!(t.solid_click(&mut m, ids[0]), None);
        assert_eq!((t.solid_first, t.instances.clone()), (Some(ids[0]), vec![ids[0]]));
        assert_eq!(t.solid_click(&mut m, ids[1]).as_deref(), Some("Made 1 solid group."));
        assert!((volume_of(&m) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn a_selection_with_a_group_that_is_no_solid_names_it_and_changes_nothing() {
        let (mut t, mut m, mut ids) = cube_row(2, 1.0);
        // a lone face, grouped: an open surface
        let f = m.add_rectangle([9.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        ids.push(m.make_group(&[f], &[], false).unwrap());
        let name = m.definition(m.instances()[ids[2]].def).unwrap().name.clone();
        select_groups(&mut t, &m, &ids);
        for tool in [Tool::OuterShell, Tool::SolidUnion, Tool::SolidIntersect] {
            t.set_tool(tool);
            let state = m.state();
            let msg = t.solid_click(&mut m, ids[0]).unwrap();
            assert!(msg.starts_with(&format!("Couldn't use {}: {name} isn't a closed solid", tool.label())), "{msg}");
            assert_eq!((m.state(), m.instances().len()), (state, 3), "nothing changed");
            assert_eq!(t.instances, ids, "the selection stays, to be put right");
        }
    }

    #[test]
    fn intersect_over_a_selection_that_shares_nothing_keeps_the_selection() {
        // 2 m cubes at x 0, 2.5 and 5: none overlaps the next
        let (mut t, mut m, ids) = cube_row(3, 2.5);
        select_groups(&mut t, &m, &ids);
        t.set_tool(Tool::SolidIntersect);
        let state = m.state();
        let msg = t.solid_click(&mut m, ids[0]).unwrap();
        assert!(msg.starts_with("Couldn't use Intersect: there's no space that all the solids share."), "{msg}");
        assert_eq!((m.state(), t.instances.clone(), t.solid_first), (state, ids, None), "nothing changed");
    }

    #[test]
    fn split_twice_in_a_row_takes_the_next_click_as_a_new_first_pick() {
        // 2 m cubes at x 0, 1.5 and 3: the first two split into parts at x 0..1.5, 1.5..2 and 2..3.5, left selected
        let (mut t, mut m, ids) = cube_row(3, 1.5);
        t.set_tool(Tool::SolidSplit);
        assert_eq!(t.solid_click(&mut m, ids[0]), None);
        assert_eq!(t.solid_click(&mut m, ids[1]).as_deref(), Some("Made 3 solid groups."));
        assert_eq!(t.instances.len(), 3, "the parts are selected");
        assert!(!t.status().contains("two solids at a time"), "{}", t.status());
        // the third cube, untouched, is the first group now: a click on it starts the next Split
        assert_eq!(t.solid_click(&mut m, 0), None);
        assert_eq!((t.solid_first, t.instances.clone()), (Some(0), vec![0]));
        // the part at x 2..3.5 overlaps it at 3..3.5
        let corner = |m: &Model, i: usize| m.instances()[i].xf.apply([0.0; 3]);
        let part = (1..m.instances().len()).find(|&i| (corner(&m, i)[0] - 2.0).abs() < 1e-9).unwrap();
        assert_eq!(t.solid_click(&mut m, part).as_deref(), Some("Made 3 solid groups."));
        assert_eq!((m.instances().len(), t.instances.len()), (5, 3));
        // nothing lost or doubled: 1.5 + 0.5 + 1 + 0.5 + 1.5 m along x, 2 x 2 across
        assert!((volume_of(&m) - 20.0).abs() < 1e-9, "{}", volume_of(&m));
        // a group added to the parts by hand makes it a selection the user made, of four
        select_groups(&mut t, &m, &[0]);
        let msg = t.solid_click(&mut m, 0).unwrap();
        assert!(msg.contains("4 are selected"), "{msg}");
    }

    #[test]
    fn convert_to_sheet_metal_s_picks_go_with_another_tool_and_with_any_change_to_the_model() {
        let (mut t, mut m) = grouped_box();
        let pick = |t: &mut Tools| t.sheet.convert = Some((0, Some([0.0, 0.0, 0.01]), vec![[0.01, 0.0, 0.0]]));
        t.set_tool(Tool::SheetConvert);
        pick(&mut t);
        t.set_tool(Tool::SheetConvert);
        assert!(t.sheet.convert.is_some(), "Convert taken again keeps what is picked");
        for tool in [Tool::Fold, Tool::Select] {
            pick(&mut t);
            t.set_tool(tool);
            assert!(t.sheet.convert.is_none(), "{tool:?} lets it go");
        }
        // the picked solid deleted while Convert is under way (Delete, as every edit, undo and redo, calls model_changed)
        t.set_tool(Tool::SheetConvert);
        pick(&mut t);
        m.erase_all(&[], &[], &[0]).unwrap();
        t.model_changed();
        assert!(t.sheet.convert.is_none(), "its number may mean another solid now");
    }

    #[test]
    fn the_fold_tool_s_first_point_goes_with_any_tool_and_with_any_change_to_the_model() {
        let (mut t, mut m) = grouped_box();
        for tool in [Tool::Fold, Tool::SheetConvert, Tool::Select] {
            t.sheet.fold_first = Some((0, [0.0, 10.0, 0.0]));
            t.set_tool(tool);
            assert!(t.sheet.fold_first.is_none(), "{tool:?} starts the line again");
        }
        t.set_tool(Tool::Fold);
        t.sheet.fold_first = Some((0, [0.0, 10.0, 0.0]));
        m.undo();
        t.model_changed();
        assert!(t.sheet.fold_first.is_none(), "after an undo the number may mean another part");
    }

    #[test]
    fn esc_lets_go_of_convert_to_sheet_metal_s_picks_and_the_fold_tool_s_first_point() {
        let (mut t, _) = grouped_box();
        t.set_tool(Tool::SheetConvert);
        t.sheet.convert = Some((0, Some([0.0, 0.0, 0.01]), vec![[0.01, 0.0, 0.0]]));
        t.cancel();
        assert!(t.sheet.convert.is_none(), "the next click picks the face that stays put again");
        t.set_tool(Tool::Fold);
        t.sheet.fold_first = Some((0, [0.0, 10.0, 0.0]));
        t.cancel();
        assert!(t.sheet.fold_first.is_none(), "the next click starts the line again");
    }

    #[test]
    fn ctrl_move_copies_then_x4_makes_an_array() {
        let (mut t, mut m) = grouped_box();
        t.set_tool(Tool::Move);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.copy = true;
        t.click(&mut m, &ground_hit([3.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        assert_eq!(m.instances().len(), 2);
        assert_eq!(t.instances, vec![1], "the copy is selected");
        assert!(t.can_array());
        t.type_entry(&mut m, "x4").unwrap();
        assert_eq!(m.instances().len(), 5, "the original and four copies, as SketchUp counts x4");
        let (_, hi) = m.flatten().bounds().unwrap();
        assert!((hi[0] - 14.0).abs() < 1e-4, "{hi:?}");
        m.undo();
        assert_eq!(m.instances().len(), 2, "the array is one undo step");
    }

    #[test]
    fn divide_puts_copies_between() {
        let (mut t, mut m) = grouped_box();
        t.set_tool(Tool::Move);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.copy = true;
        t.click(&mut m, &ground_hit([9.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.type_entry(&mut m, "/3").unwrap();
        let mut xs: Vec<f64> = m.instances().iter().map(|i| i.xf.origin()[0]).collect();
        xs.sort_by(f64::total_cmp);
        assert_eq!(xs, vec![0.0, 3.0, 6.0, 9.0]);
    }

    #[test]
    fn copying_loose_faces_with_ctrl() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let mut t = Tools { selected: vec![f], ..Tools::default() };
        t.set_tool(Tool::Move);
        t.click(&mut m, &ground_hit([0.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.copy = true;
        t.hover(&ground_hit([2.0, 0.0, 0.0], Snap::Endpoint));
        assert_eq!(t.preview_mesh(&m).unwrap().face_count(), 2, "the copy is shown beside the original");
        t.click(&mut m, &ground_hit([2.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        assert_eq!(m.mesh().face_count(), 2);
        assert_eq!(t.selected, vec![1]);
    }

    #[test]
    fn a_group_is_picked_whole_and_erased() {
        let (mut t, mut m) = grouped_box();
        t.model_changed();
        let on_group = Cursor {
            hit: Some(Hit {
                point: [1.0, 1.0, 2.0],
                plane: Plane::ground(),
                face: None,
                line: None,
                instance: Some(0),
                snap: Snap::OnFace,
            }),
            ..ground_hit([1.0, 1.0, 2.0], Snap::OnFace)
        };
        t.click(&mut m, &on_group).unwrap();
        assert_eq!((t.selected.len(), t.instances.clone()), (0, vec![0]));
        t.set_tool(Tool::Eraser);
        t.click(&mut m, &on_group).unwrap();
        assert!(m.instances().is_empty());
    }

    #[test]
    fn text_on_a_face_starts_with_its_area() {
        let (mut m, top) = box_model();
        let (mut t, _) = with(Tool::Text);
        t.click(&mut m, &top).unwrap();
        t.click(&mut m, &ground_hit([4.0, 4.0, 0.0], Snap::Ground)).unwrap();
        let l = &m.notes().labels[0];
        assert_eq!(l.text, "4.00 m²");
        assert_eq!((l.point, l.at), ([1.0, 1.0, 2.0], [4.0, 4.0, 0.0]));
        assert_eq!(t.edit_label, Some(0), "the viewer opens it for typing");
        // at a corner it gives the position
        t.click(&mut m, &ground_hit([2.0, 0.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([3.0, 0.0, 0.0], Snap::Ground)).unwrap();
        assert_eq!(m.notes().labels[1].text, "(2 m, 0 m, 0 m)");
    }

    #[test]
    fn text_in_empty_space_is_screen_text_tied_to_nothing_in_the_model() {
        let (mut m, top) = box_model();
        let (mut t, _) = with(Tool::Text);
        let sky = Cursor { origin: [0.0; 3], dir: [0.0, 0.0, 1.0], hit: None };
        let ground = ground_hit([4.0, 4.0, 0.0], Snap::Ground);
        assert!(t.makes_screen_text(&sky) && t.makes_screen_text(&ground), "the sky and the bare ground are empty space");
        assert!(!t.makes_screen_text(&top), "a face is something to point at");
        assert!(!t.makes_screen_text(&ground_hit([2.0, 0.0, 0.0], Snap::Endpoint)), "so is a corner");
        let on = |line, instance| Cursor { hit: ground.hit.map(|h| Hit { line, instance, ..h }), ..ground };
        assert!(!t.makes_screen_text(&on(Some(0), None)), "and a line lying on the ground");
        assert!(!t.makes_screen_text(&on(None, Some(0))), "and a group");
        let before = m.flatten();
        t.add_screen_text(&mut m, 0.25, 1.5);
        let n = m.notes();
        assert!(n.labels.is_empty(), "no leader text, no model point");
        assert_eq!((n.screen_texts[0].x, n.screen_texts[0].y, n.screen_texts[0].text.as_str()), (0.25, 1.0, "Enter text"));
        assert_eq!(t.edit_screen_text, Some(0), "the viewer opens it for typing");
        assert_eq!(m.flatten(), before, "it is no geometry");
        // another tool's click in empty space makes none
        let (other, _) = with(Tool::Line);
        assert!(!other.makes_screen_text(&sky));
        // and a Text click already under way (the second, placing the words) does not
        t.click(&mut m, &top).unwrap();
        assert!(!t.makes_screen_text(&sky));
    }

    #[test]
    fn text_emptied_before_another_is_typed_into_keeps_the_other_s_number_right() {
        use TextRef::{Model, Screen};
        assert_eq!(Model(3).after_taking_out(Some(Model(1))), Some(Model(2)));
        assert_eq!(Model(1).after_taking_out(Some(Model(3))), Some(Model(1)));
        assert_eq!(Screen(2).after_taking_out(Some(Model(0))), Some(Screen(2)), "the other list is not moved");
        assert_eq!(Screen(2).after_taking_out(Some(Screen(2))), None, "the text itself was taken out");
        assert_eq!(Model(0).after_taking_out(None), Some(Model(0)));
    }

    #[test]
    fn the_mouse_is_on_text_inside_the_box_its_words_fill() {
        let at = (400.0, 300.0);
        let on = |text: &str, size: f32, dx: f32, dy: f32, ppp: f32| on_text(text, size, at, (at.0 + dx, at.1 + dy), ppp);
        assert!(on("Enter text", SCREEN_TEXT_FONT, 0.0, 0.0, 1.0), "its middle");
        assert!(on("Enter text", SCREEN_TEXT_FONT, -45.0, 10.0, 1.0), "the start of its words");
        assert!(!on("Enter text", SCREEN_TEXT_FONT, 80.0, 0.0, 1.0), "past their end");
        assert!(!on("Enter text", SCREEN_TEXT_FONT, 0.0, 25.0, 1.0), "below its line");
        // a second line makes it taller, a longer line wider
        assert!(on("Enter\ntext", SCREEN_TEXT_FONT, 0.0, 25.0, 1.0));
        assert!(on("Enter some longer text", SCREEN_TEXT_FONT, 80.0, 0.0, 1.0));
        // smaller words (text with a leader) fill a smaller box; two pixels to a point make it twice as big
        assert!(!on("Enter text", LABEL_FONT, 45.0, 0.0, 1.0));
        assert!(on("Enter text", LABEL_FONT, 45.0, 0.0, 2.0));
    }

    #[test]
    fn screen_text_dragged_with_select_follows_the_mouse_and_lands_as_one_undo_step() {
        let (mut t, mut m) = with(Tool::Text);
        t.add_screen_text(&mut m, 0.25, 0.5);
        t.set_tool(Tool::Select);
        let place = |m: &Model| (m.notes().screen_texts[0].x, m.notes().screen_texts[0].y);
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
        assert!(t.holds_text() && t.text_pressed());
        assert_eq!(t.status(), "Let go where the text should go. Press Esc to put it back.");
        // while dragged it is drawn as far from where it was as the mouse went, kept inside the view; the model waits
        assert_eq!(t.held_text_at(mouse(512.0, 384.0)), Some((0, TextAt::Screen([0.5, 0.75]))));
        assert_eq!(t.held_text_at(mouse(5000.0, -50.0)), Some((0, TextAt::Screen([1.0, 0.0]))));
        assert_eq!(place(&m), (0.25, 0.5));
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), true));
        assert!(!t.holds_text() && !t.text_pressed());
        assert_eq!(place(&m), (0.5, 0.75));
        // dragged away and back again: nothing changed, so no undo step
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(512.0, 384.0)));
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), true));
        // a drag that did not start on text is Select's box
        assert!(!t.press_text(&m, None, mouse(100.0, 100.0)));
        assert!(!t.release_text(&mut m, mouse(300.0, 300.0), true));
        // one undo step: undo puts it back, and the step before it takes the text out
        assert!(m.undo());
        assert_eq!(place(&m), (0.25, 0.5));
        assert!(m.undo() && m.notes().screen_texts.is_empty() && !m.can_undo());
    }

    #[test]
    fn screen_text_let_go_during_a_drag_takes_the_rest_of_the_press_with_it() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::Text);
        t.add_screen_text(&mut m, 0.25, 0.5);
        let place = |m: &Model| (m.notes().screen_texts[0].x, m.notes().screen_texts[0].y);
        let face: Vec<usize> = top.hit.and_then(|h| h.face).into_iter().collect();
        // Esc: the text goes back and the selection stays; the release is neither Select's box nor its click
        t.set_tool(Tool::Select);
        t.select(&m, face.first().copied(), None, false, false, false);
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
        t.cancel();
        assert!(!t.holds_text() && t.text_pressed());
        assert_eq!(t.selected, face, "Esc lets go of the text, nothing else");
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), true));
        assert!(!t.text_pressed());
        assert_eq!(place(&m), (0.25, 0.5));
        // an undo (the text's number may mean another text then) and another tool let go of it the same way
        let let_go: [fn(&mut Tools); 2] = [Tools::model_changed, |t| t.set_tool(Tool::Line)];
        for let_go in let_go {
            t.set_tool(Tool::Select);
            assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
            let_go(&mut t);
            assert!(!t.holds_text());
            assert!(t.release_text(&mut m, mouse(512.0, 384.0), true), "the release is still the text's");
            assert_eq!(place(&m), (0.25, 0.5));
        }
        // Move carrying it: Esc between the press that puts it down and its release puts it back, and the release does
        // nothing more
        t.set_tool(Tool::Move);
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
        assert!(t.release_text(&mut m, mouse(256.0, 256.0), false));
        assert!(t.press_text(&m, None, mouse(512.0, 384.0)));
        t.cancel();
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), false));
        assert!(!t.holds_text() && !t.text_pressed());
        assert_eq!(place(&m), (0.25, 0.5));
        // the next press is a new one: off the text, its release is the tool's
        assert!(!t.press_text(&m, None, mouse(512.0, 384.0)));
        assert!(!t.release_text(&mut m, mouse(512.0, 384.0), false));
    }

    #[test]
    fn screen_text_clicked_with_move_is_carried_to_the_next_click() {
        let (mut m, top) = box_model();
        let mut t = Tools::default();
        t.set_tool(Tool::Text);
        t.add_screen_text(&mut m, 0.25, 0.5);
        let place = |m: &Model| (m.notes().screen_texts[0].x, m.notes().screen_texts[0].y);
        // Select: a click lets go of it where it was, and is Select's own click (a double-click types into it)
        t.set_tool(Tool::Select);
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
        assert!(!t.release_text(&mut m, mouse(257.0, 256.0), false));
        assert!(!t.holds_text());
        assert_eq!(place(&m), (0.25, 0.5));
        // Move: a click picks it up, it follows the mouse, and the next click puts it down
        t.set_tool(Tool::Move);
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(256.0, 256.0)));
        assert!(t.release_text(&mut m, mouse(256.0, 256.0), false));
        assert!(t.holds_text() && !t.text_pressed());
        assert_eq!(t.status(), "Click where the text should go. Press Esc to put it back.");
        t.hover(&top);
        assert!(t.highlight().is_empty(), "the face under the mouse is not lit as what Move would take");
        assert_eq!(t.held_text_at(mouse(512.0, 384.0)), Some((0, TextAt::Screen([0.5, 0.75]))));
        assert!(t.press_text(&m, None, mouse(512.0, 384.0)), "the next press is the click that puts it down");
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), false));
        assert!(!t.holds_text());
        assert_eq!(place(&m), (0.5, 0.75));
        assert_eq!(t.highlight(), top.hit.and_then(|h| h.face).into_iter().collect::<Vec<_>>(), "and once it is down, it is again");
        // Esc while it is carried puts it back
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(512.0, 384.0)));
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), false));
        t.cancel();
        assert!(!t.holds_text());
        assert_eq!(place(&m), (0.5, 0.75));
        // so does an undo (its number may mean another text then)
        assert!(t.press_text(&m, Some(TextRef::Screen(0)), mouse(512.0, 384.0)));
        assert!(t.release_text(&mut m, mouse(512.0, 384.0), false));
        t.model_changed();
        assert!(!t.holds_text());
        // halfway through moving the box, a press is the move's own second click
        t.click(&mut m, &top).unwrap();
        assert!(t.is_busy() && !t.press_text(&m, Some(TextRef::Screen(0)), mouse(512.0, 384.0)));
        // no other tool takes hold of it, and a text that is not there cannot be held
        t.set_tool(Tool::Line);
        assert!(!t.press_text(&m, Some(TextRef::Screen(0)), mouse(512.0, 384.0)));
        t.set_tool(Tool::Move);
        assert!(!t.press_text(&m, Some(TextRef::Screen(1)), mouse(512.0, 384.0)));
    }

    /// The box of `box_model` with text pointing at the middle of its top, its words at (4, 4) on the ground.
    fn box_with_leader_text() -> (Model, Cursor, Tools) {
        let (mut m, top) = box_model();
        let (mut t, _) = with(Tool::Text);
        t.click(&mut m, &top).unwrap();
        t.click(&mut m, &ground_hit([4.0, 4.0, 0.0], Snap::Ground)).unwrap();
        (m, top, t)
    }

    #[test]
    fn leader_text_moved_with_move_takes_its_words_and_keeps_its_point() {
        let (mut m, _, mut t) = box_with_leader_text();
        let label = |m: &Model| (m.notes().labels[0].point, rounded(m.notes().labels[0].at));
        let held = |t: &Tools, p: Pointer| match t.held_text_at(p) {
            Some((0, TextAt::Model(at))) => Some(rounded(at)),
            _ => None,
        };
        let words = Some(TextRef::Model(0));
        // a click picks its words up (drawn at pixel (400, 112)); they follow the mouse, and the next click puts them down,
        // as one undo step
        t.set_tool(Tool::Move);
        assert!(t.press_text(&m, words, mouse(400.0, 112.0)));
        assert!(t.release_text(&mut m, mouse(400.0, 112.0), false));
        assert!(t.holds_text() && !t.text_pressed());
        assert_eq!(t.status(), "Click where the text should go. Press Esc to put it back.");
        assert_eq!(held(&t, mouse(500.0, 212.0)), Some([5.0, 3.0, 0.0]));
        assert_eq!(label(&m), ([1.0, 1.0, 2.0], [4.0, 4.0, 0.0]), "the model waits");
        assert!(t.press_text(&m, None, mouse(500.0, 212.0)));
        assert!(t.release_text(&mut m, mouse(500.0, 212.0), false));
        assert!(!t.holds_text());
        assert_eq!(label(&m), ([1.0, 1.0, 2.0], [5.0, 3.0, 0.0]), "the words moved, the point they point at did not");
        // dragged with Move or Select, they land where the mouse lets go, as far from where they were as it went
        for tool in [Tool::Move, Tool::Select] {
            t.set_tool(tool);
            assert!(t.press_text(&m, words, mouse(500.0, 212.0)));
            assert_eq!(t.status(), "Let go where the text should go. Press Esc to put it back.");
            assert!(t.release_text(&mut m, mouse(450.0, 262.0), true));
            assert_eq!(label(&m), ([1.0, 1.0, 2.0], [4.5, 2.5, 0.0]), "{tool:?}");
            assert!(m.undo());
        }
        // dragged away and back again, or picked up and put down at the same place: nothing changed, so no undo step
        assert!(t.press_text(&m, words, mouse(500.0, 212.0)));
        assert!(t.release_text(&mut m, mouse(500.0, 212.0), true));
        t.set_tool(Tool::Move);
        assert!(t.press_text(&m, words, mouse(497.0, 215.0)));
        assert!(t.release_text(&mut m, mouse(497.0, 215.0), false));
        assert!(t.press_text(&m, None, mouse(497.0, 215.0)));
        assert!(t.release_text(&mut m, mouse(497.0, 215.0), false));
        // Esc while they are carried puts them back
        assert!(t.press_text(&m, words, mouse(500.0, 212.0)));
        assert!(t.release_text(&mut m, mouse(500.0, 212.0), false));
        t.cancel();
        assert!(!t.holds_text());
        assert_eq!(label(&m), ([1.0, 1.0, 2.0], [5.0, 3.0, 0.0]));
        // one undo step for the move: undo puts the words back, and the step before it takes the text out
        assert!(m.undo());
        assert_eq!(label(&m), ([1.0, 1.0, 2.0], [4.0, 4.0, 0.0]));
        assert!(m.undo() && m.notes().labels.is_empty());
        // text that is not there cannot be held
        assert!(!t.press_text(&m, words, mouse(400.0, 112.0)));
    }

    #[test]
    fn leader_words_carried_by_move_stay_by_the_mouse_when_the_view_is_turned_or_zoomed() {
        let (mut m, _, mut t) = box_with_leader_text();
        let from = m.notes().labels[0].at;
        // picked up looking straight down, the mouse 10 pixels right of their middle
        t.set_tool(Tool::Move);
        let grab = mouse(410.0, 112.0);
        assert!(t.press_text(&m, Some(TextRef::Model(0)), grab));
        assert!(t.release_text(&mut m, grab, false));
        // the view is turned to look along the ground from low down, then zoomed in: wherever the mouse goes, the words are
        // drawn 10 pixels left of it, as far ahead of the eye as where they started
        let mut low = grab.camera;
        low.ortho = false;
        low.front();
        low.pitch = 0.05;
        let mut nearer = low;
        nearer.zoom(3.0, None);
        let mut last = None;
        for camera in [low, nearer] {
            let (x, y) = camera.project(DVec3::from(from), 1024.0, 512.0).unwrap();
            let p = Pointer { at: (x + 60.0, y - 40.0), view: (1024.0, 512.0), camera };
            let Some((0, TextAt::Model(at))) = t.held_text_at(p) else { panic!("the words are held") };
            let drawn = camera.project(DVec3::from(at), 1024.0, 512.0).unwrap();
            assert!((drawn.0 - (x + 50.0)).abs() < 0.01 && (drawn.1 - (y - 40.0)).abs() < 0.01, "{drawn:?}");
            let ahead = |q: [f64; 3]| (DVec3::from(q) - camera.eye()).dot((camera.target - camera.eye()).normalize());
            assert!((ahead(at) - ahead(from)).abs() < 1e-9, "{at:?} is as far ahead as {from:?}");
            assert!(dist(at, from) < 1.0, "{at:?} stays near {from:?}");
            last = Some((p, at));
        }
        // the next click puts them down where they were drawn
        let (p, at) = last.unwrap();
        assert!(t.press_text(&m, None, p));
        assert!(t.release_text(&mut m, p, false));
        assert_eq!((m.notes().labels[0].point, m.notes().labels[0].at), ([1.0, 1.0, 2.0], at));
    }

    #[test]
    fn move_lights_the_text_under_the_mouse_and_not_the_face_or_group_behind_it() {
        let (mut m, top, mut t) = box_with_leader_text();
        t.add_screen_text(&mut m, 0.5, 0.5);
        let face: Vec<usize> = top.hit.and_then(|h| h.face).into_iter().collect();
        t.set_tool(Tool::Move);
        t.hover(&top);
        assert_eq!((t.highlight(), t.lit_text()), (face.clone(), None), "off text, Move lights the face it would take");
        for text in [TextRef::Screen(0), TextRef::Model(0)] {
            t.hover_text(Some(text));
            t.hover(&top);
            assert!(t.highlight().is_empty(), "the face behind {text:?} is not lit");
            assert_eq!(t.lit_text(), Some(text), "the text is: a press takes it");
        }
        t.hover_text(None);
        assert_eq!((t.highlight(), t.lit_text()), (face.clone(), None), "the mouse is off the text again");
        // with a selection, Move moves that from wherever the press is, as in SketchUp: the selection stays lit, and the
        // text under the mouse is neither lit nor taken
        t.select(&m, face.first().copied(), None, false, false, false);
        for text in [TextRef::Screen(0), TextRef::Model(0)] {
            t.hover_text(Some(text));
            assert_eq!((t.highlight(), t.lit_text()), (face.clone(), None), "{text:?}");
            assert!(!t.press_text(&m, Some(text), mouse(400.0, 112.0)), "{text:?}");
            assert!(!t.release_text(&mut m, mouse(400.0, 112.0), false), "the release is Move's click");
        }
        // text being moved is lit, not the text it passes over
        t.selected.clear();
        assert!(t.press_text(&m, Some(TextRef::Model(0)), mouse(400.0, 112.0)));
        assert!(t.release_text(&mut m, mouse(400.0, 112.0), false));
        assert_eq!(t.lit_text(), Some(TextRef::Model(0)));
        t.cancel();
        // halfway through a move a press is the move's, so the text is not lit; nor after an undo, until the mouse moves
        t.hover_text(None);
        t.click(&mut m, &top).unwrap();
        t.hover_text(Some(TextRef::Screen(0)));
        assert!(t.lit_text().is_none());
        t.cancel();
        assert_eq!(t.lit_text(), Some(TextRef::Screen(0)));
        t.model_changed();
        assert!(t.lit_text().is_none());
        // Rotate and Select take no text: Rotate lights the face behind it, Select only what is selected
        t.set_tool(Tool::Rotate);
        t.hover_text(Some(TextRef::Screen(0)));
        t.hover(&top);
        assert_eq!((t.highlight(), t.lit_text()), (face, None));
        t.set_tool(Tool::Select);
        t.hover_text(Some(TextRef::Screen(0)));
        assert_eq!(t.lit_text(), None);
        // a group behind the text is not lit either
        let (mut t, _) = grouped_box();
        t.instances.clear();
        let on_group = Cursor { hit: top.hit.map(|h| Hit { face: None, instance: Some(0), ..h }), ..top };
        t.set_tool(Tool::Move);
        t.hover(&on_group);
        assert_eq!(t.highlight_instances(), vec![0]);
        t.hover_text(Some(TextRef::Screen(0)));
        assert!(t.highlight_instances().is_empty());
    }

    #[test]
    fn three_d_text_is_placed_as_a_solid_group() {
        let mut m = Model::new();
        let mut t = Tools::default();
        t.begin_text3d("Hi", 0.3, Some(0.05), None).unwrap();
        t.hover(&ground_hit([1.0, 1.0, 0.0], Snap::Ground));
        assert!(!t.preview_lines().is_empty(), "the outlines follow the mouse");
        t.click(&mut m, &ground_hit([1.0, 1.0, 0.0], Snap::Ground)).unwrap();
        assert_eq!(m.instances().len(), 1);
        assert_eq!(t.instances, vec![0]);
        let flat = m.flatten();
        let (lo, hi) = flat.bounds().unwrap();
        assert!((lo[2] - 0.0).abs() < 1e-5 && (hi[2] - 0.05).abs() < 1e-5, "{lo:?} {hi:?}");
        assert!(lo[0] >= 0.99 && lo[1] >= 0.99, "it starts at the point clicked");
        assert!(daedalus_core::HalfEdgeMesh::from_mesh(&flat).unwrap().is_closed());
        assert!(t.begin_text3d("   ", 0.3, None, None).is_err());
    }

    #[test]
    fn the_axes_tool_turns_the_drawing_axes() {
        let mut m = Model::new();
        let (mut t, _) = with(Tool::Axes);
        t.click(&mut m, &ground_hit([1.0, 1.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([1.0, 3.0, 0.0], Snap::Endpoint)).unwrap();
        t.click(&mut m, &ground_hit([0.0, 1.5, 0.0], Snap::Ground)).unwrap();
        let a = m.notes().axes;
        assert_eq!(a.origin, [1.0, 1.0, 0.0]);
        assert_eq!(a.dirs[0], [0.0, 1.0, 0.0], "red along the old green");
        assert!((a.dirs[1][0] + 1.0).abs() < 1e-6, "green square to it, toward the click");
        assert!((a.dirs[2][2] - 1.0).abs() < 1e-6, "blue still up");
        assert_eq!(t.tool, Tool::Select);
        // a move now locks onto the new red axis
        t.axes = a;
        let lock = ray_axis_lock([1.0, 1.0, 0.0], &Cursor { origin: [1.0, 4.0, 10.0], dir: [0.0, 0.0, -1.0], hit: None }, &a.dirs);
        assert_eq!(lock.map(|l| l.1), Some(0));
        m.undo();
        assert!(m.notes().axes.is_default(), "placing the axes is undone like an edit");
    }

    #[test]
    fn typing_a_distance_chamfers_or_fillets_the_picked_edges() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let mesh = m.mesh().to_mesh();
        let at = |p: [f64; 3]| mesh.positions.iter().position(|&q| q == p).unwrap() as u32;
        let edge = [at([1.0, 0.0, 0.0]), at([1.0, 0.0, 1.0])];
        let mut t = Tools::default();
        t.set_tool(Tool::Chamfer);
        assert!(t.type_entry(&mut m, "0.2").unwrap_err().contains("click the edges"));
        t.select_edge(edge, true, true);
        t.type_entry(&mut m, "0.2").unwrap();
        assert!((m.mesh().signed_volume() - 0.98).abs() < 1e-12);
        assert!(t.edges.is_empty(), "the selection goes with the change");
        assert!(m.undo());
        t.set_tool(Tool::Fillet);
        t.type_entry(&mut m, "12s").unwrap();
        assert_eq!(t.fillet_segments, 12);
        assert!(t.type_entry(&mut m, "99s").is_err());
        t.select_edge(edge, true, true);
        t.type_entry(&mut m, "0.2").unwrap();
        assert_eq!(m.mesh().face_count(), 6 + 12);
        // too large: refused by name, the model and the picked edges stay as they were
        assert!(m.undo());
        t.select_edge(edge, true, true);
        let err = t.type_entry(&mut m, "3").unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert_eq!(t.edges.len(), 1);
        assert_eq!(m.mesh().face_count(), 6);
        // the same edge clicked again lets go
        t.select_edge(edge, true, true);
        assert!(t.edges.is_empty());
    }

    #[test]
    fn the_edges_at_a_corner_are_picked_together_as_the_hint_says() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let mesh = m.mesh().to_mesh();
        let at = |p: [f64; 3]| mesh.positions.iter().position(|&q| q == p).unwrap() as u32;
        let corner = at([1.0, 0.0, 1.0]);
        let edges = [[corner, at([0.0, 0.0, 1.0])], [corner, at([1.0, 1.0, 1.0])], [corner, at([1.0, 0.0, 0.0])]];
        let mut t = Tools::default();
        // three strips and the corner: a triangle, or a piece of a ball in 8 x 8 triangles
        for (tool, faces) in [(Tool::Chamfer, 6 + 3 + 1), (Tool::Fillet, 6 + 3 * 8 + 8 * 8)] {
            t.set_tool(tool);
            assert!(t.status().contains("If edges meet at a corner, choose them together."), "{}", t.status());
            for e in edges {
                t.select_edge(e, true, true);
            }
            t.type_entry(&mut m, "0.2").unwrap();
            assert_eq!(m.mesh().face_count(), faces);
            assert!(m.mesh().is_closed());
            assert!(m.undo());
        }
    }
}
