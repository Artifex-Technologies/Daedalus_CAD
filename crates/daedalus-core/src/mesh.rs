use crate::halfedge::ray_triangle;
use crate::triangulate::{triangulate, triangulate_with_holes};

/// A face's paint (Paint Bucket): a colour, and a texture drawn over it (an index into the scene's textures, see
/// `scene::Texture`), as SketchUp's materials are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Paint {
    pub rgb: [u8; 3],
    pub texture: Option<u16>,
}

impl From<[u8; 3]> for Paint {
    fn from(rgb: [u8; 3]) -> Self {
        Paint { rgb, texture: None }
    }
}

/// A face's identity: it stays the same through every edit that keeps the face (Push/Pull, merging coplanar neighbours,
/// repair, collapse, fillet, erasing other faces), while its index moves. 0 means none yet; [`HalfEdgeMesh::from_mesh`]
/// gives such faces new ones. Numbers are never given out twice in a session, so a new face never takes a gone face's.
pub type FaceId = u64;

static NEXT_FACE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A new face identity, one nobody has had.
pub fn fresh_face_id() -> FaceId {
    NEXT_FACE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Tells the counter that identities up to `max` are in use (a model that was just read), so none is given out twice.
pub fn reserve_face_ids(max: FaceId) {
    NEXT_FACE_ID.fetch_max(max.saturating_add(1), std::sync::atomic::Ordering::Relaxed);
}

/// A vertex's identity: it stays with the vertex while its number changes (an edit that drops unused vertices renumbers the
/// rest). An edge or a loose line is known by its two ends' identities (see [`HalfEdgeMesh::edge_id`]). 0 means none yet;
/// [`HalfEdgeMesh::from_mesh`] gives such vertices new ones. Not saved: a model read from a file gets new ones.
pub type VertexId = u64;

static NEXT_VERTEX_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A new vertex identity, one nobody has had.
pub fn fresh_vertex_id() -> VertexId {
    NEXT_VERTEX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Indexed polygon mesh. Faces may have any number of vertices (>= 3).
///
/// This is the interchange representation used by importers/exporters.
/// An editable half-edge structure will be built on top of it later.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f64; 3]>,
    pub faces: Vec<Vec<u32>>,
    /// Loose edges: lines drawn that do not border a face (yet), as SketchUp keeps them. Vertex pairs.
    pub lines: Vec<[u32; 2]>,
    /// Face edges that are not drawn: the seams that join the two faces around a hole (see `imprint::cut_hole`).
    pub seams: Vec<[u32; 2]>,
    /// Paint Bucket colours, one per face (None: the default material). May be shorter than `faces`: the rest are unpainted.
    pub colors: Vec<Option<Paint>>,
    /// Hide: the faces that are hidden, one flag per face. May be shorter than `faces`: the rest are shown. A hidden face is not
    /// drawn, picked or exported (see [`Mesh::without_hidden`]); the Solid Tools still count it as part of a solid it closes.
    pub hidden: Vec<bool>,
    /// Hide: the edges (face edges and loose lines) that are hidden, as vertex pairs. Only edges that are still there count.
    pub hidden_edges: Vec<[u32; 2]>,
    /// Layers: the layer each face is on (an index into the scene's layers; 0 is Layer0). May be shorter than `faces`: the rest
    /// are on Layer0.
    pub face_layers: Vec<u16>,
    /// The layer of each edge (face edges and loose lines, as vertex pairs) that is not on Layer0.
    pub edge_layers: Vec<([u32; 2], u16)>,
    /// The colour of each edge (face edges and loose lines, as vertex pairs) that has one of its own, as a line read from a
    /// drawing keeps its colour (DXF); the rest are drawn in the default edge colour. Only edges that are still there count.
    pub edge_colors: Vec<([u32; 2], [u8; 3])>,
    /// The layers that are switched off, as the scene has them (`Scene::sync_layers` keeps this up to date): what is on one
    /// is hidden the way Hide hides it, but View > Hidden Geometry does not show it.
    pub layers_off: Vec<u16>,
    /// The openings in each face (a wall's window): loops of vertices wound the other way round from the face's outline, in
    /// the face's plane and inside it. May be shorter than `faces`: the rest have none.
    pub holes: Vec<Vec<Vec<u32>>>,
    /// The identity of each face (see [`FaceId`]); the operations that remove or reorder faces keep it in step. May be shorter
    /// than `faces`: the rest have none yet (0).
    pub face_ids: Vec<FaceId>,
    /// The identity of each vertex (see [`VertexId`]); the operations that drop or renumber vertices keep it in step. May be
    /// shorter than `positions`: the rest have none yet (0).
    pub vertex_ids: Vec<VertexId>,
}

impl Mesh {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_vertex(&mut self, p: [f64; 3]) -> u32 {
        self.positions.push(p);
        (self.positions.len() - 1) as u32
    }

    pub fn add_face(&mut self, indices: Vec<u32>) {
        debug_assert!(indices.len() >= 3);
        self.faces.push(indices);
    }

    /// The identity of face `f` (0: none yet).
    pub fn face_id(&self, f: usize) -> FaceId {
        self.face_ids.get(f).copied().unwrap_or(0)
    }

    /// Gives face `f` the identity `id`.
    pub fn set_face_id(&mut self, f: usize, id: FaceId) {
        if self.face_ids.len() <= f {
            if id == 0 {
                return;
            }
            self.face_ids.resize(f + 1, 0);
        }
        self.face_ids[f] = id;
        while self.face_ids.last() == Some(&0) {
            self.face_ids.pop();
        }
    }

    /// The identity of vertex `v` (0: none yet).
    pub fn vertex_id(&self, v: u32) -> VertexId {
        self.vertex_ids.get(v as usize).copied().unwrap_or(0)
    }

    /// Gives vertex `v` the identity `id`.
    pub fn set_vertex_id(&mut self, v: u32, id: VertexId) {
        let v = v as usize;
        if self.vertex_ids.len() <= v {
            if id == 0 {
                return;
            }
            self.vertex_ids.resize(v + 1, 0);
        }
        self.vertex_ids[v] = id;
        while self.vertex_ids.last() == Some(&0) {
            self.vertex_ids.pop();
        }
    }

    /// The colour face `f` is painted, if any.
    pub fn color_of(&self, f: usize) -> Option<Paint> {
        self.colors.get(f).copied().flatten()
    }

    /// Paints face `f` (None: back to the default material).
    pub fn set_color(&mut self, f: usize, c: Option<Paint>) {
        if self.colors.len() <= f {
            if c.is_none() {
                return;
            }
            self.colors.resize(f + 1, None);
        }
        self.colors[f] = c;
    }

    /// Whether face `f` is not shown: hidden (Hide), or on a layer that is switched off. Not drawn, picked, snapped to or
    /// exported; the Solid Tools still count it as part of a solid it closes.
    pub fn is_hidden(&self, f: usize) -> bool {
        self.hide_flag(f) || self.face_off(f)
    }

    /// Whether Hide hid face `f` (what a `.ddls` file records, and Unhide undoes).
    pub fn hide_flag(&self, f: usize) -> bool {
        self.hidden.get(f).copied().unwrap_or(false)
    }

    /// Whether face `f` is drawn, and may be picked: not on a layer switched off, and not hidden unless `show_hidden`
    /// (View > Hidden Geometry).
    pub fn is_shown(&self, f: usize, show_hidden: bool) -> bool {
        !self.face_off(f) && (show_hidden || !self.hide_flag(f))
    }

    /// Hides or shows face `f`.
    pub fn set_hidden(&mut self, f: usize, hidden: bool) {
        if self.hidden.len() <= f {
            if !hidden {
                return;
            }
            self.hidden.resize(f + 1, false);
        }
        self.hidden[f] = hidden;
        while self.hidden.last() == Some(&false) {
            self.hidden.pop();
        }
    }

    /// Whether the edge between vertices `a` and `b` is not shown: hidden, or on a layer that is switched off.
    pub fn edge_hidden(&self, a: u32, b: u32) -> bool {
        self.edge_hide_flag(a, b) || self.edge_off(a, b)
    }

    /// Whether the edge or loose line between `a` and `b` is drawn, and may be picked: as [`Mesh::is_shown`] for a face.
    pub fn edge_shown(&self, a: u32, b: u32, show_hidden: bool) -> bool {
        !self.edge_off(a, b) && (show_hidden || !self.edge_hide_flag(a, b))
    }

    /// Whether Hide hid the edge between `a` and `b`.
    pub fn edge_hide_flag(&self, a: u32, b: u32) -> bool {
        self.hidden_edges.iter().any(|&[x, y]| (x == a && y == b) || (x == b && y == a))
    }

    /// Hides or shows the edge between `a` and `b` (a face edge or a loose line).
    pub fn set_edge_hidden(&mut self, a: u32, b: u32, hidden: bool) {
        self.hidden_edges.retain(|&[x, y]| !((x == a && y == b) || (x == b && y == a)));
        if hidden {
            self.hidden_edges.push([a.min(b), a.max(b)]);
        }
    }

    /// The layer face `f` is on.
    pub fn layer_of(&self, f: usize) -> u16 {
        self.face_layers.get(f).copied().unwrap_or(0)
    }

    /// Puts face `f` on `layer`.
    pub fn set_layer(&mut self, f: usize, layer: u16) {
        set_face_layer(&mut self.face_layers, f, layer);
    }

    /// The layer the edge between `a` and `b` is on.
    pub fn edge_layer(&self, a: u32, b: u32) -> u16 {
        edge_layer_of(&self.edge_layers, a, b)
    }

    /// Puts the edge between `a` and `b` (a face edge or a loose line) on `layer`.
    pub fn set_edge_layer(&mut self, a: u32, b: u32, layer: u16) {
        set_edge_layer_in(&mut self.edge_layers, a, b, layer);
    }

    /// The colour of the edge between `a` and `b`, when it has one of its own.
    pub fn edge_color(&self, a: u32, b: u32) -> Option<[u8; 3]> {
        self.edge_colors.iter().find(|&&([x, y], _)| (x == a && y == b) || (x == b && y == a)).map(|&(_, c)| c)
    }

    /// Gives the edge between `a` and `b` (a face edge or a loose line) the colour `c` (None: the default edge colour).
    pub fn set_edge_color(&mut self, a: u32, b: u32, c: Option<[u8; 3]>) {
        self.edge_colors.retain(|&([x, y], _)| !((x == a && y == b) || (x == b && y == a)));
        if let Some(c) = c {
            self.edge_colors.push(([a.min(b), a.max(b)], c));
        }
    }

    /// What a group or component painted `p` shows of this mesh, as SketchUp's material on one paints what has the default
    /// material: each face with no colour of its own painted `p`, and each loose line with none drawn in its colour. Face
    /// edges keep the edge colour.
    pub fn paint_unpainted(&mut self, p: Paint) {
        for f in 0..self.faces.len() {
            if self.color_of(f).is_none() {
                self.set_color(f, Some(p));
            }
        }
        let mut coloured: std::collections::HashSet<(u32, u32)> =
            self.edge_colors.iter().map(|&([a, b], _)| (a.min(b), a.max(b))).collect();
        for &[a, b] in &self.lines {
            if coloured.insert((a.min(b), a.max(b))) {
                self.edge_colors.push(([a.min(b), a.max(b)], p.rgb));
            }
        }
    }

    /// How many of its edges (face edges and loose lines) have a colour of their own: what a file that holds no such colour
    /// leaves out.
    pub fn colored_edge_count(&self) -> usize {
        if self.edge_colors.is_empty() {
            return 0;
        }
        let there = self.all_edges();
        let mut colored: Vec<(u32, u32)> =
            self.edge_colors.iter().map(|&([a, b], _)| (a.min(b), a.max(b))).filter(|e| there.binary_search(e).is_ok()).collect();
        colored.sort_unstable();
        colored.dedup();
        colored.len()
    }

    /// Puts each edge of the faces from `first` on that is not among `old` (the edges there were before a tool made those
    /// faces) on its face's layer: what a tool makes from a face on a layer goes there whole.
    pub fn layer_new_edges(&mut self, first: usize, old: &std::collections::HashSet<(u32, u32)>) {
        let new: Vec<(u32, u32, u16)> = self
            .face_edges()
            .filter(|&(f, a, b)| f >= first && !old.contains(&(a.min(b), a.max(b))))
            .map(|(f, a, b)| (a, b, self.layer_of(f)))
            .filter(|&(.., l)| l != 0)
            .collect();
        for (a, b, l) in new {
            self.set_edge_layer(a, b, l);
        }
    }

    /// Whether face `f` is on a layer that is switched off.
    pub fn face_off(&self, f: usize) -> bool {
        !self.layers_off.is_empty() && self.layers_off.contains(&self.layer_of(f))
    }

    /// Whether the edge between `a` and `b` is on a layer that is switched off.
    pub fn edge_off(&self, a: u32, b: u32) -> bool {
        !self.layers_off.is_empty() && self.layers_off.contains(&self.edge_layer(a, b))
    }

    /// Whether anything here is on a layer that is switched off.
    pub fn has_layer_off(&self) -> bool {
        !self.layers_off.is_empty()
            && (self.face_layers.iter().any(|l| self.layers_off.contains(l))
                || self.edge_layers.iter().any(|(_, l)| self.layers_off.contains(l)))
    }

    /// Whether anything in this mesh is hidden by Hide.
    pub fn has_hide_flags(&self) -> bool {
        self.hidden.iter().any(|&h| h) || !self.hidden_edges.is_empty()
    }

    /// Whether anything in this mesh is not shown: hidden, or on a layer that is switched off.
    pub fn has_hidden(&self) -> bool {
        self.has_hide_flags() || self.has_layer_off()
    }

    /// Everything shown again (Unhide All). Returns whether anything was hidden. A layer switched off stays off.
    pub fn show_all(&mut self) -> bool {
        let was = self.has_hide_flags();
        self.hidden.clear();
        self.hidden_edges.clear();
        was
    }

    /// This mesh without what is not shown: the hidden faces and the hidden loose lines go (a hidden face edge stays while a
    /// shown face has it, hidden still), and the vertices nothing uses any more. What is exported, drawn and counted is this.
    pub fn without_hidden(&self) -> Mesh {
        if !self.has_hidden() {
            return self.clone();
        }
        let mut m = self.clone();
        for f in (0..m.faces.len()).rev() {
            if self.is_hidden(f) {
                m.remove_face(f);
            }
        }
        m.lines.retain(|&[a, b]| !self.edge_hidden(a, b));
        let edges: std::collections::HashSet<(u32, u32)> = m.edges().into_iter().collect();
        m.seams.retain(|&[a, b]| edges.contains(&(a.min(b), a.max(b))));
        // a hidden edge of a shown face stays hidden
        m.hidden_edges.retain(|&[a, b]| edges.contains(&(a.min(b), a.max(b))));
        let lines: std::collections::HashSet<(u32, u32)> = m.lines.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
        m.edge_layers.retain(|&([a, b], _)| edges.contains(&(a.min(b), a.max(b))) || lines.contains(&(a.min(b), a.max(b))));
        m.edge_colors.retain(|&([a, b], _)| edges.contains(&(a.min(b), a.max(b))) || lines.contains(&(a.min(b), a.max(b))));
        m.compact();
        m
    }

    /// Only what Hide hid here, as geometry to draw (View > Hidden Geometry shows it faded where [`Mesh::without_hidden`]
    /// left it out): the hidden faces, and the hidden edges and loose lines as lines, with nothing hidden in it any more. An
    /// edge of a hidden face that a shown face has too is left to that face (not drawn twice). What is on a layer that is off
    /// stays out.
    pub fn hidden_only(&self) -> Mesh {
        if !self.has_hide_flags() {
            return Mesh::new();
        }
        let mut m = Mesh { positions: self.positions.clone(), ..Mesh::default() };
        for f in (0..self.faces.len()).filter(|&f| self.hide_flag(f) && !self.face_off(f)) {
            m.faces.push(self.faces[f].clone());
            let n = m.faces.len() - 1;
            m.set_color(n, self.color_of(f));
            m.set_holes(n, self.holes_of(f).to_vec());
        }
        let pair = |[a, b]: [u32; 2]| (a.min(b), a.max(b));
        let there: std::collections::HashSet<(u32, u32)> = self.all_edges().into_iter().collect();
        m.lines = self.hidden_edges.iter().copied().filter(|&e| there.contains(&pair(e)) && !self.edge_off(e[0], e[1])).collect();
        // the edges drawn already: a shown face's, and the seams, which are never drawn
        let lines: std::collections::HashSet<(u32, u32)> = m.lines.iter().map(|&e| pair(e)).collect();
        let shown: std::collections::HashSet<(u32, u32)> = self
            .face_edges()
            .filter(|&(f, _, _)| !self.is_hidden(f))
            .map(|(_, a, b)| pair([a, b]))
            .chain(self.seams.iter().map(|&e| pair(e)))
            .collect();
        m.seams = m.edges().into_iter().filter(|e| shown.contains(e) && !lines.contains(e)).map(|(a, b)| [a, b]).collect();
        m.compact();
        m
    }

    /// The openings in face `f` (none for most faces).
    pub fn holes_of(&self, f: usize) -> &[Vec<u32>] {
        self.holes.get(f).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Sets the openings in face `f`.
    pub fn set_holes(&mut self, f: usize, holes: Vec<Vec<u32>>) {
        if self.holes.len() <= f {
            if holes.is_empty() {
                return;
            }
            self.holes.resize(f + 1, Vec::new());
        }
        self.holes[f] = holes;
    }

    /// Face `f`'s outline, then its holes.
    pub fn loops(&self, f: usize) -> impl Iterator<Item = &Vec<u32>> {
        std::iter::once(&self.faces[f]).chain(self.holes_of(f))
    }

    /// Each face's edges as directed vertex pairs, outline and holes: (face, from, to).
    pub fn face_edges(&self) -> impl Iterator<Item = (usize, u32, u32)> + '_ {
        (0..self.faces.len()).flat_map(move |f| self.loops(f).flat_map(move |r| (0..r.len()).map(move |i| (f, r[i], r[(i + 1) % r.len()]))))
    }

    /// Removes face `f`, its colour and its holes; later faces move down one. Returns its outline (its holes are in
    /// [`Mesh::remove_face_loops`]).
    pub fn remove_face(&mut self, f: usize) -> Vec<u32> {
        self.remove_face_loops(f).0
    }

    /// Removes face `f`, its colour and its holes; later faces move down one. Returns its outline and its holes.
    pub fn remove_face_loops(&mut self, f: usize) -> (Vec<u32>, Vec<Vec<u32>>) {
        if f < self.colors.len() {
            self.colors.remove(f);
        }
        if f < self.face_ids.len() {
            self.face_ids.remove(f);
        }
        if f < self.hidden.len() {
            self.hidden.remove(f);
        }
        if f < self.face_layers.len() {
            self.face_layers.remove(f);
        }
        let holes = if f < self.holes.len() { self.holes.remove(f) } else { Vec::new() };
        (self.faces.remove(f), holes)
    }

    /// The triangles of face `f`, holes left open.
    pub fn triangulate_face(&self, f: usize) -> Vec<[u32; 3]> {
        let holes = self.holes_of(f);
        if holes.is_empty() {
            triangulate(&self.positions, &self.faces[f])
        } else {
            triangulate_with_holes(&self.positions, &self.faces[f], holes)
        }
    }

    /// How close two points or planes must be to count as the same, for this mesh: its size x 1e-7 (a 10 m house: 1 um; a
    /// 10 mm part: 1 nm), so small models keep their detail and large ones are not split by rounding. At least 1e-10 m.
    /// While a part of a mesh is edited on its own ([`crate::HalfEdgeMesh::edit_near`]) the rest of that mesh counts too.
    pub fn tolerance(&self) -> f64 {
        tolerance_within(bounds_of(self.positions.iter().chain(AROUND.get().iter().flat_map(|(lo, hi)| [lo, hi]))))
    }

    /// Axis-aligned bounds as (min, max), or None if the mesh has no vertices.
    pub fn bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        bounds_of(self.positions.iter())
    }

    /// Undirected edges as (low, high) vertex pairs, each listed once, sorted.
    pub fn edges(&self) -> Vec<(u32, u32)> {
        sorted_pairs(self.face_edges().map(|(_, a, b)| [a, b]))
    }

    /// Every edge to draw and snap to: the faces' edges and the loose lines, (low, high), each once, sorted.
    pub fn all_edges(&self) -> Vec<(u32, u32)> {
        sorted_pairs(self.face_edges().map(|(_, a, b)| [a, b]).chain(self.lines.iter().copied()))
    }

    /// The edges to draw and snap to: [`Mesh::all_edges`] without the hidden seams and the hidden edges.
    pub fn visible_edges(&self) -> Vec<(u32, u32)> {
        self.edges_to_draw(false)
    }

    /// [`Mesh::visible_edges`]; with `show_hidden` the hidden edges are in it too (View > Hidden Geometry).
    pub fn edges_to_draw(&self, show_hidden: bool) -> Vec<(u32, u32)> {
        self.drawn_from(self.all_edges().into_iter(), show_hidden)
    }

    /// `all`, which must be [`Mesh::all_edges`] (sorted, each once), without the hidden seams and hidden edges and those on
    /// a layer that is off (the hidden edges stay with `show_hidden`).
    pub(crate) fn drawn_from(&self, all: impl Iterator<Item = (u32, u32)>, show_hidden: bool) -> Vec<(u32, u32)> {
        let hidden = self.not_drawn(show_hidden);
        // both sorted, so walked side by side (an imported model has tens of thousands of seams)
        let mut seam = hidden.iter().peekable();
        all.filter(|e| {
            while seam.next_if(|s| *s < e).is_some() {}
            seam.peek() != Some(&e)
        })
        .collect()
    }

    /// The edges that are not drawn though they are edges: the seams, the hidden edges (unless `show_hidden`) and those on a
    /// layer that is off; (low, high), each once, sorted.
    pub(crate) fn not_drawn(&self, show_hidden: bool) -> Vec<(u32, u32)> {
        let off: Vec<[u32; 2]> = if self.layers_off.is_empty() {
            Vec::new()
        } else {
            self.edge_layers.iter().filter(|(_, l)| self.layers_off.contains(l)).map(|&(e, _)| e).collect()
        };
        if show_hidden {
            sorted_pairs(self.seams.iter().chain(&off).copied())
        } else {
            sorted_pairs(self.seams.iter().chain(&self.hidden_edges).chain(&off).copied())
        }
    }

    /// Nearest face hit by a ray, as (face index, distance along the ray).
    /// Faces are treated as two-sided. Works on any mesh, including
    /// non-manifold imports that cannot become a half-edge mesh.
    pub fn pick_face(&self, origin: [f64; 3], dir: [f64; 3]) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for f in (0..self.faces.len()).filter(|&f| !self.is_hidden(f)) {
            for tri in self.triangulate_face(f) {
                if let Some(t) = ray_triangle(origin, dir, tri.map(|v| self.positions[v as usize])) {
                    if best.is_none_or(|(_, bt)| t < bt) {
                        best = Some((f, t));
                    }
                }
            }
        }
        best
    }

    /// Each face's triangles (ear clipping), in face order: worked out once and kept by a caller that picks or draws often.
    /// A hidden face has none (it is not drawn, and so not picked).
    pub fn face_triangles(&self) -> Vec<Vec<[u32; 3]>> {
        self.face_triangles_with(false)
    }

    /// [`Mesh::face_triangles`]; with `show_hidden` the hidden faces have theirs too (View > Hidden Geometry).
    pub fn face_triangles_with(&self, show_hidden: bool) -> Vec<Vec<[u32; 3]>> {
        (0..self.faces.len()).map(|f| if !self.is_shown(f, show_hidden) { Vec::new() } else { self.triangulate_face(f) }).collect()
    }

    /// [`Mesh::pick_face`] with the triangles already worked out ([`Mesh::face_triangles`] of this mesh): no ear clipping
    /// on every call, so it is quick enough for every mouse move on a large model.
    pub fn pick_triangles(&self, tris: &[Vec<[u32; 3]>], origin: [f64; 3], dir: [f64; 3]) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for (f, ts) in tris.iter().enumerate() {
            for tri in ts {
                if let Some(t) = ray_triangle(origin, dir, tri.map(|v| self.positions[v as usize])) {
                    if best.is_none_or(|(_, bt)| t < bt) {
                        best = Some((f, t));
                    }
                }
            }
        }
        best
    }

    /// Every face as a plain polygon, for formats that cannot hold holes: a face without holes as it is, one with holes as
    /// its triangles. Colours are not carried. Returns the polygons and, for each, the face it came from.
    pub fn polygons(&self) -> (Vec<Vec<u32>>, Vec<usize>) {
        let mut out = Vec::new();
        let mut from = Vec::new();
        for f in 0..self.faces.len() {
            if self.holes_of(f).is_empty() {
                out.push(self.faces[f].clone());
                from.push(f);
            } else {
                for t in self.triangulate_face(f) {
                    out.push(t.to_vec());
                    from.push(f);
                }
            }
        }
        (out, from)
    }

    /// Triangulates every face (ear clipping, so concave faces are correct).
    pub fn triangles(&self) -> Vec<[u32; 3]> {
        (0..self.faces.len()).flat_map(|f| self.triangulate_face(f)).collect()
    }

    /// This mesh with every point sent through `xf`. A mirroring transform (negative determinant) turns the faces round, so
    /// they still face outward.
    pub fn transformed(&self, xf: &crate::scene::Xform) -> Mesh {
        let mut m = self.clone();
        for p in &mut m.positions {
            *p = xf.apply(*p);
        }
        if xf.det() < 0.0 {
            for f in m.faces.iter_mut().chain(m.holes.iter_mut().flatten()) {
                f.reverse();
            }
        }
        m
    }

    /// Adds `other`'s vertices, faces, lines, seams and colours after this mesh's own (nothing is joined). The faces added have no identity yet.
    pub fn append(&mut self, other: &Mesh) {
        let base = self.positions.len() as u32;
        let faces_before = self.faces.len();
        self.positions.extend_from_slice(&other.positions);
        self.faces.extend(other.faces.iter().map(|f| f.iter().map(|v| v + base).collect()));
        self.lines.extend(other.lines.iter().map(|l| l.map(|v| v + base)));
        self.seams.extend(other.seams.iter().map(|l| l.map(|v| v + base)));
        self.hidden_edges.extend(other.hidden_edges.iter().map(|l| l.map(|v| v + base)));
        self.edge_layers.extend(other.edge_layers.iter().map(|&(l, n)| (l.map(|v| v + base), n)));
        self.edge_colors.extend(other.edge_colors.iter().map(|&(l, c)| (l.map(|v| v + base), c)));
        for (i, &l) in other.face_layers.iter().enumerate() {
            self.set_layer(faces_before + i, l);
        }
        for (i, c) in other.colors.iter().enumerate() {
            if c.is_some() {
                self.set_color(faces_before + i, *c);
            }
        }
        for (i, &h) in other.hidden.iter().enumerate() {
            if h {
                self.set_hidden(faces_before + i, true);
            }
        }
        for (i, h) in other.holes.iter().enumerate() {
            self.set_holes(faces_before + i, h.iter().map(|r| r.iter().map(|v| v + base).collect()).collect());
        }
    }

    /// Like [`Mesh::append`], but a vertex of `other` within `tol` of one already here becomes that vertex, so the two
    /// share their touching corners and edges. A line of `other` that lands on an edge already here is not added again.
    pub fn append_welded(&mut self, other: &Mesh, tol: f64) {
        let key = |p: [f64; 3]| p.map(|c| (c / tol).round() as i64);
        let mut at: std::collections::HashMap<[i64; 3], u32> = std::collections::HashMap::new();
        for (i, &p) in self.positions.iter().enumerate() {
            at.entry(key(p)).or_insert(i as u32);
        }
        let map: Vec<u32> = other
            .positions
            .iter()
            .map(|&p| match at.get(&key(p)) {
                Some(&v) => v,
                None => {
                    let v = self.add_vertex(p);
                    at.insert(key(p), v);
                    v
                }
            })
            .collect();
        let faces_before = self.faces.len();
        self.faces.extend(other.faces.iter().map(|f| f.iter().map(|&v| map[v as usize]).collect()));
        // a line welded onto an edge already here (a line, or a face's edge) or onto one point is left out, with its Hide
        // flag, layer and colour: the edge here keeps its own
        let pair = |[a, b]: [u32; 2]| (a.min(b), a.max(b));
        let mut there: std::collections::HashSet<(u32, u32)> =
            if other.lines.is_empty() { Default::default() } else { self.all_edges().into_iter().collect() };
        let mut dropped = std::collections::HashSet::new();
        for l in &other.lines {
            let l = l.map(|v| map[v as usize]);
            if l[0] != l[1] && there.insert(pair(l)) {
                self.lines.push(l);
            } else {
                dropped.insert(pair(l));
            }
        }
        let kept = |l: &[u32; 2]| !dropped.contains(&pair(*l));
        self.seams.extend(other.seams.iter().map(|l| l.map(|v| map[v as usize])));
        self.hidden_edges.extend(other.hidden_edges.iter().map(|l| l.map(|v| map[v as usize])).filter(kept));
        self.edge_layers.extend(other.edge_layers.iter().map(|&(l, n)| (l.map(|v| map[v as usize]), n)).filter(|(l, _)| kept(l)));
        self.edge_colors.extend(other.edge_colors.iter().map(|&(l, c)| (l.map(|v| map[v as usize]), c)).filter(|(l, _)| kept(l)));
        for (i, &l) in other.face_layers.iter().enumerate() {
            self.set_layer(faces_before + i, l);
        }
        for (i, c) in other.colors.iter().enumerate() {
            if c.is_some() {
                self.set_color(faces_before + i, *c);
            }
        }
        for (i, &h) in other.hidden.iter().enumerate() {
            if h {
                self.set_hidden(faces_before + i, true);
            }
        }
        for (i, h) in other.holes.iter().enumerate() {
            self.set_holes(faces_before + i, h.iter().map(|r| r.iter().map(|&v| map[v as usize]).collect()).collect());
        }
    }

    /// [`Mesh::append_welded`] (with `weld`'s tolerance) or [`Mesh::append`], for geometry moved here rather than copied
    /// (Explode, Mirror in place): the faces and vertices added keep their identities in `other`, each one this mesh does not
    /// use already. A vertex welded onto one here is that vertex, with its identity.
    pub fn append_moved(&mut self, other: &Mesh, weld: Option<f64>) {
        let (faces_before, vertices_before) = (self.faces.len(), self.positions.len());
        match weld {
            Some(tol) => self.append_welded(other, tol),
            None => self.append(other),
        }
        let mut used: std::collections::HashSet<FaceId> = self.face_ids.iter().copied().collect();
        for f in 0..other.faces.len() {
            let id = other.face_id(f);
            if id != 0 && used.insert(id) {
                self.set_face_id(faces_before + f, id);
            }
        }
        // a vertex added is where one of `other`'s is (welding keeps the point it adds): the first of those gives its identity
        let mut used: std::collections::HashSet<VertexId> = self.vertex_ids.iter().copied().collect();
        let mut by_place: std::collections::HashMap<[u64; 3], VertexId> = std::collections::HashMap::new();
        for (v, p) in other.positions.iter().enumerate() {
            let id = other.vertex_id(v as u32);
            if id != 0 && !used.contains(&id) {
                by_place.entry(p.map(f64::to_bits)).or_insert(id);
            }
        }
        for v in vertices_before..self.positions.len() {
            if let Some(&id) = by_place.get(&self.positions[v].map(f64::to_bits)) {
                if used.insert(id) {
                    self.set_vertex_id(v as u32, id);
                }
            }
        }
    }

    /// Each face made of pieces joined by hidden seams (how a face with a hole was kept before faces had holes) becomes one
    /// face with its holes again. Only pieces lying in one plane are joined: a seam between faces at an angle is a soft edge
    /// (a curved wall) and stays. Returns how many faces were joined up.
    pub fn join_seamed_faces(&mut self) -> usize {
        use std::collections::{BTreeMap, HashMap, HashSet};
        if self.seams.is_empty() {
            return 0;
        }
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let seams: HashSet<(u32, u32)> = self.seams.iter().map(|&[a, b]| key(a, b)).collect();
        let tol = self.tolerance() * 10.0;
        let mut by_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (f, a, b) in self.face_edges() {
            if seams.contains(&key(a, b)) {
                by_edge.entry(key(a, b)).or_default().push(f);
            }
        }
        let mut parent: Vec<usize> = (0..self.faces.len()).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        // a piece of no area (its corners in a line, as splitting an outline with straight runs into triangles makes) lies in
        // no plane of its own: it joins the piece across its seam whatever that piece's plane
        let flat: Vec<bool> = (0..self.faces.len())
            .map(|f| {
                let r = &self.faces[f];
                let mut n = [0.0f64; 3];
                for i in 0..r.len() {
                    let (p, q) = (self.positions[r[i] as usize], self.positions[r[(i + 1) % r.len()] as usize]);
                    n[0] += (p[1] - q[1]) * (p[2] + q[2]);
                    n[1] += (p[2] - q[2]) * (p[0] + q[0]);
                    n[2] += (p[0] - q[0]) * (p[1] + q[1]);
                }
                (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() <= tol * tol
            })
            .collect();
        for faces in by_edge.values() {
            if let [a, b] = faces[..] {
                let same_plane = flat[a] || flat[b] || crate::merge::coplanar(self, a, b, tol);
                if a != b && same_plane && self.color_of(a) == self.color_of(b) {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    parent[ra] = rb;
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for f in 0..self.faces.len() {
            let r = find(&mut parent, f);
            groups.entry(r).or_default().push(f);
        }
        let mut joined = 0;
        let mut gone: Vec<usize> = Vec::new();
        for members in groups.values().filter(|g| g.len() > 1) {
            // the group's border: directed edges whose reverse is not in it (the seams inside cancel out)
            let directed: HashSet<(u32, u32)> =
                members.iter().flat_map(|&f| self.loops(f).flat_map(|r| (0..r.len()).map(move |i| (r[i], r[(i + 1) % r.len()])))).collect();
            let border: Vec<(u32, u32)> = directed.iter().copied().filter(|&(a, b)| !directed.contains(&(b, a))).collect();
            if border.is_empty() {
                continue;
            }
            // the outline is the loop wound like the pieces (largest area that way); the rest are holes
            // (from a piece with an area: one of no area has no plane)
            let with_area = members.iter().copied().find(|&f| !flat[f]).unwrap_or(members[0]);
            let n = crate::imprint::face_plane(self, &self.faces[with_area]).map(|(n, _)| n).unwrap_or([0.0, 0.0, 1.0]);
            let Some(mut loops) = border_loops(&self.positions, &border, n) else { continue };
            // twice the area, signed by the way round it runs about the pieces' normal
            let area = |r: &Vec<u32>| {
                let mut s = [0.0f64; 3];
                for i in 0..r.len() {
                    let (p, q) = (self.positions[r[i] as usize], self.positions[r[(i + 1) % r.len()] as usize]);
                    s[0] += (p[1] - q[1]) * (p[2] + q[2]);
                    s[1] += (p[2] - q[2]) * (p[0] + q[0]);
                    s[2] += (p[0] - q[0]) * (p[1] + q[1]);
                }
                s[0] * n[0] + s[1] * n[1] + s[2] * n[2]
            };
            let Some(outer) = (0..loops.len()).max_by(|&a, &b| area(&loops[a]).total_cmp(&area(&loops[b]))) else { continue };
            if area(&loops[outer]) <= 0.0 || loops.iter().enumerate().any(|(i, l)| i != outer && area(l) >= 0.0) {
                continue; // not one outline round holes: left as it is
            }
            let first = members[0];
            let outline = loops.remove(outer);
            self.faces[first] = outline;
            self.set_holes(first, loops);
            gone.extend(members[1..].iter().copied());
            joined += 1;
        }
        gone.sort_unstable_by(|a, b| b.cmp(a));
        for f in gone {
            self.remove_face(f);
        }
        let edges: HashSet<(u32, u32)> = self.edges().into_iter().collect();
        self.seams.retain(|&[a, b]| edges.contains(&key(a, b)));
        joined
    }

    /// Splits off `faces` (Make Group): returns (what is left, the faces taken). The faces taken keep their colours and
    /// seams; an edge they share with a face left behind stays with that face too, so each side keeps a whole outline.
    /// Both come back without unused vertices.
    pub fn extract(&self, faces: &[usize]) -> (Mesh, Mesh) {
        let take: std::collections::HashSet<usize> = faces.iter().copied().collect();
        let mut rest = Mesh {
            positions: self.positions.clone(),
            vertex_ids: self.vertex_ids.clone(),
            lines: self.lines.clone(),
            seams: self.seams.clone(),
            hidden_edges: self.hidden_edges.clone(),
            edge_layers: self.edge_layers.clone(),
            edge_colors: self.edge_colors.clone(),
            layers_off: self.layers_off.clone(),
            ..Default::default()
        };
        let mut part = Mesh {
            positions: self.positions.clone(),
            vertex_ids: self.vertex_ids.clone(),
            seams: self.seams.clone(),
            hidden_edges: self.hidden_edges.clone(),
            edge_layers: self.edge_layers.clone(),
            edge_colors: self.edge_colors.clone(),
            layers_off: self.layers_off.clone(),
            ..Default::default()
        };
        for (i, f) in self.faces.iter().enumerate() {
            let side = if take.contains(&i) { &mut part } else { &mut rest };
            side.faces.push(f.clone());
            let n = side.faces.len() - 1;
            side.set_color(n, self.color_of(i));
            side.set_hidden(n, self.hide_flag(i));
            side.set_layer(n, self.layer_of(i));
            side.set_face_id(n, self.face_id(i));
            side.set_holes(n, self.holes_of(i).to_vec());
        }
        for m in [&mut rest, &mut part] {
            let edges: std::collections::HashSet<(u32, u32)> = m.edges().into_iter().collect();
            m.seams.retain(|&[a, b]| edges.contains(&(a.min(b), a.max(b))));
            let lines: std::collections::HashSet<(u32, u32)> = m.lines.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
            m.hidden_edges.retain(|&[a, b]| edges.contains(&(a.min(b), a.max(b))) || lines.contains(&(a.min(b), a.max(b))));
            m.edge_layers.retain(|&([a, b], _)| edges.contains(&(a.min(b), a.max(b))) || lines.contains(&(a.min(b), a.max(b))));
            m.edge_colors.retain(|&([a, b], _)| edges.contains(&(a.min(b), a.max(b))) || lines.contains(&(a.min(b), a.max(b))));
            m.compact();
        }
        (rest, part)
    }

    /// Drops vertices no face, line or seam uses, renumbering the rest in order (each keeps its identity). An edge's colour
    /// keeps no vertex: it goes when its edge's ends do.
    pub fn compact(&mut self) {
        let mut used = vec![false; self.positions.len()];
        for v in self
            .faces
            .iter()
            .flatten()
            .chain(self.holes.iter().flatten().flatten())
            .chain(self.lines.iter().flatten())
            .chain(self.seams.iter().flatten())
            .chain(self.hidden_edges.iter().flatten())
            .chain(self.edge_layers.iter().flat_map(|(e, _)| e))
        {
            used[*v as usize] = true;
        }
        self.edge_colors.retain(|&([a, b], _)| used[a as usize] && used[b as usize]);
        let mut map = vec![u32::MAX; self.positions.len()];
        let mut kept = Vec::new();
        let mut ids = Vec::new();
        for (i, p) in self.positions.iter().enumerate() {
            if used[i] {
                map[i] = kept.len() as u32;
                kept.push(*p);
                ids.push(self.vertex_id(i as u32));
            }
        }
        self.positions = kept;
        while ids.last() == Some(&0) {
            ids.pop();
        }
        self.vertex_ids = ids;
        for f in self.faces.iter_mut().chain(self.holes.iter_mut().flatten()) {
            for v in f.iter_mut() {
                *v = map[*v as usize];
            }
        }
        for l in self.lines.iter_mut().chain(self.seams.iter_mut()).chain(self.hidden_edges.iter_mut()) {
            *l = l.map(|v| map[v as usize]);
        }
        for (l, _) in &mut self.edge_layers {
            *l = l.map(|v| map[v as usize]);
        }
        for (l, _) in &mut self.edge_colors {
            *l = l.map(|v| map[v as usize]);
        }
    }
}

thread_local! {
    /// The bounds of the rest of a mesh while a part of it is edited on its own (see [`with_around`]).
    static AROUND: std::cell::Cell<Option<([f64; 3], [f64; 3])>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`Mesh::tolerance`] taking in `around`, the bounds of the rest of the mesh a part was taken from, so the part
/// has the whole mesh's tolerance (see [`crate::HalfEdgeMesh::edit_near`]).
pub(crate) fn with_around<R>(around: Option<([f64; 3], [f64; 3])>, f: impl FnOnce() -> R) -> R {
    struct Back(Option<([f64; 3], [f64; 3])>);
    impl Drop for Back {
        fn drop(&mut self) {
            AROUND.set(self.0);
        }
    }
    let _back = Back(AROUND.replace(around));
    f()
}

/// The bounds of `points` as (min, max), None for none.
pub(crate) fn bounds_of<'a>(points: impl Iterator<Item = &'a [f64; 3]>) -> Option<([f64; 3], [f64; 3])> {
    points.fold(None, |b, p| {
        let (mut lo, mut hi) = b.unwrap_or((*p, *p));
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
        Some((lo, hi))
    })
}

/// [`Mesh::tolerance`] of points with these bounds.
pub(crate) fn tolerance_within(bounds: Option<([f64; 3], [f64; 3])>) -> f64 {
    let size = bounds.map_or(0.0, |(lo, hi)| (0..3).map(|i| (hi[i] - lo[i]).powi(2)).sum::<f64>().sqrt());
    // the largest coordinate is at a corner of the bounds; far from the origin, rounding grows with the coordinates themselves
    let reach = bounds.map_or(0.0, |(lo, hi)| (0..3).fold(0.0f64, |m, i| m.max(lo[i].abs()).max(hi[i].abs())));
    (size * 1e-7).max(reach * 1e-12).max(1e-10)
}

/// The loops the directed edges `border` make, each edge used once, about the normal `n` (the side the face they bound faces).
/// Where loops touch at a corner (two holes meeting at a point, as letters in a hatch do), the corner has two ways on: the
/// one turning least counter-clockwise from the way back is taken, which keeps the face on the left and each loop to itself.
/// None when an edge leads to a corner with no way on.
pub(crate) fn border_loops(positions: &[[f64; 3]], border: &[(u32, u32)], n: [f64; 3]) -> Option<Vec<Vec<u32>>> {
    use std::collections::{BTreeSet, HashMap};
    let mut outs: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in border {
        outs.entry(a).or_default().push(b);
    }
    let at_pos = |v: u32| positions[v as usize];
    let pick = |prev: u32, at: u32, ways: &[u32]| -> Option<u32> {
        let (o, b) = (at_pos(at), at_pos(prev));
        let back = [b[0] - o[0], b[1] - o[1], b[2] - o[2]];
        let turn = |w: u32| {
            let q = at_pos(w);
            let d = [q[0] - o[0], q[1] - o[1], q[2] - o[2]];
            let c = [back[1] * d[2] - back[2] * d[1], back[2] * d[0] - back[0] * d[2], back[0] * d[1] - back[1] * d[0]];
            let a = (c[0] * n[0] + c[1] * n[1] + c[2] * n[2]).atan2(back[0] * d[0] + back[1] * d[1] + back[2] * d[2]);
            if a <= 0.0 {
                a + std::f64::consts::TAU
            } else {
                a
            }
        };
        ways.iter().copied().min_by(|&x, &y| turn(x).total_cmp(&turn(y)).then(x.cmp(&y)))
    };
    let mut unused: BTreeSet<(u32, u32)> = border.iter().copied().collect();
    let mut loops: Vec<Vec<u32>> = Vec::new();
    while let Some((start, first_to)) = unused.pop_first() {
        let mut lp = vec![start];
        let (mut prev, mut at) = (start, first_to);
        while at != start {
            lp.push(at);
            let ways: Vec<u32> =
                outs.get(&at).map(|w| w.iter().copied().filter(|&w| unused.contains(&(at, w))).collect()).unwrap_or_default();
            let w = pick(prev, at, &ways)?;
            unused.remove(&(at, w));
            (prev, at) = (at, w);
        }
        loops.push(lp);
    }
    Some(loops)
}

/// Puts face `f` on `layer` in a sparse list of faces' layers (Layer0 is the rest).
pub(crate) fn set_face_layer(face_layers: &mut Vec<u16>, f: usize, layer: u16) {
    if face_layers.len() <= f {
        if layer == 0 {
            return;
        }
        face_layers.resize(f + 1, 0);
    }
    face_layers[f] = layer;
    while face_layers.last() == Some(&0) {
        face_layers.pop();
    }
}

pub(crate) fn edge_layer_of(edge_layers: &[([u32; 2], u16)], a: u32, b: u32) -> u16 {
    edge_layers.iter().find(|&&([x, y], _)| (x == a && y == b) || (x == b && y == a)).map_or(0, |&(_, l)| l)
}

pub(crate) fn set_edge_layer_in(edge_layers: &mut Vec<([u32; 2], u16)>, a: u32, b: u32, layer: u16) {
    edge_layers.retain(|&([x, y], _)| !((x == a && y == b) || (x == b && y == a)));
    if layer != 0 {
        edge_layers.push(([a.min(b), a.max(b)], layer));
    }
}

/// Renumbers the layers in a face list and an edge list (layers deleted or merged): `f` maps each layer to its new number.
pub(crate) fn remap_layers(face_layers: &mut Vec<u16>, edge_layers: &mut Vec<([u32; 2], u16)>, f: impl Fn(u16) -> u16) {
    for l in face_layers.iter_mut() {
        *l = f(*l);
    }
    while face_layers.last() == Some(&0) {
        face_layers.pop();
    }
    for (_, l) in edge_layers.iter_mut() {
        *l = f(*l);
    }
    edge_layers.retain(|&(_, l)| l != 0);
}

/// Vertex pairs as (low, high), each once, sorted. Sorted as one number each (low in the high half), which orders them as
/// the pairs order, only quicker.
pub(crate) fn sorted_pairs(pairs: impl Iterator<Item = [u32; 2]>) -> Vec<(u32, u32)> {
    let mut keys: Vec<u64> = pairs.map(|[a, b]| (a.min(b) as u64) << 32 | a.max(b) as u64).collect();
    keys.sort_unstable();
    keys.dedup();
    keys.into_iter().map(|k| ((k >> 32) as u32, k as u32)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_triangulates_to_two() {
        let mut m = Mesh::new();
        let a = m.add_vertex([0.0, 0.0, 0.0]);
        let b = m.add_vertex([1.0, 0.0, 0.0]);
        let c = m.add_vertex([1.0, 1.0, 0.0]);
        let d = m.add_vertex([0.0, 1.0, 0.0]);
        m.add_face(vec![a, b, c, d]);
        assert_eq!(m.triangles().len(), 2);
        assert_eq!(m.edges(), vec![(0, 1), (0, 3), (1, 2), (2, 3)]);
        assert_eq!(m.bounds(), Some(([0.0; 3], [1.0, 1.0, 0.0])));
    }

    /// DAE-46: a line is shown, and may be picked, unless its layer is off (always) or it is hidden (unless hidden
    /// geometry is shown), as a face is.
    #[test]
    fn a_line_is_shown_unless_its_layer_is_off_or_it_is_hidden() {
        let mut m = Mesh::new();
        for p in [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.lines = vec![[0, 1], [1, 2]];
        assert!(m.edge_shown(0, 1, false) && m.edge_shown(1, 2, false));
        m.set_edge_hidden(0, 1, true);
        assert!(!m.edge_shown(1, 0, false) && m.edge_shown(1, 0, true));
        m.set_edge_layer(1, 2, 1);
        m.layers_off = vec![1];
        assert!(!m.edge_shown(2, 1, false) && !m.edge_shown(2, 1, true), "Hidden Geometry does not show a layer that is off");
    }

    /// DAE-90: an edge's colour stays with its edge: appended, welded (a line landing on one already there leaves that one's
    /// colour), split off with its face, through a half-edge mesh and back; it goes when its edge does, and keeps no vertex.
    #[test]
    fn an_edge_s_colour_stays_with_its_edge() {
        let (red, green, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
        // a square with its bottom edge blue, and two loose lines on from its corner, the first red
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 3.0, 0.0], [5.0, 5.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.lines = vec![[3, 4], [4, 5]];
        m.set_edge_color(4, 3, Some(red));
        m.set_edge_color(0, 1, Some(blue));
        assert_eq!((m.edge_color(3, 4), m.edge_color(1, 0), m.edge_color(4, 5)), (Some(red), Some(blue), None));
        m.set_edge_color(1, 0, None);
        assert_eq!(m.edge_color(0, 1), None);
        m.set_edge_color(0, 1, Some(blue));
        let colour = |m: &Mesh, p: [f64; 3], q: [f64; 3]| {
            let at = |c: [f64; 3]| m.positions.iter().position(|&x| x == c).expect("a vertex there") as u32;
            m.edge_color(at(p), at(q))
        };
        // appended and welded: a green line on the red one leaves it red, a new green line is green
        let mut other = Mesh::new();
        for p in [[0.0, 3.0, 0.0], [0.0, 1.0, 0.0], [9.0, 9.0, 0.0]] {
            other.add_vertex(p);
        }
        other.lines = vec![[0, 1], [0, 2]];
        other.set_edge_color(0, 1, Some(green));
        other.set_edge_color(0, 2, Some(green));
        let mut appended = m.clone();
        appended.append(&other);
        assert_eq!(appended.edge_color(6, 7), Some(green), "numbered on from the mesh's own vertices");
        let mut welded = m.clone();
        welded.append_welded(&other, 1e-9);
        assert_eq!(colour(&welded, [0.0, 1.0, 0.0], [0.0, 3.0, 0.0]), Some(red));
        assert_eq!(colour(&welded, [0.0, 3.0, 0.0], [9.0, 9.0, 0.0]), Some(green));
        // split off with the square: its edge keeps its colour there, the lines theirs in what is left
        let (rest, part) = m.extract(&[0]);
        assert_eq!(colour(&part, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), Some(blue));
        assert_eq!(part.edge_colors.len(), 1);
        assert_eq!(colour(&rest, [0.0, 1.0, 0.0], [0.0, 3.0, 0.0]), Some(red));
        assert_eq!(rest.edge_colors.len(), 1, "the square's edge went with it");
        // through a half-edge mesh and back; a colour whose edge is gone is not kept, nor counted
        let mut stale = m.clone();
        stale.set_edge_color(1, 5, Some(green));
        let mut twice = stale.clone();
        twice.edge_colors.push(([4, 3], green));
        assert_eq!(twice.colored_edge_count(), 2, "the red line (listed twice) and the blue edge");
        let back = crate::HalfEdgeMesh::from_mesh(&stale).unwrap().to_mesh();
        assert_eq!(back.edge_colors, m.edge_colors);
        // a hidden line's colour goes with it, and a colour keeps no vertex its edge no longer uses
        let mut hidden = m.clone();
        hidden.set_edge_hidden(3, 4, true);
        let shown = hidden.without_hidden();
        assert_eq!(shown.edge_colors.len(), 1);
        assert_eq!(colour(&shown, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]), Some(blue));
        let mut gone = m.clone();
        gone.lines.remove(1);
        gone.lines.remove(0);
        gone.compact();
        assert_eq!(gone.positions.len(), 4, "the lines' far ends go");
        assert_eq!(gone.edge_colors, [([0, 1], blue)]);
    }

    /// DAE-96: a group's paint shows on its faces and loose lines with no colour of their own; a face painted, a line with a
    /// colour and a face edge keep theirs.
    #[test]
    fn a_group_s_paint_shows_on_what_has_no_colour_of_its_own() {
        let (red, blue) = ([255, 0, 0], [0, 0, 255]);
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        m.add_face(vec![1, 3, 2]);
        m.set_color(1, Some(blue.into()));
        m.lines = vec![[3, 4], [5, 4], [4, 5]];
        m.set_edge_color(3, 4, Some(blue));
        m.paint_unpainted(Paint { rgb: red, texture: Some(2) });
        assert_eq!((m.color_of(0), m.color_of(1)), (Some(Paint { rgb: red, texture: Some(2) }), Some(blue.into())));
        assert_eq!((m.edge_color(4, 3), m.edge_color(5, 4)), (Some(blue), Some(red)));
        assert_eq!(m.edge_colors.len(), 2, "a line listed twice is coloured once: {:?}", m.edge_colors);
        assert_eq!(m.edge_color(0, 1), None, "a face edge keeps the edge colour");
    }

    #[test]
    fn a_welded_line_that_lands_on_an_edge_already_there_is_not_added_twice() {
        // a square with a loose line beside it, hidden and on layer 2
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 3.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.lines.push([3, 4]);
        m.set_edge_hidden(3, 4, true);
        m.set_edge_layer(3, 4, 2);
        // lines landing on that line (the other way round), on the square's edge and on one point; and one that is new,
        // shown and on layer 1
        let mut other = Mesh::new();
        for p in [[0.0, 3.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 1e-9], [5.0, 5.0, 0.0]] {
            other.add_vertex(p);
        }
        other.lines = vec![[0, 1], [2, 3], [3, 4], [3, 5], [1, 0]];
        other.set_edge_layer(0, 1, 1);
        other.set_edge_layer(3, 5, 1);
        m.append_welded(&other, 1e-6);
        assert_eq!(m.lines.len(), 2, "{:?}", m.lines);
        assert_eq!(m.lines[1], [2, 5], "only the new line");
        assert!(m.edge_hide_flag(3, 4) && m.edge_layer(3, 4) == 2, "the line there keeps its own Hide flag and layer");
        assert_eq!(m.edge_layer(2, 5), 1);
        assert!(!m.edge_hide_flag(2, 5));
    }

    #[test]
    fn hidden_only_is_what_without_hidden_leaves_out_ready_to_draw() {
        // three squares in a row and a loose line: the middle square hidden, the right one on a layer that is off, the line
        // and the left square's far edge hidden
        let mut m = Mesh::new();
        for i in 0..4 {
            m.add_vertex([i as f64, 0.0, 0.0]);
            m.add_vertex([i as f64, 1.0, 0.0]);
        }
        for i in 0..3u32 {
            m.add_face(vec![2 * i, 2 * i + 2, 2 * i + 3, 2 * i + 1]);
        }
        let far = m.add_vertex([0.0, 5.0, 0.0]);
        m.lines.push([1, far]);
        m.set_hidden(1, true);
        m.set_layer(2, 1);
        m.layers_off = vec![1];
        m.set_edge_hidden(0, 1, true);
        m.set_edge_hidden(1, far, true);
        let h = m.hidden_only();
        assert_eq!(h.faces.len(), 1, "the middle square; the one on a layer that is off stays out");
        assert!(h.faces[0].iter().all(|&v| (1.0..=2.0).contains(&h.positions[v as usize][0])));
        assert!(!h.has_hidden(), "nothing in it is hidden any more");
        assert_eq!(h.face_triangles()[0].len(), 2);
        // drawn: the hidden edge and line, and the middle square's outline where no shown face draws it (its top, its bottom,
        // and its right side, beside the square that is off); not its left side, which the shown left square draws
        let ends = |e: (u32, u32)| [h.positions[e.0 as usize], h.positions[e.1 as usize]];
        let mut drawn: Vec<[[f64; 3]; 2]> = h.visible_edges().into_iter().map(ends).collect();
        drawn.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(
            drawn,
            vec![
                [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                [[0.0, 1.0, 0.0], [0.0, 5.0, 0.0]],
                [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
                [[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]],
                [[2.0, 0.0, 0.0], [2.0, 1.0, 0.0]],
            ]
        );
        // nothing hidden, nothing to draw
        let mut plain = m.clone();
        plain.show_all();
        assert!(plain.hidden_only().faces.is_empty() && plain.hidden_only().positions.is_empty());
    }

    #[test]
    fn visible_edges_are_all_edges_less_the_seams() {
        // a strip of quads, every other inner edge a seam (some given twice, some the wrong way round), and loose lines (one
        // along a face edge)
        let mut m = Mesh::new();
        for i in 0..40 {
            m.add_vertex([i as f64, 0.0, 0.0]);
            m.add_vertex([i as f64, 1.0, 0.0]);
        }
        for i in 0..39u32 {
            m.add_face(vec![2 * i, 2 * i + 2, 2 * i + 3, 2 * i + 1]);
            if i % 2 == 1 {
                m.seams.push(if i % 4 == 1 { [2 * i, 2 * i + 1] } else { [2 * i + 1, 2 * i] });
            }
        }
        m.seams.push([2, 3]);
        m.seams.push([79, 78]);
        m.lines.extend([[0, 79], [5, 3], [0, 2], [70, 9]]);
        // a hole in the last quad
        let hole: Vec<u32> =
            [[38.2, 0.2], [38.8, 0.2], [38.8, 0.8], [38.2, 0.8]].iter().rev().map(|p| m.add_vertex([p[0], p[1], 0.0])).collect();
        m.set_holes(38, vec![hole]);
        // the ways they were worked out before, word for word
        let old_edges = |m: &Mesh| {
            let mut out: Vec<(u32, u32)> = m.face_edges().map(|(_, a, b)| (a.min(b), a.max(b))).collect();
            out.sort_unstable();
            out.dedup();
            out
        };
        let old_all = |m: &Mesh| {
            let mut out = old_edges(m);
            out.extend(m.lines.iter().map(|&[a, b]| (a.min(b), a.max(b))));
            out.sort_unstable();
            out.dedup();
            out
        };
        let old_visible = |m: &Mesh| {
            let hidden: std::collections::HashSet<(u32, u32)> = m.seams.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
            old_all(m).into_iter().filter(|e| !hidden.contains(e)).collect::<Vec<_>>()
        };
        assert_eq!(m.edges(), old_edges(&m));
        assert_eq!(m.all_edges(), old_all(&m));
        assert_eq!(m.visible_edges(), old_visible(&m));
        assert_eq!(m.visible_edges().len(), m.all_edges().len() - 20);
        m.seams.clear();
        assert_eq!(m.visible_edges(), m.all_edges());
        // vertex numbers using the high bits keep their order
        let big = [[u32::MAX, 0], [7, u32::MAX - 1], [0, u32::MAX], [u32::MAX - 1, u32::MAX], [7, 1 << 31]];
        assert_eq!(sorted_pairs(big.into_iter()), vec![(0, u32::MAX), (7, 1 << 31), (7, u32::MAX - 1), (u32::MAX - 1, u32::MAX)]);
    }

    #[test]
    fn an_old_ring_of_two_seamed_faces_becomes_one_face_with_a_hole() {
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [9.0, 0.0, 0.0],
            [9.0, 9.0, 0.0],
            [0.0, 9.0, 0.0],
            [2.0, 2.0, 0.0],
            [7.0, 2.0, 0.0],
            [7.0, 7.0, 0.0],
            [2.0, 7.0, 0.0],
        ] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        // the old way: the ring as two faces joined by two seams, the inside a face of its own
        crate::imprint::cut_hole_avoiding(&mut m, 0, &[4, 5, 6, 7], &[]).unwrap();
        assert_eq!((m.faces.len(), m.seams.len()), (3, 2));
        assert_eq!(m.join_seamed_faces(), 1);
        assert_eq!(m.faces.len(), 2, "the ring and the square inside it");
        assert!(m.seams.is_empty());
        let ring = (0..2).find(|&f| !m.holes_of(f).is_empty()).expect("one face has the hole");
        assert_eq!(m.faces[ring].len(), 4);
        assert_eq!(m.holes_of(ring)[0].len(), 4);
        let tris = m.triangulate_face(ring);
        let area: f64 = tris
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| m.positions[v as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum();
        assert!((area - 56.0).abs() < 1e-9, "{area}");
    }
    #[test]
    fn a_piece_of_no_area_joins_the_piece_across_its_seam() {
        // a square split into triangles along an outline with three corners in a line at the bottom: (0,0) (1,0) (2,0) is a
        // triangle of no area, joined to the rest by the seam (0,0)-(2,0)
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        m.add_face(vec![0, 2, 3]);
        m.add_face(vec![0, 3, 4]);
        m.seams = vec![[0, 2], [0, 3]];
        assert_eq!(m.join_seamed_faces(), 1);
        assert_eq!(m.faces.len(), 1);
        let mut ring = m.faces[0].clone();
        ring.sort_unstable();
        assert_eq!(ring, [0, 1, 2, 3, 4], "the corner in the middle of the bottom is kept");
        // a piece of no area joins the face beside it, and two faces at an angle to each other still do not join
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        m.add_face(vec![0, 2, 3]);
        m.add_face(vec![0, 3, 4]);
        m.seams = vec![[0, 2], [0, 3]];
        m.join_seamed_faces();
        assert_eq!(m.faces.len(), 2, "the sliver went into the face beside it; the bend after that stays");
        assert!(m.faces.iter().any(|f| f.len() == 4), "{:?}", m.faces);
    }
    #[test]
    fn pieces_round_two_holes_that_touch_at_a_corner_join_into_one_face() {
        // a 6 x 4 square with two diamond holes meeting at (3, 2), split into triangles as a DXF writes it, every inside edge
        // a seam: the holes' border passes the meeting corner twice
        let mut face = Mesh::new();
        for q in [
            [0.0, 0.0, 0.0],
            [6.0, 0.0, 0.0],
            [6.0, 4.0, 0.0],
            [0.0, 4.0, 0.0],
            [3.0, 2.0, 0.0],
            [2.0, 1.0, 0.0],
            [1.0, 2.0, 0.0],
            [2.0, 3.0, 0.0],
            [4.0, 3.0, 0.0],
            [5.0, 2.0, 0.0],
            [4.0, 1.0, 0.0],
        ] {
            face.add_vertex(q);
        }
        face.add_face(vec![0, 1, 2, 3]);
        face.set_holes(0, vec![vec![4, 5, 6, 7], vec![4, 8, 9, 10]]);
        let tris = face.triangulate_face(0);
        // no triangle folded back over a hole: each runs counter-clockwise, and together they cover the square less the holes
        let p = &face.positions;
        let area = |t: &[u32; 3]| {
            let [a, b, c] = t.map(|v| p[v as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2.0
        };
        assert!(tris.iter().all(|t| area(t) > 0.0), "{tris:?}");
        assert!((tris.iter().map(area).sum::<f64>() - 20.0).abs() < 1e-12);
        let mut m = Mesh { positions: face.positions.clone(), ..Mesh::default() };
        let mut uses: std::collections::HashMap<(u32, u32), usize> = std::collections::HashMap::new();
        for t in &tris {
            m.add_face(t.to_vec());
            for i in 0..3 {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                *uses.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        m.seams = uses.iter().filter(|(_, &n)| n == 2).map(|(&(a, b), _)| [a, b]).collect();
        assert_eq!(m.join_seamed_faces(), 1);
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.faces[0].len(), 4);
        let mut holes: Vec<Vec<u32>> = m.holes_of(0).to_vec();
        for h in &mut holes {
            h.sort_unstable();
        }
        holes.sort();
        assert_eq!(holes, [vec![4, 5, 6, 7], vec![4, 8, 9, 10]], "two holes, not one figure of eight");
    }

    /// A face laid in space from corners in a plane: its outline (counter-clockwise) and holes (clockwise), every loop
    /// starting `start` corners on and turned round if `over` (the face turned over), each corner put where `place` puts it. A
    /// corner at the same place as one before it is that vertex (holes touching there share it). Also returns each vertex's
    /// corner in the plane.
    fn laid_face(
        outline: &[[f64; 2]],
        holes: &[&[[f64; 2]]],
        start: usize,
        over: bool,
        place: fn([f64; 2]) -> [f64; 3],
    ) -> (Mesh, Vec<[f64; 2]>) {
        let mut m = Mesh::new();
        let mut flat: Vec<[f64; 2]> = Vec::new();
        let mut ring = |corners: &[[f64; 2]]| -> Vec<u32> {
            let mut r: Vec<u32> = corners
                .iter()
                .map(|&c| match flat.iter().position(|&q| q == c) {
                    Some(v) => v as u32,
                    None => {
                        flat.push(c);
                        m.add_vertex(place(c))
                    }
                })
                .collect();
            let n = r.len();
            r.rotate_left(start % n);
            if over {
                r.reverse();
            }
            r
        };
        let outer = ring(outline);
        let holes: Vec<Vec<u32>> = holes.iter().map(|h| ring(h)).collect();
        m.add_face(outer);
        m.set_holes(0, holes);
        (m, flat)
    }

    /// Where [`laid_face`] puts a corner: on the ground, upright (in XZ) and sloping (z = x), all exactly.
    const PLACES: [fn([f64; 2]) -> [f64; 3]; 3] = [|[x, y]| [x, y, 0.0], |[x, y]| [x, 0.0, y], |[x, y]| [x, y, x]];

    /// Whether two loops are the same corners in the same order, from wherever each starts.
    fn same_loop(a: &[u32], b: &[u32]) -> bool {
        a.len() == b.len() && (a.is_empty() || (0..b.len()).any(|k| (0..a.len()).all(|i| a[i] == b[(k + i) % b.len()])))
    }

    /// Splits face 0 of `face` (a [`laid_face`], `flat` its corners in the plane, `how` how it lies) into triangles and checks
    /// they cover it exactly: every one runs the outline's way round, together they have the face's area, each edge of the
    /// outline and the holes is a side of one triangle running the same way (so every corner is used), and every other side
    /// is shared by two triangles running opposite ways (no gap, no overlap). Then the triangles are joined again across those
    /// shared sides, as a DXF of them is read, and must give the face back: one face with the same outline and holes.
    fn split_and_join_back(face: &Mesh, flat: &[[f64; 2]], how: &str) {
        let pt = |v: u32| flat[v as usize];
        let area = |r: &[u32]| {
            (0..r.len())
                .map(|i| {
                    let (a, b) = (pt(r[i]), pt(r[(i + 1) % r.len()]));
                    a[0] * b[1] - b[0] * a[1]
                })
                .sum::<f64>()
                / 2.0
        };
        let tris = face.triangulate_face(0);
        // which way round, worked out exactly (a sliver's rounded area can come out with either sign)
        let way = area(&face.faces[0]).signum();
        assert!(
            tris.iter().all(|t| crate::triangulate::cross_2d(pt(t[0]), pt(t[1]), pt(t[2])) * way > 0.0),
            "{how}: every triangle runs the outline's way round: {tris:?}"
        );
        let want: f64 = face.loops(0).map(|r| area(r)).sum();
        let got: f64 = tris.iter().map(|t| area(t)).sum();
        assert!((got - want).abs() < 1e-12 * want.abs(), "{how}: the triangles have {got}, the face {want}");
        let mut sides: std::collections::HashMap<(u32, u32), usize> = std::collections::HashMap::new();
        for t in &tris {
            for i in 0..3 {
                *sides.entry((t[i], t[(i + 1) % 3])).or_default() += 1;
            }
        }
        let border: std::collections::HashSet<(u32, u32)> = face.face_edges().map(|(_, a, b)| (a, b)).collect();
        for &(a, b) in &border {
            assert_eq!(sides.get(&(a, b)), Some(&1), "{how}: the edge {a}-{b} is a side of one triangle");
            assert_eq!(sides.get(&(b, a)), None, "{how}: no triangle runs the edge {a}-{b} backwards");
        }
        for (&(a, b), &n) in &sides {
            if !border.contains(&(a, b)) {
                assert_eq!(
                    (n, sides.get(&(b, a))),
                    (1, Some(&1)),
                    "{how}: the side {a}-{b} is shared by two triangles running opposite ways"
                );
            }
        }
        let mut m = Mesh { positions: face.positions.clone(), ..Mesh::default() };
        for t in &tris {
            m.add_face(t.to_vec());
        }
        m.seams = sides.keys().filter(|&&(a, b)| a < b && sides.contains_key(&(b, a))).map(|&(a, b)| [a, b]).collect();
        assert_eq!(m.join_seamed_faces(), 1, "{how}");
        assert_eq!(m.faces.len(), 1, "{how}: one face again");
        assert!(same_loop(&m.faces[0], &face.faces[0]), "{how}: the outline {:?} came back as {:?}", face.faces[0], m.faces[0]);
        assert_eq!(m.holes_of(0).len(), face.holes_of(0).len(), "{how}");
        for h in face.holes_of(0) {
            assert!(m.holes_of(0).iter().any(|g| same_loop(g, h)), "{how}: the hole {h:?} came back: {:?}", m.holes_of(0));
        }
    }

    /// [`split_and_join_back`] for a face (outline counter-clockwise, holes clockwise) laid every way: its loops starting
    /// from each corner, turned over and not, on each of [`PLACES`]. Which corner a hole is bridged from, and which way the
    /// bridge runs, depends on all three.
    fn splits_and_joins_back(outline: &[[f64; 2]], holes: &[&[[f64; 2]]]) {
        let most = holes.iter().map(|h| h.len()).fold(outline.len(), usize::max);
        for start in 0..most {
            for over in [false, true] {
                for (k, &place) in PLACES.iter().enumerate() {
                    let (face, flat) = laid_face(outline, holes, start, over, place);
                    split_and_join_back(&face, &flat, &format!("from corner {start}, turned over {over}, place {k}"));
                }
            }
        }
    }

    /// A clockwise rectangle (a window) from its lower left to its upper right corner.
    fn window(x0: f64, y0: f64, x1: f64, y1: f64) -> [[f64; 2]; 4] {
        [[x0, y0], [x0, y1], [x1, y1], [x1, y0]]
    }

    /// Every side of a loop cut in two along its line.
    fn halved(r: &[[f64; 2]]) -> Vec<[f64; 2]> {
        r.iter().zip(r.iter().cycle().skip(1)).flat_map(|(&a, &b)| [a, [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]]).collect()
    }

    const SQUARE: [[f64; 2]; 4] = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];

    #[test]
    fn holes_a_hair_apart_split_into_triangles_that_join_back_into_the_face() {
        // two windows in a 10 x 10 wall, a thousandth apart (a ten-thousandth of the wall), level with each other: the ray
        // the left one is bridged along meets the right one exactly at its corner
        splits_and_joins_back(&SQUARE, &[&[[2.0, 3.0], [2.0, 7.0], [4.999, 7.0], [4.999, 3.0]], &window(5.0, 3.0, 8.0, 7.0)]);
        // two letters on one line a hair apart, an L and a U, in a plate
        splits_and_joins_back(
            &[[0.0, 0.0], [12.0, 0.0], [12.0, 8.0], [0.0, 8.0]],
            &[
                &[[1.0, 2.0], [1.0, 6.0], [2.0, 6.0], [2.0, 3.0], [5.0, 3.0], [5.0, 2.0]],
                &[[5.0001, 2.0], [5.0001, 6.0], [6.0, 6.0], [6.0, 3.0], [8.0, 3.0], [8.0, 6.0], [9.0, 6.0], [9.0, 2.0]],
            ],
        );
    }

    #[test]
    fn holes_touching_at_a_corner_split_into_triangles_that_join_back_into_the_face() {
        // a diamond window touching a square one at its corner, the square's lower edge running on from that corner
        splits_and_joins_back(&SQUARE, &[&[[5.0, 5.0], [3.0, 3.0], [1.0, 5.0], [3.0, 7.0]], &window(5.0, 5.0, 8.0, 8.0)]);
        // two diamonds tip to tip
        splits_and_joins_back(
            &SQUARE,
            &[&[[5.0, 5.0], [3.0, 3.0], [1.0, 5.0], [3.0, 7.0]], &[[5.0, 5.0], [7.0, 7.0], [9.0, 5.0], [7.0, 3.0]]],
        );
        // two square windows corner to corner, one way and the other
        splits_and_joins_back(&SQUARE, &[&window(3.0, 3.0, 5.0, 5.0), &window(5.0, 5.0, 7.0, 7.0)]);
        splits_and_joins_back(&SQUARE, &[&window(3.0, 5.0, 5.0, 7.0), &window(5.0, 3.0, 7.0, 5.0)]);
        // three triangles meeting at one point, and three squares in a row corner to corner
        splits_and_joins_back(
            &SQUARE,
            &[&[[5.0, 5.0], [8.0, 8.0], [8.0, 6.0]], &[[5.0, 5.0], [2.0, 7.0], [3.0, 8.0]], &[[5.0, 5.0], [6.0, 2.0], [4.0, 2.0]]],
        );
        splits_and_joins_back(&SQUARE, &[&window(1.0, 1.0, 3.0, 3.0), &window(3.0, 3.0, 5.0, 5.0), &window(5.0, 5.0, 7.0, 7.0)]);
    }

    #[test]
    fn a_hole_touching_the_outline_at_a_corner_splits_into_triangles_that_join_back_into_the_face() {
        // a window in a corner of the wall, at a corner in the middle of its side, and in a corner touching another window
        splits_and_joins_back(&SQUARE, &[&[[0.0, 0.0], [1.0, 3.0], [3.0, 1.0]]]);
        splits_and_joins_back(&halved(&SQUARE), &[&[[5.0, 0.0], [4.0, 3.0], [6.0, 3.0]]]);
        splits_and_joins_back(&SQUARE, &[&[[0.0, 0.0], [1.0, 3.0], [3.0, 3.0], [3.0, 1.0]], &window(3.0, 3.0, 5.0, 5.0)]);
    }

    #[test]
    fn corners_in_a_straight_line_are_kept_when_a_face_is_split_and_joined_back() {
        // a corner in the middle of the bottom edge
        splits_and_joins_back(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]], &[]);
        // a wall with two windows, every side of the wall and the windows cut in two along its line
        splits_and_joins_back(
            &[[0.0, 0.0], [5.0, 0.0], [10.0, 0.0], [10.0, 2.0], [10.0, 4.0], [5.0, 4.0], [0.0, 4.0], [0.0, 2.0]],
            &[&halved(&window(1.0, 1.0, 3.0, 3.0)), &halved(&window(6.0, 1.0, 8.0, 3.0))],
        );
        // and with the windows touching at a corner: a corner in the middle of each side of the wall, or every side of the
        // wall and the windows cut in two
        splits_and_joins_back(&halved(&SQUARE), &[&[[5.75, 1.25], [3.0, 1.25], [3.0, 4.0], [5.75, 4.0]], &window(5.75, 4.0, 6.75, 6.75)]);
        splits_and_joins_back(&halved(&SQUARE), &[&halved(&window(3.0, 3.0, 5.0, 5.0)), &halved(&window(5.0, 5.0, 7.0, 7.0))]);
    }

    #[test]
    fn holes_round_a_shared_corner_split_and_join_back_however_they_lie() {
        // fans of windows round one corner (each the corner and points round it, a gap between fans): inside the wall, at a
        // corner of it or at a corner in the middle of its side; some with every side cut in two, beside windows on their own.
        // Corners on a 1/256 grid, so areas add up exactly.
        let mut seed = 0x0DAE_0085_u64;
        let mut below = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let grid = |v: f64| (v * 256.0).round() / 256.0;
        let wall = [[0.0, 0.0], [64.0, 0.0], [64.0, 64.0], [0.0, 64.0]];
        let tau = std::f64::consts::TAU;
        for case in 0..400 {
            let (outline, v, from, to) = match case % 3 {
                0 => (wall.to_vec(), [16.0 + below(32 * 256) as f64 / 256.0, 10.0 + below(20 * 256) as f64 / 256.0], 0.0, tau),
                1 => (wall.to_vec(), [0.0, 0.0], 0.0, tau / 4.0),
                _ => (halved(&wall), [32.0, 0.0], 0.0, tau / 2.0),
            };
            let fans = 1 + below(4) as usize;
            let mut cuts: Vec<f64> = (0..=fans).map(|_| from + (to - from) * below(1 << 20) as f64 / (1 << 20) as f64).collect();
            cuts.sort_by(f64::total_cmp);
            if to - from == tau {
                cuts[fans] = cuts[0] + tau;
            } else {
                (cuts[0], cuts[fans]) = (from, to);
            }
            let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
            for i in 0..fans {
                let gap = (cuts[i + 1] - cuts[i]) * 0.1;
                let (a0, a1) = (cuts[i] + gap, cuts[i + 1] - gap);
                // points well under half a turn apart, or the fan is not the shape meant
                let n = (2 + below(5) as usize).max(((a1 - a0) / 2.5).ceil() as usize + 1);
                let mut fan: Vec<[f64; 2]> = (0..n)
                    .map(|j| {
                        let (a, r) = (a0 + (a1 - a0) * j as f64 / (n - 1) as f64, 1.5 + below(4 * 256) as f64 / 256.0);
                        [grid(v[0] + r * a.cos()), grid(v[1] + r * a.sin())]
                    })
                    .collect();
                fan.dedup();
                fan.push(v);
                fan.reverse();
                let area: f64 =
                    (0..fan.len()).map(|k| fan[k][0] * fan[(k + 1) % fan.len()][1] - fan[(k + 1) % fan.len()][0] * fan[k][1]).sum();
                if fan.len() < 3 || area > -1e-3 {
                    continue;
                }
                if below(3) == 0 {
                    fan = halved(&fan);
                }
                let turn = below(fan.len() as u64) as usize;
                fan.rotate_left(turn);
                holes.push(fan);
            }
            for slot in 0..4 {
                if below(2) == 0 {
                    let (x, y) = (4.0 + 14.0 * slot as f64, 44.0);
                    holes.push(window(x, y, x + 1.0 + below(3) as f64, y + 1.0 + below(3) as f64).to_vec());
                }
            }
            let (start, over, k) = (below(8) as usize, below(2) == 0, below(3) as usize);
            let (face, flat) = laid_face(&outline, &holes.iter().map(Vec::as_slice).collect::<Vec<_>>(), start, over, PLACES[k]);
            split_and_join_back(&face, &flat, &format!("case {case}: from corner {start}, turned over {over}, place {k}"));
        }
    }

    #[test]
    fn holes_a_unit_of_rounding_apart_are_bridged_clear_of_each_other() {
        // a triangle window whose corner lies the smallest step right of a diamond's tip and a hair below its level: the ray
        // the diamond is bridged along meets two of the triangle's edges at what rounds to one point, and the first one
        // found (the shallow one) would give a bridge running through the triangle window
        splits_and_joins_back(
            &[[0.0, -2.0], [6.0, -2.0], [6.0, 2.0], [0.0, 2.0]],
            &[&[[3.0, 0.0], [2.0, -0.5], [1.0, 0.0], [2.0, 0.5]], &[[3.0000000000000004, -1e-20], [3.2, 1.5], [5.0, 0.25]]],
        );
    }

    #[test]
    fn a_hole_with_corners_in_line_with_a_corner_of_the_outline_splits_exactly() {
        // an L-shaped window whose arms end in corners on one line with the wall's top left corner, at a scale where rounding
        // blurs which side of that line each corner lies on
        let k = 37.3;
        let at = |p: &[[f64; 2]]| p.iter().map(|&[x, y]| [x * k, y * k]).collect::<Vec<_>>();
        let window = at(&[[2.0, 4.0], [4.0, 4.0], [4.0, 2.0], [3.0, 2.0], [3.0, 3.0], [2.0, 3.0]]);
        splits_and_joins_back(&at(&[[-2.0, -3.0], [11.0, -3.0], [11.0, 7.0], [-2.0, 7.0]]), &[&window]);
    }
}
