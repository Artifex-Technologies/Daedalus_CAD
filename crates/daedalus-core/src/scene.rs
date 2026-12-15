//! Groups and components, as SketchUp has them: geometry kept apart from the rest, so it does not stick to what it touches,
//! and can be moved, turned and copied as one thing.
//!
//! A [`Definition`] holds geometry (and placed instances of other definitions) in its own coordinates. An [`Instance`] places
//! a definition with a transform. A group is a definition placed once and copied when its instance is copied; a component's
//! copies share their definition, so editing one edits all of them. The model's own loose geometry is the root [`Context`].
//!
//! Notes that are not geometry (guides, dimensions, text, the section plane, the drawing axes) live beside it in [`Notes`].

use crate::Mesh;
use std::collections::HashMap;

/// An affine transform, three rows of a 4x4 matrix: `p' = M * [p, 1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xform(pub [[f64; 4]; 3]);

impl Default for Xform {
    fn default() -> Self {
        Xform::IDENTITY
    }
}

impl Xform {
    pub const IDENTITY: Xform = Xform([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]);

    pub fn translation(d: [f64; 3]) -> Xform {
        Xform([[1.0, 0.0, 0.0, d[0]], [0.0, 1.0, 0.0, d[1]], [0.0, 0.0, 1.0, d[2]]])
    }

    /// The reflection across the plane through `point` with the (any length) `normal`: each point goes to the same distance on
    /// the other side. Its determinant is -1, so what it carries is turned inside out unless its faces are turned round (as
    /// [`Mesh::transformed`] does). None for a zero normal.
    pub fn reflection(point: [f64; 3], normal: [f64; 3]) -> Option<Xform> {
        let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        if !len.is_finite() || len < 1e-12 {
            return None;
        }
        let n = normal.map(|c| c / len);
        Some(Xform::from_fn(|p| {
            let d = (p[0] - point[0]) * n[0] + (p[1] - point[1]) * n[1] + (p[2] - point[2]) * n[2];
            [p[0] - 2.0 * d * n[0], p[1] - 2.0 * d * n[1], p[2] - 2.0 * d * n[2]]
        }))
    }

    /// The transform that sends points where `f` does; `f` must be affine (a move, a turn, a scale or a mix of them).
    pub fn from_fn(f: impl Fn([f64; 3]) -> [f64; 3]) -> Xform {
        let o = f([0.0; 3]);
        let cols = [f([1.0, 0.0, 0.0]), f([0.0, 1.0, 0.0]), f([0.0, 0.0, 1.0])];
        let mut m = [[0.0; 4]; 3];
        for r in 0..3 {
            for c in 0..3 {
                m[r][c] = cols[c][r] - o[r];
            }
            m[r][3] = o[r];
        }
        Xform(m)
    }

    pub fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        [0, 1, 2].map(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3])
    }

    /// Where the definition's origin lands.
    pub fn origin(&self) -> [f64; 3] {
        [self.0[0][3], self.0[1][3], self.0[2][3]]
    }

    /// `self` after `other`: the transform that does `other` first, then `self`.
    pub fn after(&self, other: &Xform) -> Xform {
        let (a, b) = (&self.0, &other.0);
        let mut m = [[0.0; 4]; 3];
        for r in 0..3 {
            for c in 0..4 {
                m[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c] + if c == 3 { a[r][3] } else { 0.0 };
            }
        }
        Xform(m)
    }

    pub fn det(&self) -> f64 {
        let m = &self.0;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    /// The transform that undoes this one, or None when it flattens space (a scale of 0).
    pub fn inverse(&self) -> Option<Xform> {
        let d = self.det();
        if d.abs() < 1e-12 {
            return None;
        }
        let m = &self.0;
        let mut inv = [[0.0f64; 4]; 3];
        // the inverse of the 3x3 part, by cofactors
        inv[0][0] = (m[1][1] * m[2][2] - m[1][2] * m[2][1]) / d;
        inv[0][1] = (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / d;
        inv[0][2] = (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / d;
        inv[1][0] = (m[1][2] * m[2][0] - m[1][0] * m[2][2]) / d;
        inv[1][1] = (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / d;
        inv[1][2] = (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / d;
        inv[2][0] = (m[1][0] * m[2][1] - m[1][1] * m[2][0]) / d;
        inv[2][1] = (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / d;
        inv[2][2] = (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / d;
        // and the translation taken back through it
        for row in &mut inv {
            row[3] = -(row[0] * m[0][3] + row[1] * m[1][3] + row[2] * m[2][3]);
        }
        Some(Xform(inv))
    }
}

/// A placed copy's identity: it stays with the copy while its number in its context changes (an edit that erases or adds
/// others), through moves, Mirror and Explode (a group inside the one exploded keeps its own). A copy made of it is new. 0
/// means none yet; [`Scene::identify`] gives such copies new ones. Not saved: a model read from a file gets new ones.
pub type InstanceId = u64;

static NEXT_INSTANCE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A placed copy of a definition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instance {
    pub def: usize,
    pub xf: Xform,
    /// Hidden (Hide on a group or component): not drawn, picked or exported, and refused by the Solid Tools (they still count
    /// a face hidden inside a solid).
    pub hidden: bool,
    /// The layer it is on (an index into `Scene::layers`); a layer switched off hides it like Hide does.
    pub layer: u16,
    /// Its paint (Paint Bucket on a group or component, SketchUp's material on one): the faces and loose lines inside it with
    /// no colour of their own show it, unless a group or component nearer them has paint of its own (None: they show the
    /// paint around it, if any).
    pub paint: Option<crate::Paint>,
    /// Its identity (see [`InstanceId`]).
    pub id: InstanceId,
}

/// Loose geometry and the instances placed among it: the model's top level, or the inside of a definition.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    pub mesh: Mesh,
    pub instances: Vec<Instance>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    pub name: String,
    /// A component (copies share it); otherwise a group (a copy gets its own).
    pub component: bool,
    /// Glue to faces: placed on a face, it stays in that face's plane when moved (SketchUp's "Glue to").
    pub glue: bool,
    /// Cut opening: its footprint (its faces lying flat against a face round it) cuts a hole in that face, as a window does
    /// in a wall.
    pub cut: bool,
    /// Dynamic Components: its attributes (values and formulas; see `dynamic`), shared by its copies.
    pub attributes: Vec<crate::dynamic::Attribute>,
    /// An exact part this definition stands for (a sheet-metal part): its own description, kept as text that the crate which
    /// owns that kind of part reads (`daedalus-sheet`). `ctx` then holds the part's faces, made from it; the core treats them
    /// as any component's.
    pub part: Option<String>,
    /// The section planes placed inside it, in its coordinates: the one cutting (one at most) cuts only what is inside it,
    /// in every copy, as SketchUp's does.
    pub sections: Vec<Section>,
    pub ctx: Context,
}

/// A construction guide: drawn dashed, snapped to, never part of the geometry (SketchUp's guide lines and points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guide {
    Point([f64; 3]),
    /// Through a point, along a unit direction, endless.
    Line([f64; 3], [f64; 3]),
}

/// A dimension: the two points measured and how far the dimension line stands off from them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dimension {
    pub a: [f64; 3],
    pub b: [f64; 3],
    pub offset: [f64; 3],
}

/// Text (the Text tool): `text` shown at `at`, with a leader line to `point` when the two differ.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub point: [f64; 3],
    pub at: [f64; 3],
    pub text: String,
}

/// Screen text (the Text tool clicked in empty space): words fixed to the window, not to anything in the model. `x` and `y` are
/// where its centre is, as fractions of the view's width and height from the top left, so it stays put as the model is orbited.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenText {
    pub x: f64,
    pub y: f64,
    pub text: String,
}

/// A section plane: a point on it and the normal of the side it cuts away; `active` while it cuts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Section {
    pub point: [f64; 3],
    pub normal: [f64; 3],
    pub active: bool,
}

impl Section {
    /// The plane where `xf` puts it: its point carried, its normal kept square to the plane (carried by the transpose of
    /// `xf`'s inverse, so a stretched group is still cut along the same plane), at unit length.
    pub fn placed(&self, xf: &Xform) -> Section {
        let n = self.normal;
        let normal = match xf.inverse() {
            Some(Xform(m)) => [0, 1, 2].map(|c| m[0][c] * n[0] + m[1][c] * n[1] + m[2][c] * n[2]),
            None => n,
        };
        let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let normal = if len > 1e-12 { normal.map(|c| c / len) } else { n };
        Section { point: xf.apply(self.point), normal, ..*self }
    }
}

/// The drawing axes (Axes tool): where they meet and their red, green and blue directions (unit length, at right angles).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    pub origin: [f64; 3],
    pub dirs: [[f64; 3]; 3],
}

impl Default for Axes {
    fn default() -> Self {
        Axes { origin: [0.0; 3], dirs: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] }
    }
}

impl Axes {
    pub fn is_default(&self) -> bool {
        *self == Axes::default()
    }
}

/// What a model holds besides geometry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notes {
    pub guides: Vec<Guide>,
    pub dims: Vec<Dimension>,
    pub labels: Vec<Label>,
    /// Screen text: drawn over the view, tied to no point of the model, and part of no exported geometry.
    pub screen_texts: Vec<ScreenText>,
    /// Section planes, in the order they were placed; at most one cuts (`active`), as in SketchUp.
    pub sections: Vec<Section>,
    pub axes: Axes,
    /// A Stress Test study with its results, as the text the viewer writes and reads (the core does not look inside it).
    pub stress: Option<String>,
}

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.guides.is_empty()
            && self.dims.is_empty()
            && self.labels.is_empty()
            && self.screen_texts.is_empty()
            && self.sections.is_empty()
            && self.axes.is_default()
            && self.stress.is_none()
    }

    /// The model's own section plane that cuts, if one does: it cuts everything (a group's own cuts only what is in it).
    pub fn cutting(&self) -> Option<Section> {
        self.sections.iter().copied().find(|s| s.active)
    }
}

/// Which of the section planes of one context is current: the one cutting, else the last placed.
pub fn current_section(sections: &[Section]) -> Option<usize> {
    sections.iter().position(|s| s.active).or(sections.len().checked_sub(1))
}

/// A new section plane among `sections`, cutting (the others stop: one cuts at most in a context, as in SketchUp).
pub fn add_section(sections: &mut Vec<Section>, point: [f64; 3], normal: [f64; 3]) {
    activate_section(sections, None);
    sections.push(Section { point, normal, active: true });
}

/// Section plane `i` cuts and the others not (None: none cuts).
pub fn activate_section(sections: &mut [Section], i: Option<usize>) {
    for (k, s) in sections.iter_mut().enumerate() {
        s.active = Some(k) == i;
    }
}

/// A layer (SketchUp's tag): a name, whether what is on it is shown, and the colour View > Colour by Layer draws it in.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub color: [u8; 3],
}

impl Layer {
    /// Layer number `i` named `name`, in the colour a layer made there is given ([`layer_color`]).
    pub fn new(name: impl Into<String>, visible: bool, i: usize) -> Layer {
        Layer { name: name.into(), visible, color: layer_color(i) }
    }
}

/// What Layer0 is called: the first layer, which everything is on until it is moved, and which cannot be renamed or deleted.
pub const LAYER0: &str = "Layer0";

/// The colours layers are given as they are made, in turn (Layer0 the first), until one is changed or deleted (see
/// [`Scene::new_layer_color`]): muted, and far enough apart to tell neighbours apart with View > Colour by Layer.
pub const LAYER_COLORS: [[u8; 3]; 12] = [
    [214, 214, 208],
    [196, 92, 64],
    [70, 110, 190],
    [120, 170, 80],
    [214, 150, 60],
    [120, 90, 170],
    [70, 150, 170],
    [170, 90, 130],
    [140, 100, 70],
    [230, 200, 90],
    [60, 130, 90],
    [100, 100, 104],
];

/// The colour of layer number `i` in a model whose layers were made in turn and kept their colours (and of one a file
/// gives none).
pub fn layer_color(i: usize) -> [u8; 3] {
    LAYER_COLORS[i % LAYER_COLORS.len()]
}

/// Where the camera of a saved scene stands (what the viewer's orbit camera is made of).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageCamera {
    pub target: [f64; 3],
    pub distance: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub ortho: bool,
}

/// A saved scene (SketchUp's Scenes, called pages there once): a name, the camera, the layers that are switched off and the
/// display style, to come back to.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub name: String,
    pub camera: PageCamera,
    /// The layers switched off, by number. A layer made after the scene was saved is shown.
    pub layers_off: Vec<u16>,
    /// The face style (the viewer's key for it: "shaded", "wireframe", ...) and whether back edges are drawn.
    pub style: String,
    pub back_edges: bool,
}

/// The most copies of groups and components a model may place in all, every instance at every level counted (and the
/// copies a Dynamic Component's Copies adds). A file past it is refused on reading ([`Scene::check_placed`]): a definition
/// holding two copies of one holding two copies, 40 levels deep, would place 2^40 copies and never finish drawing.
pub const MAX_PLACED_COPIES: usize = 1_000_000;
/// The most vertices a model may hold in all once every copy is put in place, its loose geometry at the top included.
pub const MAX_PLACED_VERTICES: usize = 20_000_000;

/// A whole model: the top level, the definitions placed in it, and the notes.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub root: Context,
    pub defs: Vec<Definition>,
    pub notes: Notes,
    /// The textures faces are painted with (`Paint::texture` numbers them), shared by every context.
    pub textures: Vec<Texture>,
    /// The layers, Layer0 first (always there).
    pub layers: Vec<Layer>,
    /// The saved scenes, in their order.
    pub pages: Vec<Page>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene {
            root: Context::default(),
            defs: Vec::new(),
            notes: Notes::default(),
            textures: Vec::new(),
            layers: vec![Layer::new(LAYER0, true, 0)],
            pages: Vec::new(),
        }
    }
}

/// A texture (Paint Bucket's "Texture from file"): an image file, tiled across a face; one tile is `size` (width, height,
/// metres), lined up with the face.
#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    pub name: String,
    pub path: String,
    pub size: [f64; 2],
}

/// One context's own geometry as it is placed in the model ([`Scene::flatten`] and [`Scene::parts`] are made of these): a
/// definition's mesh (or a level's loose geometry outside an open group), where it goes, the paint its unpainted faces and
/// loose lines show, and the layer its faces on Layer0 show in View > Colour by Layer.
#[derive(Debug, Clone, Copy)]
pub struct Piece<'a> {
    /// In its own coordinates.
    pub mesh: &'a Mesh,
    /// Its coordinates to the model's.
    pub xf: Xform,
    /// The paint of the nearest group or component around it that has one ([`Instance::paint`], or a Dynamic Component's
    /// Material, which comes first): what has no colour of its own shows it.
    pub paint: Option<crate::Paint>,
    /// The layer of the nearest group or component around it that is on one besides Layer0 (0: none): as SketchUp colours
    /// by tag, geometry on Layer0 inside a group shows the group's layer.
    pub layer: u16,
    /// The section plane cutting the nearest group or component around it (its own included) that has one cutting, in the
    /// model's coordinates: it cuts only what is inside that group (the model's own plane, in [`Notes`], cuts everything).
    pub cut: Option<Section>,
}

/// What a piece takes from the groups and components around it: paint (see [`Piece::paint`]), a layer (see
/// [`Piece::layer`]) and a section plane (see [`Piece::cut`]).
#[derive(Debug, Clone, Copy, Default)]
struct Around {
    paint: Option<crate::Paint>,
    layer: u16,
    cut: Option<Section>,
}

impl Around {
    /// What the inside of instance `inst` takes: the Material its Dynamic Component attributes give it (`material`), else
    /// its own paint, else the paint around it; its own layer, unless it is on Layer0.
    fn inside(self, inst: &Instance, material: Option<crate::Paint>) -> Around {
        Around { paint: material.or(inst.paint).or(self.paint), layer: if inst.layer != 0 { inst.layer } else { self.layer }, ..self }
    }

    /// What the inside of definition `def` placed by `xf` takes: its own cutting section plane, put in place, else the one
    /// around it.
    fn cut_by(self, def: &Definition, xf: &Xform) -> Around {
        Around { cut: def.sections.iter().find(|s| s.active).map(|s| s.placed(xf)).or(self.cut), ..self }
    }
}

impl Piece<'_> {
    /// The geometry in the model, painted: what is added to a flattened model for this piece.
    pub fn placed(&self) -> Mesh {
        // what is hidden in it is left out
        self.painted(if self.mesh.has_hidden() {
            self.mesh.without_hidden().transformed(&self.xf)
        } else {
            self.mesh.transformed(&self.xf)
        })
    }

    /// [`Piece::placed`] with what is hidden in it kept, its Hide flags and layers as they are.
    pub fn placed_whole(&self) -> Mesh {
        self.painted(self.mesh.transformed(&self.xf))
    }

    /// `m` with this piece's paint on what has no colour of its own (see [`Mesh::paint_unpainted`]).
    fn painted(&self, mut m: Mesh) -> Mesh {
        if let Some(p) = self.paint {
            m.paint_unpainted(p);
        }
        m
    }
}

impl Scene {
    pub fn from_mesh(mesh: Mesh) -> Scene {
        Scene { root: Context { mesh, instances: Vec::new() }, ..Default::default() }
    }

    /// Whether this is only loose geometry (no instances, no notes): it can be written as a plain mesh.
    pub fn is_plain(&self) -> bool {
        self.root.instances.is_empty() && self.notes.is_empty() && self.textures.is_empty() && !self.has_layers() && self.pages.is_empty()
    }

    fn contexts(&self) -> impl Iterator<Item = &Context> {
        std::iter::once(&self.root).chain(self.defs.iter().map(|d| &d.ctx))
    }

    /// Whether layers are in use: one besides Layer0, Layer0 switched off, or anything put on a layer.
    pub fn has_layers(&self) -> bool {
        self.layers.len() > 1
            || self.layers.first().is_some_and(|l| !l.visible)
            || self
                .contexts()
                .any(|c| !c.mesh.face_layers.is_empty() || !c.mesh.edge_layers.is_empty() || c.instances.iter().any(|i| i.layer != 0))
    }

    /// Whether layer `id` is switched off.
    pub fn layer_off(&self, id: u16) -> bool {
        self.layers.get(id as usize).is_some_and(|l| !l.visible)
    }

    /// The colour a layer made now is given: the first of [`LAYER_COLORS`] no layer has (after a layer is deleted, its
    /// colour is free again), so it looks like no other while there are colours to spare; then [`layer_color`] of its place.
    pub fn new_layer_color(&self) -> [u8; 3] {
        let taken = |c: &[u8; 3]| self.layers.iter().any(|l| l.color == *c);
        LAYER_COLORS.into_iter().find(|c| !taken(c)).unwrap_or(layer_color(self.layers.len()))
    }

    /// The layers that are switched off, by number.
    pub fn layers_off(&self) -> Vec<u16> {
        (0..self.layers.len()).filter(|&i| !self.layers[i].visible).map(|i| i as u16).collect()
    }

    /// Tells every mesh which layers are off (`Mesh::layers_off`), so that what is on them is hidden. Call after the layers
    /// change, and for a scene just made or read.
    pub fn sync_layers(&mut self) {
        let off = self.layers_off();
        for c in std::iter::once(&mut self.root).chain(self.defs.iter_mut().map(|d| &mut d.ctx)) {
            c.mesh.layers_off.clone_from(&off);
        }
    }

    /// Deletes layer `id` (not Layer0): what was on it goes to Layer0, the layers after it move down one, and the scenes
    /// forget it.
    pub fn remove_layer(&mut self, id: u16) -> bool {
        if id == 0 || id as usize >= self.layers.len() {
            return false;
        }
        let map = |l: u16| match l.cmp(&id) {
            std::cmp::Ordering::Less => l,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => l - 1,
        };
        for c in std::iter::once(&mut self.root).chain(self.defs.iter_mut().map(|d| &mut d.ctx)) {
            crate::mesh::remap_layers(&mut c.mesh.face_layers, &mut c.mesh.edge_layers, map);
            c.instances.iter_mut().for_each(|i| i.layer = map(i.layer));
        }
        for p in &mut self.pages {
            p.layers_off.retain(|&l| l != id);
            p.layers_off.iter_mut().for_each(|l| *l = map(*l));
        }
        self.layers.remove(id as usize);
        self.sync_layers();
        true
    }

    /// The context reached by opening the instances along `path` (indices into each level's instances), from the top.
    pub fn ctx(&self, path: &[usize]) -> Option<&Context> {
        let mut c = &self.root;
        for &i in path {
            c = &self.defs.get(c.instances.get(i)?.def)?.ctx;
        }
        Some(c)
    }

    pub fn ctx_mut(&mut self, path: &[usize]) -> Option<&mut Context> {
        let mut def: Option<usize> = None;
        for &i in path {
            let c: &Context = match def {
                None => &self.root,
                Some(d) => &self.defs.get(d)?.ctx,
            };
            def = Some(c.instances.get(i)?.def);
        }
        match def {
            None => Some(&mut self.root),
            Some(d) => self.defs.get_mut(d).map(|d| &mut d.ctx),
        }
    }

    /// Where the context at `path` sits in the model: its coordinates to the model's.
    pub fn world(&self, path: &[usize]) -> Xform {
        let mut w = Xform::IDENTITY;
        let mut c = &self.root;
        for &i in path {
            let Some(inst) = c.instances.get(i) else { break };
            w = w.after(&inst.xf);
            c = &self.defs[inst.def].ctx;
        }
        w
    }

    /// The definition the context at `path` is the inside of (None at the top level, or for a path that leads nowhere).
    fn def_of(&self, path: &[usize]) -> Option<usize> {
        let (&last, up) = path.split_last()?;
        Some(self.ctx(up)?.instances.get(last)?.def)
    }

    /// The section planes placed in the context at `path`: the model's own at the top level ([`Notes::sections`]), else
    /// those of the definition opened last ([`Definition::sections`], in its coordinates).
    pub fn sections(&self, path: &[usize]) -> &[Section] {
        match self.def_of(path).and_then(|d| self.defs.get(d)) {
            Some(d) => &d.sections,
            None => &self.notes.sections,
        }
    }

    /// [`Scene::sections`] to change (None for a path that leads nowhere).
    pub fn sections_mut(&mut self, path: &[usize]) -> Option<&mut Vec<Section>> {
        if path.is_empty() {
            return Some(&mut self.notes.sections);
        }
        let d = self.def_of(path)?;
        self.defs.get_mut(d).map(|d| &mut d.sections)
    }

    /// How many section planes the model holds: its own and those placed inside groups and components (each once, however
    /// many copies show it).
    pub fn section_count(&self) -> usize {
        self.notes.sections.len() + self.defs.iter().map(|d| d.sections.len()).sum::<usize>()
    }

    /// The section plane cutting the geometry of the context at `path` (see [`Piece::cut`]): the cutting one of the nearest
    /// group or component along the path that has one, the one opened last first, in the model's coordinates.
    pub fn cut_around(&self, path: &[usize]) -> Option<Section> {
        (1..=path.len()).rev().find_map(|k| {
            let s = self.defs.get(self.def_of(&path[..k])?)?.sections.iter().find(|s| s.active)?;
            Some(s.placed(&self.world(&path[..k])))
        })
    }

    /// Adds instance `inst`'s geometry (and everything nested in it), placed by `parent` then its own transform, to `out`, as
    /// its Dynamic Component attributes draw it (Hidden, Copies, Material; `crate::model::dc_view`).
    pub fn flatten_instance(&self, inst: &Instance, parent: &Xform, out: &mut Mesh) {
        self.place(inst, parent, 0, Around::default(), &HashMap::new(), &mut |p| out.append(&p.placed()));
    }

    /// [`Scene::flatten_instance`] with what is hidden in the geometry kept, its Hide flags and layers as they are: a face
    /// hidden, or on a layer that is off, is still part of the solid it closes (the Solid Tools work on this, as SketchUp's
    /// do). A hidden group or component inside it stays out, as it does there.
    pub fn flatten_instance_whole(&self, inst: &Instance, parent: &Xform, out: &mut Mesh) {
        self.place(inst, parent, 0, Around::default(), &HashMap::new(), &mut |p| out.append(&p.placed_whole()));
    }

    /// [`Scene::flatten_instance`] piece by piece: each piece's [`Piece::placed`] mesh, one after the other, is that mesh.
    pub fn instance_pieces(&self, inst: &Instance, parent: &Xform) -> Vec<Piece<'_>> {
        let mut out = Vec::new();
        self.place(inst, parent, 0, Around::default(), &HashMap::new(), &mut |p| out.push(p));
        out
    }

    /// Definition `def`'s own content (its geometry and what is placed in it), in its own coordinates.
    pub fn flatten_contents(&self, def: usize, out: &mut Mesh) {
        self.walk_def(def, &Xform::IDENTITY, 0, Around::default(), &HashMap::new(), &mut |p| out.append(&p.placed()));
    }

    /// One instance and the copies its attributes add, each its definition placed, piece by piece into `out`; `around` is
    /// what it takes from around it (a material, a layer), `parent` the values of the component it sits in.
    fn place<'a>(
        &'a self,
        inst: &Instance,
        parent_xf: &Xform,
        depth: usize,
        around: Around,
        parent: &HashMap<String, f64>,
        out: &mut dyn FnMut(Piece<'a>),
    ) {
        if inst.hidden || self.layer_off(inst.layer) {
            return;
        }
        let Some(view) = crate::model::dc_view(self, inst, parent) else { return };
        let around = around.inside(inst, view.paint);
        for xf in &view.xfs {
            self.walk_def(inst.def, &parent_xf.after(xf), depth, around, &view.values, out);
        }
    }

    fn walk_def<'a>(
        &'a self,
        def: usize,
        xf: &Xform,
        depth: usize,
        around: Around,
        values: &HashMap<String, f64>,
        out: &mut dyn FnMut(Piece<'a>),
    ) {
        // a definition cannot hold itself, but a damaged file could say so
        let Some(d) = self.defs.get(def) else { return };
        if depth > 64 {
            return;
        }
        let around = around.cut_by(d, xf);
        out(Piece { mesh: &d.ctx.mesh, xf: *xf, paint: around.paint, layer: around.layer, cut: around.cut });
        for i in &d.ctx.instances {
            self.place(i, xf, depth + 1, around, values, out);
        }
    }

    /// The whole model as one mesh, every instance put in place (for export, and for the solid inspector).
    pub fn flatten(&self) -> Mesh {
        let mut out = self.root.mesh.without_hidden();
        for i in &self.root.instances {
            self.flatten_instance(i, &Xform::IDENTITY, &mut out);
        }
        out
    }

    /// Whether putting every copy in place stays within [`MAX_PLACED_COPIES`] and [`MAX_PLACED_VERTICES`]: an error naming
    /// the budget passed when it does not. Hidden copies and copies on layers switched off count too, since they can be shown
    /// again. Counting stops at the budget, so a model far past it is found as quickly as one just past it.
    pub fn check_placed(&self) -> Result<(), String> {
        let mut tally = Tally { copies: 0, vertices: self.root.mesh.positions.len() };
        for i in &self.root.instances {
            self.tally(i, 0, &HashMap::new(), &mut tally)?;
        }
        tally.check()
    }

    /// Counts instance `inst`, the copies its attributes add and everything nested in them into `tally`, as [`Scene::place`]
    /// would place them (no deeper than it goes), stopping with an error once past the budget.
    fn tally(&self, inst: &Instance, depth: usize, parent: &HashMap<String, f64>, tally: &mut Tally) -> Result<(), String> {
        let Some(d) = self.defs.get(inst.def) else { return Ok(()) };
        if depth > 64 {
            return Ok(());
        }
        let Some(view) = crate::model::dc_view(self, inst, parent) else { return Ok(()) };
        for _ in &view.xfs {
            tally.copies += 1;
            tally.vertices = tally.vertices.saturating_add(d.ctx.mesh.positions.len());
            tally.check()?;
            for i in &d.ctx.instances {
                self.tally(i, depth + 1, &view.values, tally)?;
            }
        }
        Ok(())
    }

    /// A copy without what is hidden: the hidden faces and edges, and the hidden groups and components (and the definitions
    /// nothing else places). What an export writes.
    pub fn without_hidden(&self) -> Scene {
        let mut s = self.clone();
        for c in std::iter::once(&mut s.root).chain(s.defs.iter_mut().map(|d| &mut d.ctx)) {
            c.mesh = c.mesh.without_hidden();
            c.instances.retain(|i| !i.hidden && !self.layer_off(i.layer));
        }
        s.purge();
        s
    }

    /// While the context at `path` is open: what Hide hid outside its own geometry, placed in the model, for View > Hidden
    /// Geometry to draw faded (see [`Mesh::hidden_only`]): the hidden faces, edges and lines inside the groups and
    /// components, closed ones too, and in the levels the open one sits in; and each hidden group or component whole. What
    /// is on a layer that is off is not shown. Returns what is hidden inside each shown group or component of the open
    /// context, by its number (a click on it is a click on that group), and the rest: the levels the open one sits in, and
    /// the hidden groups and components whole.
    pub fn hidden_geometry(&self, path: &[usize]) -> (Vec<(usize, Mesh)>, Mesh) {
        let mut out = Mesh::new();
        let mut c = &self.root;
        let mut w = Xform::IDENTITY;
        // the values of the component each level sits in, for its instances' Parent! references
        let mut values = HashMap::new();
        for &step in path {
            out.append(&c.mesh.hidden_only().transformed(&w));
            for (i, inst) in c.instances.iter().enumerate() {
                if i != step {
                    self.hidden_in(inst, &w, 0, &values, false, &mut out);
                }
            }
            let Some(inst) = c.instances.get(step) else { break };
            values = crate::model::dc_view(self, inst, &values).map(|v| v.values).unwrap_or_default();
            w = w.after(&inst.xf);
            c = &self.defs[inst.def].ctx;
        }
        let mut inside = Vec::new();
        for (i, inst) in c.instances.iter().enumerate() {
            if inst.hidden {
                self.hidden_in(inst, &w, 0, &values, false, &mut out);
                continue;
            }
            let mut m = Mesh::new();
            self.hidden_in(inst, &w, 0, &values, false, &mut m);
            if !m.positions.is_empty() {
                inside.push((i, m));
            }
        }
        (inside, out)
    }

    /// What is hidden in instance `inst` (all of it, when `all` or when it is hidden itself), placed by `parent_xf` then each
    /// copy its Dynamic Component attributes draw, into `out`.
    fn hidden_in(&self, inst: &Instance, parent_xf: &Xform, depth: usize, parent: &HashMap<String, f64>, all: bool, out: &mut Mesh) {
        // a definition cannot hold itself, but a damaged file could say so
        let Some(d) = self.defs.get(inst.def) else { return };
        if depth > 64 || self.layer_off(inst.layer) {
            return;
        }
        let Some(view) = crate::model::dc_view(self, inst, parent) else { return };
        let all = all || inst.hidden;
        let own = if all {
            let mut m = d.ctx.mesh.clone();
            m.show_all();
            m.without_hidden()
        } else {
            d.ctx.mesh.hidden_only()
        };
        for xf in &view.xfs {
            let xf = parent_xf.after(xf);
            out.append(&own.transformed(&xf));
            for i in &d.ctx.instances {
                self.hidden_in(i, &xf, depth + 1, &view.values, all, out);
            }
        }
    }

    /// Whether every point and every placement is a finite number. A file that held NaN or an infinity (some programs write
    /// them, and `1E400` reads as one) gives a model that cannot be drawn, measured or saved: the readers refuse it.
    pub fn is_finite(&self) -> bool {
        std::iter::once(&self.root).chain(self.defs.iter().map(|d| &d.ctx)).all(|c| {
            c.mesh.positions.iter().flatten().all(|v| v.is_finite())
                && c.instances.iter().all(|i| i.xf.0.iter().flatten().all(|v| v.is_finite()))
        })
    }

    /// Whether anything is hidden, anywhere.
    pub fn has_hidden(&self) -> bool {
        std::iter::once(&self.root)
            .chain(self.defs.iter().map(|d| &d.ctx))
            .any(|c| c.mesh.has_hidden() || c.instances.iter().any(|i| i.hidden || self.layer_off(i.layer)))
    }

    /// While the context at `path` is open: each of its instances as placed in the model (by index), and everything
    /// outside it (shown faded). The open context's own loose geometry is not included.
    pub fn parts(&self, path: &[usize]) -> (Vec<(usize, Mesh)>, Mesh) {
        let joined = |pieces: &[Piece]| {
            let mut m = Mesh::new();
            for p in pieces {
                m.append(&p.placed());
            }
            m
        };
        let (inside, outside) = self.part_pieces(path);
        (inside.iter().map(|(i, pieces)| (*i, joined(pieces))).collect(), joined(&outside))
    }

    /// The identity of each face of a part made of `pieces`, in the order their [`Piece::placed_whole`] meshes put the faces
    /// in, hidden ones too, as the Stress Test reads a part: 0 for a face that has none, and for one whose identity another
    /// face of the part has too (a face of a group or component placed more than once in it), so an identity names one face
    /// of the part, or none (which of the copies is placed first changes when one is erased).
    pub fn part_face_ids(pieces: &[Piece]) -> Vec<crate::FaceId> {
        let ids: Vec<crate::FaceId> = pieces.iter().flat_map(|p| (0..p.mesh.faces.len()).map(|f| p.mesh.face_id(f))).collect();
        let mut count: HashMap<crate::FaceId, usize> = HashMap::new();
        for &id in &ids {
            *count.entry(id).or_default() += 1;
        }
        ids.into_iter().map(|id| if count[&id] == 1 { id } else { 0 }).collect()
    }

    /// [`Scene::parts`] piece by piece: each part is its pieces' [`Piece::placed`] meshes one after the other, in this order.
    /// A drawing kept piece by piece only has to redo the pieces whose geometry or place changed.
    pub fn part_pieces(&self, path: &[usize]) -> (Vec<(usize, Vec<Piece<'_>>)>, Vec<Piece<'_>>) {
        let mut outside = Vec::new();
        let mut c = &self.root;
        let mut w = Xform::IDENTITY;
        // the values of the component each level sits in, for its instances' Parent! references, and the paint and layer it
        // takes
        let mut values = HashMap::new();
        let mut around = Around::default();
        for &step in path {
            outside.push(Piece { mesh: &c.mesh, xf: w, paint: around.paint, layer: around.layer, cut: around.cut });
            for (i, inst) in c.instances.iter().enumerate() {
                if i != step {
                    self.place(inst, &w, 0, around, &values, &mut |p| outside.push(p));
                }
            }
            let Some(inst) = c.instances.get(step) else { break };
            let view = crate::model::dc_view(self, inst, &values);
            around = around.inside(inst, view.as_ref().and_then(|v| v.paint));
            values = view.map(|v| v.values).unwrap_or_default();
            w = w.after(&inst.xf);
            around = around.cut_by(&self.defs[inst.def], &w);
            c = &self.defs[inst.def].ctx;
        }
        let inside = c
            .instances
            .iter()
            .enumerate()
            .map(|(i, inst)| {
                let mut pieces = Vec::new();
                self.place(inst, &w, 0, around, &values, &mut |p| pieces.push(p));
                (i, pieces)
            })
            .collect();
        (inside, outside)
    }

    /// The layer the geometry of the context at `path` shows on Layer0 in View > Colour by Layer: that of the nearest
    /// instance along the path on one besides Layer0 (see [`Piece::layer`]).
    pub fn layer_around(&self, path: &[usize]) -> u16 {
        self.around(path).layer
    }

    /// The paint the geometry of the context at `path` shows where it has no colour of its own: that of the nearest instance
    /// along the path that has one (see [`Piece::paint`]).
    pub fn paint_around(&self, path: &[usize]) -> Option<crate::Paint> {
        self.around(path).paint
    }

    /// What the context at `path` takes from the instances along the path.
    fn around(&self, path: &[usize]) -> Around {
        let mut around = Around::default();
        let mut values = HashMap::new();
        let mut c = &self.root;
        for &step in path {
            let Some(inst) = c.instances.get(step) else { break };
            let view = crate::model::dc_view(self, inst, &values);
            around = around.inside(inst, view.as_ref().and_then(|v| v.paint));
            values = view.map(|v| v.values).unwrap_or_default();
            let Some(d) = self.defs.get(inst.def) else { break };
            c = &d.ctx;
        }
        around
    }

    /// Whether the context at `path` lies inside an instance on a layer that is switched off (nothing in it is shown).
    pub fn path_off(&self, path: &[usize]) -> bool {
        let mut c = &self.root;
        for &step in path {
            let Some(inst) = c.instances.get(step) else { return false };
            if self.layer_off(inst.layer) {
                return true;
            }
            let Some(d) = self.defs.get(inst.def) else { return false };
            c = &d.ctx;
        }
        false
    }

    /// How many instances of `def` are placed anywhere.
    pub fn uses(&self, def: usize) -> usize {
        std::iter::once(&self.root).chain(self.defs.iter().map(|d| &d.ctx)).flat_map(|c| &c.instances).filter(|i| i.def == def).count()
    }

    /// Drops definitions no instance uses any more (after Explode or Delete), renumbering the rest.
    pub fn purge(&mut self) {
        loop {
            let unused: Vec<usize> = (0..self.defs.len()).filter(|&d| self.uses(d) == 0).collect();
            let Some(&d) = unused.last() else { return };
            self.defs.remove(d);
            for c in std::iter::once(&mut self.root).chain(self.defs.iter_mut().map(|d| &mut d.ctx)) {
                for i in &mut c.instances {
                    if i.def > d {
                        i.def -= 1;
                    }
                }
            }
        }
    }

    /// Gives what has no identity yet a new one: every face and vertex of every context's mesh (see [`crate::FaceId`],
    /// [`crate::mesh::VertexId`]) and every placed copy (see [`InstanceId`]); a copy whose identity another before it in its
    /// context has gets a new one too.
    pub fn identify(&mut self) {
        for c in std::iter::once(&mut self.root).chain(self.defs.iter_mut().map(|d| &mut d.ctx)) {
            let m = &mut c.mesh;
            for f in 0..m.faces.len() {
                if m.face_id(f) == 0 {
                    m.set_face_id(f, crate::mesh::fresh_face_id());
                }
            }
            for v in 0..m.positions.len() as u32 {
                if m.vertex_id(v) == 0 {
                    m.set_vertex_id(v, crate::mesh::fresh_vertex_id());
                }
            }
            let mut seen = std::collections::HashSet::new();
            for i in &mut c.instances {
                if i.id == 0 || !seen.insert(i.id) {
                    i.id = NEXT_INSTANCE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    seen.insert(i.id);
                }
            }
        }
    }

    /// A name for a new definition: "Group#3", "Component#1", one more than the highest of its kind.
    pub fn new_name(&self, component: bool) -> String {
        let stem = if component { "Component#" } else { "Group#" };
        let n = self.defs.iter().filter_map(|d| d.name.strip_prefix(stem)?.parse::<u32>().ok()).max().unwrap_or(0);
        format!("{stem}{}", n + 1)
    }
}

/// What [`Scene::check_placed`] has counted so far.
struct Tally {
    copies: usize,
    vertices: usize,
}

impl Tally {
    fn check(&self) -> Result<(), String> {
        if self.copies > MAX_PLACED_COPIES {
            return Err(format!(
                "the model places more than {MAX_PLACED_COPIES} copies of its groups and components (copies nested inside copies multiply)"
            ));
        }
        if self.vertices > MAX_PLACED_VERTICES {
            return Err(format!("the model holds more than {MAX_PLACED_VERTICES} vertices once every copy is put in place"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-5)
    }

    #[test]
    fn a_reflection_sends_points_to_the_other_side_of_its_plane() {
        let x0 = Xform::reflection([0.0; 3], [5.0, 0.0, 0.0]).unwrap();
        assert!(close(x0.apply([1.0, 2.0, 3.0]), [-1.0, 2.0, 3.0]));
        let z1 = Xform::reflection([7.0, 7.0, 1.0], [0.0, 0.0, 1.0]).unwrap();
        assert!(close(z1.apply([1.0, 2.0, 3.0]), [1.0, 2.0, -1.0]));
        let slant = Xform::reflection([0.0; 3], [1.0, -1.0, 0.0]).unwrap();
        assert!(close(slant.apply([2.0, 0.5, 1.0]), [0.5, 2.0, 1.0]));
        assert!((slant.det() + 1.0).abs() < 1e-12);
        assert!(close(slant.after(&slant).apply([2.0, 0.5, 1.0]), [2.0, 0.5, 1.0]), "twice is the identity");
        assert!(Xform::reflection([0.0; 3], [0.0; 3]).is_none());
    }

    #[test]
    fn transforms_compose_and_invert() {
        let turn = Xform::from_fn(|p| [-p[1], p[0], p[2]]); // a quarter turn about blue
        let mv = Xform::translation([1.0, 2.0, 3.0]);
        let both = mv.after(&turn);
        assert!(close(both.apply([1.0, 0.0, 0.0]), [1.0, 3.0, 3.0]));
        let back = both.inverse().unwrap();
        assert!(close(back.apply(both.apply([0.3, -0.7, 2.0])), [0.3, -0.7, 2.0]));
        assert!((turn.det() - 1.0).abs() < 1e-6);
        assert!(Xform::from_fn(|p| [p[0], p[1], 0.0]).inverse().is_none());
    }

    #[test]
    fn a_mirrored_copy_still_faces_out() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        let mirrored = m.transformed(&Xform::from_fn(|p| [-p[0], p[1], p[2]]));
        assert_eq!(mirrored.faces[0], vec![2, 1, 0]);
    }

    #[test]
    fn nested_instances_flatten_into_place() {
        let mut unit = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            unit.add_vertex(p);
        }
        unit.add_face(vec![0, 1, 2]);
        let mut s = Scene::default();
        s.defs.push(Definition {
            name: "Leaf".into(),
            component: true,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: unit, instances: vec![] },
        });
        let inner = Instance { def: 0, xf: Xform::translation([0.0, 0.0, 1.0]), hidden: false, layer: 0, paint: None, id: 0 };
        s.defs.push(Definition {
            name: "Box".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: Mesh::new(), instances: vec![inner, inner] },
        });
        s.root.instances.push(Instance { def: 1, xf: Xform::translation([5.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        let flat = s.flatten();
        assert_eq!(flat.faces.len(), 2);
        assert!(close(flat.positions[0], [5.0, 0.0, 1.0]));
        assert_eq!(s.world(&[0]), Xform::translation([5.0, 0.0, 0.0]));
        // opened: the two leaves are its instances, nothing is outside
        let (inside, outside) = s.parts(&[0]);
        assert_eq!(inside.len(), 2);
        assert!(outside.faces.is_empty());
        assert_eq!(s.uses(0), 2);
        s.root.instances.clear();
        s.purge();
        assert!(s.defs.is_empty());
    }

    /// DAE-46: with Colour by Layer, what is on Layer0 inside a group shows the layer of the nearest group or component
    /// round it that is on another; a path through a group on a layer that is off is off.
    #[test]
    fn a_piece_inside_a_group_shows_the_layer_of_the_group_round_it() {
        let mut s = Scene::default();
        s.layers.push(Layer::new("A", true, 1));
        s.layers.push(Layer::new("B", true, 2));
        let def = |instances: Vec<Instance>| Definition {
            name: "G".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: Mesh::new(), instances },
        };
        let inst = |def: usize, layer: u16| Instance { def, xf: Xform::IDENTITY, hidden: false, layer, paint: None, id: 0 };
        // the root holds group 0 (on A), which holds group 1 (on Layer0), which holds group 2 (on B)
        s.defs.push(def(vec![inst(1, 0)]));
        s.defs.push(def(vec![inst(2, 2)]));
        s.defs.push(def(Vec::new()));
        s.root.instances.push(inst(0, 1));
        let (inside, outside) = s.part_pieces(&[]);
        assert!(outside.is_empty());
        assert_eq!(inside[0].1.iter().map(|p| p.layer).collect::<Vec<_>>(), [1, 1, 2], "the one on Layer0 takes A");
        let (inside, outside) = s.part_pieces(&[0, 0]);
        assert_eq!(outside.iter().map(|p| p.layer).collect::<Vec<_>>(), [0, 1], "the loose geometry, then group 0's");
        assert_eq!(inside[0].1.iter().map(|p| p.layer).collect::<Vec<_>>(), [2]);
        // DAE-91: one instance piece by piece, as the model has it, and as if it were on Layer0
        let layers = |inst: &Instance| s.instance_pieces(inst, &Xform::IDENTITY).iter().map(|p| p.layer).collect::<Vec<_>>();
        assert_eq!((layers(&s.root.instances[0]), layers(&inst(0, 0))), (vec![1, 1, 2], vec![0, 0, 2]));
        assert_eq!([&[][..], &[0], &[0, 0], &[0, 0, 0]].map(|p| s.layer_around(p)), [0, 1, 1, 2]);
        assert!(![&[][..], &[0], &[0, 0], &[0, 0, 0]].iter().any(|p| s.path_off(p)), "every layer on");
        s.layers[2].visible = false;
        assert_eq!([&[][..], &[0], &[0, 0], &[0, 0, 0]].map(|p| s.path_off(p)), [false, false, false, true]);
        s.layers[1].visible = false;
        assert_eq!([&[][..], &[0], &[0, 0]].map(|p| s.path_off(p)), [false, true, true]);
    }

    /// DAE-96: a piece shows the paint of the nearest group or component around it that has one (a Dynamic Component's
    /// Material before a copy's own paint), drawn as a part or outside the open one, and what has no colour of its own in it
    /// is drawn in that paint.
    #[test]
    fn a_piece_shows_the_paint_of_the_nearest_painted_group_round_it() {
        let (red, blue, green) = (crate::Paint::from([255, 0, 0]), crate::Paint::from([0, 0, 255]), crate::Paint::from([0, 255, 0]));
        let mut tri = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            tri.add_vertex(p);
        }
        tri.add_face(vec![0, 1, 2]);
        tri.lines.push([0, 1]);
        let def = |instances: Vec<Instance>| Definition {
            name: "G".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: tri.clone(), instances },
        };
        let inst = |def: usize, paint: Option<crate::Paint>| Instance { def, xf: Xform::IDENTITY, hidden: false, layer: 0, paint, id: 0 };
        // the root holds group 0 (red), which holds group 1 (no paint), which holds group 2 (blue)
        let mut s = Scene::default();
        s.defs.push(def(vec![inst(1, None)]));
        s.defs.push(def(vec![inst(2, Some(blue))]));
        s.defs.push(def(Vec::new()));
        s.root.instances.push(inst(0, Some(red)));
        let paints = |pieces: &[Piece]| pieces.iter().map(|p| p.paint).collect::<Vec<_>>();
        let (inside, _) = s.part_pieces(&[]);
        assert_eq!(paints(&inside[0].1), [Some(red), Some(red), Some(blue)]);
        let placed = inside[0].1[1].placed();
        assert_eq!((placed.color_of(0), placed.edge_color(0, 1)), (Some(red), Some([255, 0, 0])), "the face and the line");
        let (inside, outside) = s.part_pieces(&[0, 0]);
        assert_eq!(paints(&outside), [None, Some(red)], "the loose geometry, then group 0's");
        assert_eq!(paints(&inside[0].1), [Some(blue)]);
        assert_eq!([&[][..], &[0], &[0, 0], &[0, 0, 0]].map(|p| s.paint_around(p)), [None, Some(red), Some(red), Some(blue)]);
        // a Dynamic Component's Material comes before the copy's own paint
        s.defs[1].attributes = vec![crate::dynamic::Attribute { name: "Material".into(), formula: "#00ff00".into(), label: None }];
        let (inside, _) = s.part_pieces(&[]);
        assert_eq!(paints(&inside[0].1), [Some(red), Some(green), Some(blue)]);
        assert_eq!(s.paint_around(&[0, 0]), Some(green));
        let flat = s.flatten();
        let mut rgb: Vec<[u8; 3]> = (0..3).filter_map(|f| flat.color_of(f).map(|p| p.rgb)).collect();
        rgb.sort_unstable();
        assert_eq!(rgb, [[0, 0, 255], [0, 255, 0], [255, 0, 0]], "flattened as drawn");
    }

    /// DAE-50 with DAE-91: a part's face identities are in the order of its whole pieces, as the Stress Test reads it (a
    /// hidden face too, in its place), and a face whose identity several copies in the part share (a component placed twice
    /// in it) has none, while a copy on its own has its own.
    #[test]
    fn a_part_s_face_identities_follow_its_whole_pieces_and_name_no_face_copies_share() {
        let triangles = |ids: &[crate::FaceId]| {
            let mut m = Mesh::new();
            for (k, &id) in ids.iter().enumerate() {
                let x = k as f64;
                let v = [[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 1.0, 0.0]].map(|p| m.add_vertex(p));
                m.add_face(v.to_vec());
                m.set_face_id(k, id);
            }
            m
        };
        let def = |name: &str, mesh: Mesh, instances: Vec<Instance>| Definition {
            name: name.into(),
            component: true,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh, instances },
        };
        let leaf = |x: f64| Instance { def: 0, xf: Xform::translation([x, 0.0, 1.0]), hidden: false, layer: 0, paint: None, id: 0 };
        let mut own = triangles(&[1, 2]);
        own.set_hidden(0, true);
        let mut s = Scene::default();
        s.defs.push(def("Leaf", triangles(&[7]), Vec::new()));
        s.defs.push(def("Part", own, vec![leaf(0.0), leaf(5.0)]));
        s.root.instances.push(Instance { def: 1, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        let ids = |s: &Scene| Scene::part_face_ids(&s.part_pieces(&[]).0[0].1);
        assert_eq!(ids(&s), [1, 2, 0, 0], "the hidden face in its place; the leaf's face is on both copies");
        s.defs[1].ctx.instances.pop();
        assert_eq!(ids(&s), [1, 2, 7], "one copy left: its face is its own");
    }

    #[test]
    fn copies_nested_inside_copies_are_refused_past_the_budget() {
        // a definition holding two copies of the next, `levels` deep, the last a lone vertex: 2^levels - 1 copies placed
        let chain = |levels: usize, hidden: bool| {
            let mut s = Scene::default();
            for k in 0..levels {
                let last = k + 1 == levels;
                let mut mesh = Mesh::new();
                if last {
                    mesh.add_vertex([0.0; 3]);
                }
                let inst = Instance { def: k + 1, xf: Xform::translation([1.0, 0.0, 0.0]), hidden, layer: 0, paint: None, id: 0 };
                s.defs.push(Definition {
                    name: format!("Level{k}"),
                    component: true,
                    glue: false,
                    cut: false,
                    attributes: Vec::new(),
                    part: None,
                    sections: Vec::new(),
                    ctx: Context { mesh, instances: if last { Vec::new() } else { vec![inst, inst] } },
                });
            }
            s.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
            s
        };
        assert_eq!(chain(10, false).check_placed(), Ok(()));
        assert_eq!(chain(10, false).flatten().positions.len(), 512);
        let e = chain(40, false).check_placed().unwrap_err();
        assert!(e.contains(&MAX_PLACED_COPIES.to_string()) && e.contains("copies"), "{e}");
        // hidden copies count too: they can be shown again
        assert!(chain(40, true).check_placed().is_err());
        // so do vertices: fewer copies than the budget, but of a mesh large enough to pass the vertices' one
        let mut big = chain(1, false);
        big.defs[0].ctx.mesh.positions = vec![[0.0; 3]; 100];
        big.root.instances = vec![big.root.instances[0]; MAX_PLACED_VERTICES / 100 + 1];
        assert!(big.check_placed().unwrap_err().contains("vertices"));
    }
}
