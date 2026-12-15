use crate::mesh::{fresh_face_id, fresh_vertex_id, FaceId, VertexId};
use crate::Mesh;
use std::collections::HashMap;
use std::fmt;

mod coplanar;
mod kept;
mod near;
pub(crate) use kept::KeptMesh;
pub(crate) use near::Part;

const NONE: u32 = u32::MAX;

/// A line drawn by [`HalfEdgeMesh::draw_line`]: the face it split off last, if any, the ends of the loose lines it added,
/// and the tolerance it was drawn with.
struct Drawn {
    made: Option<usize>,
    ends: Vec<[u32; 2]>,
    tol: f64,
}

/// A box as (min, max).
type Bounds = ([f64; 3], [f64; 3]);

/// How many times lines drawn on a part ([`HalfEdgeMesh::edit_near`]) are drawn again on a wider part when a search for a
/// loop went past it, before they are drawn on the whole mesh.
const WIDER: usize = 3;

/// A search for a loop, made on a part of a mesh ([`HalfEdgeMesh::edit_near`]), came to a corner outside the part's
/// [`near::Part::whole_within`]: the part may not have all its lines and edges, so the edit needs the whole mesh.
struct Beyond;

#[derive(Debug, Clone, Copy, PartialEq)]
struct HalfEdge {
    /// Vertex this half-edge starts at.
    origin: u32,
    /// Next half-edge around the same face (counter-clockwise).
    next: u32,
    /// Opposite half-edge, or NONE on a boundary.
    twin: u32,
    face: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TopologyError {
    /// A directed edge is used by more than one face: non-manifold geometry or
    /// inconsistent face winding.
    NonManifoldEdge {
        from: u32,
        to: u32,
    },
    DegenerateFace(usize),
    VertexOutOfRange(u32),
    /// The two vertices are not distinct, non-adjacent corners of the face.
    InvalidSplit,
    FaceOutOfRange(usize),
    /// The face has no usable normal (zero area), so it has no direction to push along.
    DegenerateNormal,
    ZeroDistance,
    /// Pushing the face would take it through other faces of its own solid (and not out the other side of the whole solid).
    PushedThrough,
    /// What was asked for is on a layer that is switched off (it is not shown, so it cannot be opened or picked).
    LayerOff,
    /// The face would land against other faces so that more than two faces meet at an edge (two blocks touching along an edge
    /// only), on faces it cannot be taken apart from, or would stretch a face so that it overlaps itself (a block's foot pushed
    /// over another's): no valid solid.
    NoValidSolid,
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TopologyError::NonManifoldEdge { from, to } => {
                write!(f, "edge {from}->{to} is shared by more than one face with the same direction")
            }
            TopologyError::DegenerateFace(i) => write!(f, "face {i} has fewer than 3 distinct vertices"),
            TopologyError::VertexOutOfRange(v) => write!(f, "vertex index {v} out of range"),
            TopologyError::InvalidSplit => write!(f, "split vertices must be distinct, non-adjacent corners of the face"),
            TopologyError::FaceOutOfRange(i) => write!(f, "face {i} does not exist"),
            TopologyError::DegenerateNormal => write!(f, "face has zero area"),
            TopologyError::ZeroDistance => write!(f, "distance must be non-zero"),
            TopologyError::PushedThrough => write!(f, "the face would pass through other faces of the solid"),
            TopologyError::LayerOff => write!(f, "it is on a layer that is switched off"),
            TopologyError::NoValidSolid => write!(
                f,
                "the face would land on other faces so that no valid solid is left: more than two faces would meet at an edge, \
                 faces landed on each other could not be taken apart, or a face would be stretched to overlap itself"
            ),
        }
    }
}

impl std::error::Error for TopologyError {}

/// Editable half-edge mesh. Build one from an interchange [`Mesh`] with
/// [`HalfEdgeMesh::from_mesh`] and turn it back with [`HalfEdgeMesh::to_mesh`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HalfEdgeMesh {
    pub positions: Vec<[f64; 3]>,
    half_edges: Vec<HalfEdge>,
    /// One half-edge per face.
    faces: Vec<u32>,
    /// Per face, one half-edge of each hole's loop (a face with openings, like a wall with a window).
    holes: Vec<Vec<u32>>,
    /// Loose edges (lines that are no face's edge), as vertex pairs.
    pub lines: Vec<[u32; 2]>,
    /// Hidden face edges (seams around holes).
    pub seams: Vec<[u32; 2]>,
    /// Face colours (see `Mesh::colors`).
    pub colors: Vec<Option<crate::Paint>>,
    /// Hidden faces and edges (see `Mesh::hidden`, `Mesh::hidden_edges`).
    pub hidden: Vec<bool>,
    pub hidden_edges: Vec<[u32; 2]>,
    /// Layers (see `Mesh::face_layers`, `Mesh::edge_layers`, `Mesh::layers_off`).
    pub face_layers: Vec<u16>,
    pub edge_layers: Vec<([u32; 2], u16)>,
    pub layers_off: Vec<u16>,
    /// Edge colours (see `Mesh::edge_colors`).
    pub edge_colors: Vec<([u32; 2], [u8; 3])>,
    /// The identity of each face, one per face (see [`FaceId`]): kept across the edits that keep a face, while its index moves.
    face_ids: Vec<FaceId>,
    /// The identity of each vertex (see [`VertexId`]); a vertex added to `positions` directly has none until the next rebuild.
    vertex_ids: Vec<VertexId>,
}

impl HalfEdgeMesh {
    pub fn from_mesh(mesh: &Mesh) -> Result<Self, TopologyError> {
        let mut he = HalfEdgeMesh { positions: mesh.positions.clone(), ..Default::default() };
        if let Some(&[a, b]) = mesh.lines.iter().find(|l| l.iter().any(|&v| v as usize >= mesh.positions.len())) {
            return Err(TopologyError::VertexOutOfRange(a.max(b)));
        }
        he.lines = mesh.lines.clone();
        crate::mesh::reserve_face_ids(mesh.face_ids.iter().copied().max().unwrap_or(0));
        // an identity names one face and one vertex: one used twice stays with the first
        let mut seen = std::collections::HashSet::new();
        he.face_ids = (0..mesh.faces.len())
            .map(|f| Some(mesh.face_id(f)).filter(|&id| id != 0 && seen.insert(id)).unwrap_or_else(fresh_face_id))
            .collect();
        let mut seen = std::collections::HashSet::new();
        he.vertex_ids = (0..mesh.positions.len() as u32)
            .map(|v| Some(mesh.vertex_id(v)).filter(|&id| id != 0 && seen.insert(id)).unwrap_or_else(fresh_vertex_id))
            .collect();
        he.colors = mesh.colors.iter().copied().take(mesh.faces.len()).collect();
        while he.colors.last() == Some(&None) {
            he.colors.pop();
        }
        he.hidden = mesh.hidden.iter().copied().take(mesh.faces.len()).collect();
        while he.hidden.last() == Some(&false) {
            he.hidden.pop();
        }
        // a hidden edge (an edge's layer, its colour) is kept only while it is still an edge or a line
        let still: std::collections::HashSet<(u32, u32)> = mesh.all_edges().into_iter().collect();
        he.hidden_edges = mesh.hidden_edges.iter().copied().filter(|&[a, b]| still.contains(&(a.min(b), a.max(b)))).collect();
        he.edge_layers = mesh.edge_layers.iter().copied().filter(|&([a, b], _)| still.contains(&(a.min(b), a.max(b)))).collect();
        he.edge_colors = mesh.edge_colors.iter().copied().filter(|&([a, b], _)| still.contains(&(a.min(b), a.max(b)))).collect();
        he.face_layers = mesh.face_layers.iter().copied().take(mesh.faces.len()).collect();
        while he.face_layers.last() == Some(&0) {
            he.face_layers.pop();
        }
        he.layers_off = mesh.layers_off.clone();
        // a seam is kept only while it is still some face's edge
        let face_edges: std::collections::HashSet<(u32, u32)> = mesh.edges().into_iter().collect();
        he.seams = mesh.seams.iter().copied().filter(|&[a, b]| face_edges.contains(&(a.min(b), a.max(b)))).collect();
        let mut directed: HashMap<(u32, u32), u32> = HashMap::new();

        for fi in 0..mesh.faces.len() {
            let mut starts = Vec::new();
            for face in mesh.loops(fi) {
                if face.len() < 3 {
                    return Err(TopologyError::DegenerateFace(fi));
                }
                if let Some(&bad) = face.iter().find(|&&v| v as usize >= mesh.positions.len()) {
                    return Err(TopologyError::VertexOutOfRange(bad));
                }
                let base = he.half_edges.len() as u32;
                let n = face.len() as u32;
                for (k, &origin) in face.iter().enumerate() {
                    let to = face[(k + 1) % face.len()];
                    if origin == to {
                        return Err(TopologyError::DegenerateFace(fi));
                    }
                    let id = base + k as u32;
                    if directed.insert((origin, to), id).is_some() {
                        return Err(TopologyError::NonManifoldEdge { from: origin, to });
                    }
                    he.half_edges.push(HalfEdge { origin, next: base + (k as u32 + 1) % n, twin: NONE, face: fi as u32 });
                }
                starts.push(base);
            }
            he.faces.push(starts[0]);
            he.holes.push(starts[1..].to_vec());
        }

        for (&(a, b), &id) in &directed {
            if let Some(&t) = directed.get(&(b, a)) {
                he.half_edges[id as usize].twin = t;
            }
        }
        Ok(he)
    }

    pub fn to_mesh(&self) -> Mesh {
        let mut m = Mesh {
            positions: self.positions.clone(),
            faces: Vec::new(),
            lines: self.lines.clone(),
            seams: self.seams.clone(),
            colors: self.colors.clone(),
            hidden: self.hidden.clone(),
            hidden_edges: self.hidden_edges.clone(),
            face_layers: self.face_layers.clone(),
            edge_layers: self.edge_layers.clone(),
            edge_colors: self.edge_colors.clone(),
            layers_off: self.layers_off.clone(),
            holes: Vec::new(),
            face_ids: self.face_ids.clone(),
            vertex_ids: self.vertex_ids.clone(),
        };
        for f in 0..self.faces.len() {
            m.faces.push(self.face_vertices(f));
            m.set_holes(f, self.face_holes(f));
        }
        m
    }

    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// The identity of face `face` (see [`FaceId`]), which stays with the face while its index changes.
    pub fn face_id(&self, face: usize) -> FaceId {
        self.face_ids[face]
    }

    /// Every face's identity, by index.
    pub fn face_ids(&self) -> &[FaceId] {
        &self.face_ids
    }

    /// The index face `id` has now, if it is still there. A scan; for many at once use [`HalfEdgeMesh::face_indices`].
    pub fn face_index(&self, id: FaceId) -> Option<usize> {
        self.face_ids.iter().position(|&x| x == id)
    }

    /// [`HalfEdgeMesh::face_index`] for each of `ids`, in one pass over the faces.
    pub fn face_indices(&self, ids: &[FaceId]) -> Vec<Option<usize>> {
        let at: HashMap<FaceId, usize> = self.face_ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        ids.iter().map(|id| at.get(id).copied()).collect()
    }

    /// The identity of vertex `v` (see [`VertexId`]; 0: none).
    pub fn vertex_id(&self, v: u32) -> VertexId {
        self.vertex_ids.get(v as usize).copied().unwrap_or(0)
    }

    /// The identity of the edge or loose line between vertices `a` and `b`: its ends' identities, the lower first. It stays
    /// while the two vertices do, whatever their numbers; an edge cut in two is two new ones.
    pub fn edge_id(&self, [a, b]: [u32; 2]) -> [VertexId; 2] {
        let (x, y) = (self.vertex_id(a), self.vertex_id(b));
        [x.min(y), x.max(y)]
    }

    /// The edge (or loose line) each of `ids` is now, as its vertex pair (lower number first), while it is still an edge;
    /// None when it is gone.
    pub fn edge_indices(&self, ids: &[[VertexId; 2]]) -> Vec<Option<[u32; 2]>> {
        if ids.is_empty() {
            return Vec::new();
        }
        let at: HashMap<VertexId, u32> = self.vertex_ids.iter().enumerate().map(|(v, &id)| (id, v as u32)).collect();
        let edges: std::collections::HashSet<(u32, u32)> = self.to_mesh().all_edges().into_iter().collect();
        ids.iter()
            .map(|[x, y]| {
                let (a, b) = (*at.get(x).filter(|_| *x != 0)?, *at.get(y).filter(|_| *y != 0)?);
                let e = (a.min(b), a.max(b));
                edges.contains(&e).then_some([e.0, e.1])
            })
            .collect()
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    /// Number of undirected edges.
    pub fn edge_count(&self) -> usize {
        self.half_edges.iter().enumerate().filter(|(i, h)| h.twin == NONE || (*i as u32) < h.twin).count()
    }

    /// Half-edges without a twin.
    pub fn boundary_edge_count(&self) -> usize {
        self.half_edges.iter().filter(|h| h.twin == NONE).count()
    }

    pub fn is_closed(&self) -> bool {
        self.boundary_edge_count() == 0
    }

    /// V - E + F - H (H: holes in faces), counting only vertices that belong to a face: 2 for a closed solid without a
    /// tunnel through it (Euler-Poincare), whatever openings its faces have.
    pub fn euler_characteristic(&self) -> i64 {
        let mut used = vec![false; self.positions.len()];
        for h in &self.half_edges {
            used[h.origin as usize] = true;
        }
        let v = used.iter().filter(|&&u| u).count() as i64;
        let holes = self.holes.iter().map(Vec::len).sum::<usize>() as i64;
        v - self.edge_count() as i64 + self.face_count() as i64 - holes
    }

    pub fn face_vertices(&self, face: usize) -> Vec<u32> {
        self.face_loop(face).into_iter().map(|h| self.half_edges[h as usize].origin).collect()
    }

    /// The openings in `face`, as vertex loops (wound against its outline).
    pub fn face_holes(&self, face: usize) -> Vec<Vec<u32>> {
        self.holes.get(face).map_or(Vec::new(), |hs| {
            hs.iter().map(|&s| self.walk(s).into_iter().map(|h| self.half_edges[h as usize].origin).collect()).collect()
        })
    }

    /// Whether `face` has openings.
    pub fn has_holes(&self, face: usize) -> bool {
        self.holes.get(face).is_some_and(|h| !h.is_empty())
    }

    fn face_loop(&self, face: usize) -> Vec<u32> {
        self.walk(self.faces[face])
    }

    /// Every loop of `face`'s half-edges: the outline, then the holes.
    fn all_loops(&self, face: usize) -> Vec<Vec<u32>> {
        std::iter::once(self.faces[face]).chain(self.holes.get(face).into_iter().flatten().copied()).map(|s| self.walk(s)).collect()
    }

    /// The half-edges of one loop, from `start`.
    fn walk(&self, start: u32) -> Vec<u32> {
        let mut out = vec![start];
        let mut h = self.half_edges[start as usize].next;
        while h != start {
            out.push(h);
            h = self.half_edges[h as usize].next;
        }
        out
    }

    /// Unit normal by Newell's method; zero vector for a degenerate face.
    pub fn face_normal(&self, face: usize) -> [f64; 3] {
        let vs = self.face_vertices(face);
        let mut n = [0.0f64; 3];
        for i in 0..vs.len() {
            let a = self.positions[vs[i] as usize];
            let b = self.positions[vs[(i + 1) % vs.len()] as usize];
            n[0] += (a[1] - b[1]) * (a[2] + b[2]);
            n[1] += (a[2] - b[2]) * (a[0] + b[0]);
            n[2] += (a[0] - b[0]) * (a[1] + b[1]);
        }
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len > 0.0 {
            n.map(|c| c / len)
        } else {
            [0.0; 3]
        }
    }

    /// Signed volume of the surface (positive when faces point outward).
    /// Only meaningful for closed meshes.
    pub fn signed_volume(&self) -> f64 {
        // each loop's fan: a hole, wound the other way, takes its part off again
        let mut vol = 0.0;
        for f in 0..self.faces.len() {
            for lp in self.all_loops(f) {
                let vs: Vec<u32> = lp.into_iter().map(|h| self.half_edges[h as usize].origin).collect();
                let p = |i: usize| self.positions[vs[i] as usize];
                for i in 1..vs.len() - 1 {
                    vol += dot(p(0), cross(p(i), p(i + 1)));
                }
            }
        }
        vol / 6.0
    }

    /// Adds a free-standing polygon (new vertices, no welding) and returns its face index.
    pub fn add_polygon(&mut self, points: &[[f64; 3]]) -> Result<usize, TopologyError> {
        self.add_polygon_with_part(points).map(|(face, _)| face)
    }

    /// [`HalfEdgeMesh::add_polygon`], and the part it was made on ([`HalfEdgeMesh::edit_near`]), if it was.
    pub(crate) fn add_polygon_with_part(&mut self, points: &[[f64; 3]]) -> Result<(usize, Option<Part>), TopologyError> {
        if points.len() < 3 {
            return Err(TopologyError::DegenerateFace(self.face_count()));
        }
        match self.polygon_near(points) {
            Some((face, part)) => Ok((face, Some(part))),
            None => self.add_polygon_whole(points).map(|face| (face, None)),
        }
    }

    /// [`HalfEdgeMesh::add_polygon`] on the faces near it; None, and the mesh as it was, when it is not made there.
    fn polygon_near(&mut self, points: &[[f64; 3]]) -> Option<(usize, Part)> {
        let region = crate::mesh::bounds_of(points.iter()).map(|(lo, hi)| [lo, hi])?;
        let (face, part) = self.edit_near(region, |p, _| p.add_polygon_whole(points).ok())?;
        Some((part.placed(face), part))
    }

    /// [`HalfEdgeMesh::add_polygon`] on the whole mesh.
    fn add_polygon_whole(&mut self, points: &[[f64; 3]]) -> Result<usize, TopologyError> {
        let mut m = self.to_mesh();
        let base = m.positions.len() as u32;
        m.positions.extend_from_slice(points);
        m.faces.push((base..base + points.len() as u32).collect());
        *self = Self::from_mesh(&m)?;
        let face = self.face_count() - 1;
        if self.face_normal(face) == [0.0; 3] {
            return Err(TopologyError::DegenerateNormal);
        }
        Ok(face)
    }

    /// Paints face `face` (None: back to the default material).
    pub fn set_color(&mut self, face: usize, c: Option<crate::Paint>) {
        if self.colors.len() <= face {
            if c.is_none() {
                return;
            }
            self.colors.resize(face + 1, None);
        }
        self.colors[face] = c;
        while self.colors.last() == Some(&None) {
            self.colors.pop();
        }
    }

    /// Whether face `face` is not shown: hidden, or on a layer that is switched off.
    pub fn is_hidden(&self, face: usize) -> bool {
        self.hide_flag(face) || self.face_off(face)
    }

    /// Whether Hide hid face `face`.
    pub fn hide_flag(&self, face: usize) -> bool {
        self.hidden.get(face).copied().unwrap_or(false)
    }

    /// Whether face `face` is on a layer that is switched off.
    pub fn face_off(&self, face: usize) -> bool {
        !self.layers_off.is_empty() && self.layers_off.contains(&self.layer_of(face))
    }

    /// The layer face `face` is on.
    pub fn layer_of(&self, face: usize) -> u16 {
        self.face_layers.get(face).copied().unwrap_or(0)
    }

    /// Whether the edge between `a` and `b` is not shown: hidden, or on a layer that is switched off.
    pub fn edge_hidden(&self, a: u32, b: u32) -> bool {
        self.edge_hide_flag(a, b) || (!self.layers_off.is_empty() && self.layers_off.contains(&self.edge_layer(a, b)))
    }

    /// Whether Hide hid the edge between `a` and `b`.
    pub fn edge_hide_flag(&self, a: u32, b: u32) -> bool {
        self.hidden_edges.iter().any(|&[x, y]| (x == a && y == b) || (x == b && y == a))
    }

    /// The layer the edge between `a` and `b` is on.
    pub fn edge_layer(&self, a: u32, b: u32) -> u16 {
        crate::mesh::edge_layer_of(&self.edge_layers, a, b)
    }

    /// Hides (`hide`) or shows the given faces and edges (face edges or loose lines, as vertex pairs), in place.
    pub fn set_hidden(&mut self, faces: &[usize], edges: &[[u32; 2]], hide: bool) -> Result<(), TopologyError> {
        if let Some(&f) = faces.iter().find(|&&f| f >= self.faces.len()) {
            return Err(TopologyError::FaceOutOfRange(f));
        }
        if let Some([a, b]) = self.missing_edge(edges) {
            return Err(TopologyError::NonManifoldEdge { from: a, to: b });
        }
        for &f in faces {
            if self.hidden.len() <= f {
                if !hide {
                    continue;
                }
                self.hidden.resize(f + 1, false);
            }
            self.hidden[f] = hide;
        }
        while self.hidden.last() == Some(&false) {
            self.hidden.pop();
        }
        for &[a, b] in edges {
            self.hidden_edges.retain(|&[x, y]| !((x == a && y == b) || (x == b && y == a)));
            if hide {
                self.hidden_edges.push([a.min(b), a.max(b)]);
            }
        }
        Ok(())
    }

    /// Puts `faces` (with their edges that no other face shares) and `edges` (face edges or loose lines, as vertex pairs) on
    /// `layer`, in place.
    pub(crate) fn set_layer(&mut self, faces: &[usize], edges: &[[u32; 2]], layer: u16) -> Result<(), TopologyError> {
        if let Some(&f) = faces.iter().find(|&&f| f >= self.faces.len()) {
            return Err(TopologyError::FaceOutOfRange(f));
        }
        if let Some([a, b]) = self.missing_edge(edges) {
            return Err(TopologyError::NonManifoldEdge { from: a, to: b });
        }
        let chosen: std::collections::HashSet<u32> = faces.iter().map(|&f| f as u32).collect();
        // an edge goes with its faces when every face on it is chosen
        let mut owned = Vec::new();
        for &f in faces {
            for h in self.all_loops(f).into_iter().flatten() {
                let he = &self.half_edges[h as usize];
                if he.twin == NONE || chosen.contains(&self.half_edges[he.twin as usize].face) {
                    owned.push([he.origin, self.half_edges[he.next as usize].origin]);
                }
            }
        }
        for &f in faces {
            crate::mesh::set_face_layer(&mut self.face_layers, f, layer);
        }
        for [a, b] in owned.into_iter().chain(edges.iter().copied()) {
            crate::mesh::set_edge_layer_in(&mut self.edge_layers, a, b, layer);
        }
        Ok(())
    }

    /// The first of `edges` (vertex pairs) that is neither a face's edge nor a loose line, if any.
    fn missing_edge(&self, edges: &[[u32; 2]]) -> Option<[u32; 2]> {
        if edges.is_empty() {
            return None;
        }
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let mut missing: std::collections::HashSet<(u32, u32)> = edges.iter().map(|&[a, b]| key(a, b)).collect();
        // only the half-edges from an end of one of them are looked up
        let mut end = vec![false; self.positions.len()];
        for v in edges.iter().flatten() {
            if let Some(e) = end.get_mut(*v as usize) {
                *e = true;
            }
        }
        for h in self.half_edges.iter().filter(|h| end[h.origin as usize]) {
            missing.remove(&key(h.origin, self.half_edges[h.next as usize].origin));
        }
        for &[a, b] in &self.lines {
            missing.remove(&key(a, b));
        }
        edges.iter().copied().find(|&[a, b]| missing.contains(&key(a, b)))
    }

    /// Removes a face (SketchUp's Eraser on a face). Its edges stay: as a
    /// neighbour's edges, or else as loose lines. Vertices are kept so indices stay valid.
    pub fn erase_face(&mut self, face: usize) -> Result<(), TopologyError> {
        self.erase_face_with_part(face).map(|_| ())
    }

    /// [`HalfEdgeMesh::erase_face`], and the part it was made on ([`HalfEdgeMesh::edit_near`]), if it was.
    pub(crate) fn erase_face_with_part(&mut self, face: usize) -> Result<Option<Part>, TopologyError> {
        if face >= self.faces.len() {
            return Err(TopologyError::FaceOutOfRange(face));
        }
        match self.erase_near(face) {
            Some(part) => Ok(Some(part)),
            None => self.erase_face_whole(face).map(|()| None),
        }
    }

    /// [`HalfEdgeMesh::erase_face`] on the faces near it; None, and the mesh as it was, when it is not made there.
    fn erase_near(&mut self, face: usize) -> Option<Part> {
        let corners: Vec<[f64; 3]> = self.face_vertices(face).iter().map(|&v| self.positions[v as usize]).collect();
        let region = crate::mesh::bounds_of(corners.iter()).map(|(lo, hi)| [lo, hi])?;
        self.edit_near(region, |p, part| p.erase_face_whole(part.of(face)?).ok()).map(|((), part)| part)
    }

    /// [`HalfEdgeMesh::erase_face`] on the whole mesh.
    fn erase_face_whole(&mut self, face: usize) -> Result<(), TopologyError> {
        let mut m = self.to_mesh();
        let (ring, holes) = m.remove_face_loops(face);
        let still: std::collections::HashSet<(u32, u32)> = m.edges().into_iter().collect();
        for r in std::iter::once(&ring).chain(&holes) {
            for i in 0..r.len() {
                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                if !still.contains(&(a.min(b), a.max(b))) {
                    m.lines.push([a, b]);
                }
            }
        }
        *self = Self::from_mesh(&m)?;
        Ok(())
    }

    /// Line tool: a line from `a` to `b` drawn into what is there (see [`crate::imprint`]): it joins the corners and edges it
    /// meets, splits a face it crosses from edge to edge, and is otherwise a loose line. A closed loop it completes, of
    /// loose lines and face edges lying in one plane, becomes a face, as in SketchUp. Returns the face that was made or
    /// split off, if any. A line that is already there (or has no length) changes nothing.
    pub fn add_line(&mut self, a: [f64; 3], b: [f64; 3]) -> Result<Option<usize>, TopologyError> {
        self.add_line_with_part(a, b).map(|(made, _)| made)
    }

    /// [`HalfEdgeMesh::add_line`], and the part it was drawn on ([`HalfEdgeMesh::edit_near`]), if it was.
    pub(crate) fn add_line_with_part(&mut self, a: [f64; 3], b: [f64; 3]) -> Result<(Option<usize>, Option<Part>), TopologyError> {
        if let Some((made, part)) = self.lines_near(&[a, b], false) {
            return Ok((made, Some(part)));
        }
        let drawn = self.draw_line(a, b)?;
        Ok((self.close_loops(drawn, None).unwrap_or(None), None))
    }

    /// Lines from each of `points` to the next and from the last back to the first, drawn one after the other as
    /// [`HalfEdgeMesh::add_line`] draws them (the Rectangle, Circle and Polygon tools). Returns the face made last, if any.
    pub fn add_outline(&mut self, points: &[[f64; 3]]) -> Result<Option<usize>, TopologyError> {
        self.add_outline_with_part(points).map(|(made, _)| made)
    }

    /// [`HalfEdgeMesh::add_outline`], and the part it was drawn on ([`HalfEdgeMesh::edit_near`]) when all of it was drawn
    /// on one.
    pub(crate) fn add_outline_with_part(&mut self, points: &[[f64; 3]]) -> Result<(Option<usize>, Option<Part>), TopologyError> {
        if let Some((made, part)) = self.lines_near(points, true) {
            return Ok((made, Some(part)));
        }
        let mut made = None;
        for i in 0..points.len() {
            if let Some(f) = self.add_line(points[i], points[(i + 1) % points.len()])? {
                made = Some(f);
            }
        }
        Ok((made, None))
    }

    /// The loops the loose lines `drawn` added may close, closed ([`HalfEdgeMesh::close_loop`]): the face made last, if any.
    /// Closing removes the lines of the loop, any of them, so the others are found again by their ends (a line that closed
    /// into a face is no loose line any more). [`Beyond`] when a search goes outside `within` (on a part).
    fn close_loops(&mut self, drawn: Drawn, within: Option<Bounds>) -> Result<Option<usize>, Beyond> {
        let Drawn { mut made, ends, tol } = drawn;
        for [a, b] in ends.into_iter().rev() {
            if let Some(line) = self.lines.iter().position(|&[x, y]| (x, y) == (a, b) || (x, y) == (b, a)) {
                if let Some(f) = self.close_loop_within(line, tol * 10.0, within)? {
                    made = Some(f);
                }
            }
        }
        Ok(made)
    }

    /// The lines from each of `points` to the next (and from the last back to the first when `closed`), drawn as
    /// [`HalfEdgeMesh::add_line`] draws them, on the faces near them. When a search for a loop they close goes past the part,
    /// they are drawn again on a wider part, up to [`WIDER`] times. The face made last and the part they were drawn on; None,
    /// and the mesh as it was, when they are not drawn on a part.
    fn lines_near(&mut self, points: &[[f64; 3]], closed: bool) -> Option<(Option<usize>, Part)> {
        let mut region = crate::mesh::bounds_of(points.iter())?;
        let ends = if closed { points.len() } else { points.len() - 1 };
        for _ in 0..=WIDER {
            let mut past = None;
            let near = self.edit_near([region.0, region.1], |p, part| {
                let mut made = None;
                for i in 0..ends {
                    let drawn = p.draw_line(points[i], points[(i + 1) % points.len()]).ok()?;
                    match p.close_loops(drawn, Some(part.whole_within())) {
                        Ok(f) => made = f.or(made),
                        Err(Beyond) => {
                            past = Some(part.whole_within());
                            return None;
                        }
                    }
                }
                Some(made)
            });
            match (near, past) {
                (Some((made, part)), _) => return Some((made.map(|f| part.placed(f)), part)),
                // the box it went past, grown each way by half its longest side: a search may leave it any way, even out of
                // the plane of a flat part (up a line standing on it)
                (None, Some((lo, hi))) => {
                    let d = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max) / 2.0;
                    region = (lo.map(|c| c - d), hi.map(|c| c + d));
                }
                (None, None) => return None,
            }
        }
        None
    }

    /// The line `a`-`b` drawn into what is there as [`HalfEdgeMesh::add_line`] draws it, before any loop is closed.
    fn draw_line(&mut self, a: [f64; 3], b: [f64; 3]) -> Result<Drawn, TopologyError> {
        let mut m = self.to_mesh();
        let tol = line_tolerance(m.tolerance(), a, b);
        let (added, split) = crate::imprint::add_segment(&mut m, a, b, tol);
        *self = Self::from_mesh(&m)?;
        let made = split.then(|| self.face_count() - 1);
        let ends = added.iter().filter_map(|&i| self.lines.get(i).copied()).collect();
        Ok(Drawn { made, ends, tol })
    }

    /// Erases loose line `i` (the Eraser on a line), with its Hide flag, layer and colour, so a line drawn there again has
    /// none of them. Its vertices stay so indices stay valid.
    pub fn erase_line(&mut self, i: usize) -> Result<(), TopologyError> {
        if i >= self.lines.len() {
            return Err(TopologyError::FaceOutOfRange(i));
        }
        let [a, b] = self.lines.remove(i);
        let same = |&[x, y]: &[u32; 2]| (x == a && y == b) || (x == b && y == a);
        // kept while another line or a face's edge still joins the two points
        let joined =
            self.lines.iter().any(same) || self.half_edges.iter().any(|h| same(&[h.origin, self.half_edges[h.next as usize].origin]));
        if !joined {
            self.hidden_edges.retain(|e| !same(e));
            self.edge_layers.retain(|(e, _)| !same(e));
            self.edge_colors.retain(|(e, _)| !same(e));
        }
        Ok(())
    }

    /// Erases edges, given as vertex pairs (Delete on selected edges), as SketchUp does: a loose line goes; an edge between
    /// two faces lying in one plane joins them into one face; any other edge takes the faces on it with it (and the faces
    /// joined to those by hidden seams, which are one face with a hole), their other edges staying as loose lines where no
    /// face is left. Returns how many edges were kept because the two faces either side could not become one face (an outline
    /// round any openings, theirs and those they make together).
    /// Vertices are kept so indices stay valid.
    pub fn erase_edges(&mut self, edges: &[[u32; 2]]) -> Result<usize, TopologyError> {
        self.erase_edges_with_part(edges).map(|(kept, _)| kept)
    }

    /// [`HalfEdgeMesh::erase_edges`], and the part it was made on ([`HalfEdgeMesh::edit_near`]), if it was.
    pub(crate) fn erase_edges_with_part(&mut self, edges: &[[u32; 2]]) -> Result<(usize, Option<Part>), TopologyError> {
        match self.erase_edges_near(edges) {
            Some((kept, part)) => Ok((kept, Some(part))),
            None => self.erase_edges_whole(edges).map(|kept| (kept, None)),
        }
    }

    /// [`HalfEdgeMesh::erase_edges`] on the faces near the edges; None, and the mesh as it was, when it is not made there:
    /// also when a face it takes away lies wholly outside the box where the part holds every face round its corners, as what
    /// goes with it (the faces seamed to it, its edges left as lines where no face is left) needs the faces round it.
    fn erase_edges_near(&mut self, edges: &[[u32; 2]]) -> Option<(usize, Part)> {
        let ends: Vec<[f64; 3]> = edges.iter().flatten().map(|&v| self.positions.get(v as usize).copied()).collect::<Option<_>>()?;
        let region = crate::mesh::bounds_of(ends.iter()).map(|(lo, hi)| [lo, hi])?;
        self.edit_near(region, |p, part| {
            let mine: Vec<[u32; 2]> = edges.iter().map(|&[a, b]| Some([part.corner_of(a)?, part.corner_of(b)?])).collect::<Option<_>>()?;
            let kept = p.erase_edges_whole(&mine).ok()?;
            part.took_within(p).then_some(kept)
        })
    }

    /// [`HalfEdgeMesh::erase_edges`] on the whole mesh.
    fn erase_edges_whole(&mut self, edges: &[[u32; 2]]) -> Result<usize, TopologyError> {
        use std::collections::HashSet;
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let mut gone: Vec<(u32, u32)> = edges.iter().map(|&[a, b]| key(a, b)).collect();
        gone.sort_unstable();
        gone.dedup();
        let gone_set: HashSet<(u32, u32)> = gone.iter().copied().collect();
        let mut m = self.to_mesh();
        let tol = m.tolerance();
        m.lines.retain(|&[a, b]| !gone_set.contains(&key(a, b)));
        let seams: HashSet<(u32, u32)> = m.seams.iter().map(|&[a, b]| key(a, b)).collect();
        let on_edge = |m: &Mesh, e: (u32, u32)| -> Vec<usize> {
            (0..m.faces.len()).filter(|&f| m.loops(f).any(|r| (0..r.len()).any(|i| key(r[i], r[(i + 1) % r.len()]) == e))).collect()
        };
        let mut kept = 0;
        for &e in &gone {
            let faces = on_edge(&m, e);
            if faces.is_empty() {
                continue;
            }
            if let [a, b] = faces[..] {
                if let Some((ring, holes)) = crate::merge::join_pair(&m, a, b, tol) {
                    let (lo, hi) = (a.min(b), a.max(b));
                    m.remove_face_loops(hi);
                    m.faces[lo] = ring;
                    m.set_holes(lo, holes);
                    continue;
                }
                // in one plane but not one face (their border pinched at a corner): left as it is, rather than lose both
                if crate::merge::coplanar(&m, a, b, tol) {
                    kept += 1;
                    continue;
                }
            }
            // the faces on it go, with the faces seamed to them
            let mut take: HashSet<usize> = faces.into_iter().collect();
            loop {
                let more: Vec<usize> = (0..m.faces.len())
                    .filter(|f| !take.contains(f))
                    .filter(|&f| {
                        let r = &m.faces[f];
                        (0..r.len()).any(|i| {
                            let s = key(r[i], r[(i + 1) % r.len()]);
                            seams.contains(&s)
                                && take.iter().any(|&t| {
                                    let q = &m.faces[t];
                                    (0..q.len()).any(|j| key(q[j], q[(j + 1) % q.len()]) == s)
                                })
                        })
                    })
                    .collect();
                if more.is_empty() {
                    break;
                }
                take.extend(more);
            }
            let mut take: Vec<usize> = take.into_iter().collect();
            take.sort_unstable_by(|x, y| y.cmp(x));
            let rings: Vec<Vec<u32>> = take
                .iter()
                .flat_map(|&f| {
                    let (outline, holes) = m.remove_face_loops(f);
                    std::iter::once(outline).chain(holes)
                })
                .collect();
            let still: HashSet<(u32, u32)> = m.edges().into_iter().collect();
            let mut lines: HashSet<(u32, u32)> = m.lines.iter().map(|&[a, b]| key(a, b)).collect();
            for r in rings {
                for i in 0..r.len() {
                    let s = key(r[i], r[(i + 1) % r.len()]);
                    if !still.contains(&s) && !seams.contains(&s) && !gone_set.contains(&s) && lines.insert(s) {
                        m.lines.push([s.0, s.1]);
                    }
                }
            }
        }
        let face_edges: HashSet<(u32, u32)> = m.edges().into_iter().collect();
        m.seams.retain(|&[a, b]| face_edges.contains(&key(a, b)));
        *self = Self::from_mesh(&m)?;
        Ok(kept)
    }

    /// Loose line number `new_line` may close a loop: the shortest path of other loose lines and face edges from one of
    /// its ends back to the other, if it lies in one plane with at least three corners and covers no face already there,
    /// becomes a face (its loose lines turn into the face's edges). What the loop becomes is [`closing`]'s choice.
    pub(crate) fn close_loop(&mut self, new_line: usize, tol: f64) -> Option<usize> {
        self.close_loop_within(new_line, tol, None).unwrap_or(None)
    }

    /// [`HalfEdgeMesh::close_loop`]; on a part of a mesh, [`Beyond`] when the search comes to a corner outside `within`, the
    /// box where every corner has all its lines and edges in the part (so far the search goes as on the whole mesh).
    fn close_loop_within(&mut self, new_line: usize, tol: f64, within: Option<Bounds>) -> Result<Option<usize>, Beyond> {
        let [a, b] = self.lines[new_line];
        // a loop can only close where both ends already meet something (another loose line or a face): drawing an outline
        // line by line, that is every line but the last, and skipping the search keeps a long outline from taking seconds
        // (each search lists and sorts every edge)
        let meets = |v: u32| {
            self.lines.iter().enumerate().any(|(i, l)| i != new_line && (l[0] == v || l[1] == v))
                || self.half_edges.iter().any(|h| h.origin == v)
        };
        if !meets(a) || !meets(b) {
            return Ok(None);
        }
        let mesh = self.to_mesh();
        let mut adjacent: HashMap<u32, Vec<(u32, usize)>> = HashMap::new();
        for (i, &[x, y]) in self.lines.iter().enumerate() {
            if i != new_line {
                adjacent.entry(x).or_default().push((y, i));
                adjacent.entry(y).or_default().push((x, i));
            }
        }
        // face edges can close a loop too (usize::MAX marks them: not a loose line)
        for (x, y) in mesh.edges() {
            adjacent.entry(x).or_default().push((y, usize::MAX));
            adjacent.entry(y).or_default().push((x, usize::MAX));
        }
        // breadth first from b to a
        let mut came: HashMap<u32, (u32, usize)> = HashMap::new();
        let mut queue = std::collections::VecDeque::from([b]);
        came.insert(b, (b, usize::MAX));
        let outside = |p: [f64; 3]| within.is_some_and(|(lo, hi)| (0..3).any(|i| p[i] < lo[i] || p[i] > hi[i]));
        while let Some(v) = queue.pop_front() {
            if v == a {
                break;
            }
            if outside(self.positions[v as usize]) {
                return Err(Beyond);
            }
            for &(w, line) in adjacent.get(&v).map(|n| n.as_slice()).unwrap_or(&[]) {
                if let std::collections::hash_map::Entry::Vacant(e) = came.entry(w) {
                    e.insert((v, line));
                    queue.push_back(w);
                }
            }
        }
        if !came.contains_key(&a) {
            return Ok(None);
        }
        let (mut ring, mut used) = (vec![a], vec![new_line]);
        let mut v = a;
        while v != b {
            let (prev, line) = came[&v];
            ring.push(prev);
            if line != usize::MAX {
                used.push(line);
            }
            v = prev;
        }
        Ok(self.close_ring(&mesh, ring, used, tol))
    }

    /// The loop `ring` that [`HalfEdgeMesh::close_loop`] found in `mesh` (this mesh), made what [`closing`] says, its loose
    /// lines `used` turned into the face's edges. Returns the face made.
    fn close_ring(&mut self, mesh: &Mesh, ring: Vec<u32>, mut used: Vec<usize>, tol: f64) -> Option<usize> {
        let plan = closing(mesh, ring, tol)?;
        used.sort_unstable_by(|x, y| y.cmp(x));
        let mut m = self.to_mesh();
        for &i in &used {
            m.lines.remove(i);
        }
        match plan {
            // drawn inside a face (a rectangle on a box's top): the face gets a hole there, filled by the new face
            Closing::Hole { host, ring } => {
                let inner = crate::imprint::cut_hole(&mut m, host, &ring)?;
                let h = Self::from_mesh(&m).ok()?;
                *self = h;
                Some(inner)
            }
            Closing::Face(ring) => {
                // the other winding when this one runs the same way as a neighbouring face's edge
                for attempt in 0..2 {
                    let mut trial = m.clone();
                    let face: Vec<u32> = if attempt == 0 { ring.clone() } else { ring.iter().rev().copied().collect() };
                    trial.faces.push(face);
                    if let Ok(h) = Self::from_mesh(&trial) {
                        *self = h;
                        return Some(self.face_count() - 1);
                    }
                }
                None
            }
        }
    }

    /// Extrudes `face` along its normal by `distance` (negative pushes inward).
    ///
    /// * A face that borders other faces (part of a solid) is replaced by side
    ///   walls and a moved copy, so a closed solid stays closed.
    /// * A free-standing face stays behind as the base and becomes a solid.
    ///
    /// Face indices are not stable across this call; the new far face is returned (face 0 when it is gone: pushed flat onto
    /// a face with the same corners, the solid between them gone).
    pub fn push_pull(&mut self, face: usize, distance: f64) -> Result<usize, TopologyError> {
        Ok(self.push_pull_welding(face, distance)?.0.unwrap_or(0))
    }

    /// [`HalfEdgeMesh::push_pull`]: where the face pushed went (None when it is gone), and the corners it welded onto corners
    /// already there (a face landed on another), by identity (see [`crate::collapse::Welded`]).
    pub(crate) fn push_pull_welding(
        &mut self,
        face: usize,
        distance: f64,
    ) -> Result<(Option<usize>, crate::collapse::Welded), TopologyError> {
        if face >= self.faces.len() {
            return Err(TopologyError::FaceOutOfRange(face));
        }
        if distance == 0.0 {
            return Err(TopologyError::ZeroDistance);
        }
        let n = self.face_normal(face);
        if n == [0.0; 3] {
            return Err(TopologyError::DegenerateNormal);
        }
        let attached = self.all_loops(face).iter().flatten().any(|&h| self.half_edges[h as usize].twin != NONE);
        if let Some(moved) = self.push_pull_by_moving(face, n, distance)? {
            return Ok(moved);
        }
        // the outline and the holes: each gets walls (a hole's run round the opening, facing into it)
        let loops: Vec<Vec<u32>> = std::iter::once(self.face_vertices(face)).chain(self.face_holes(face)).collect();

        let mut m = self.to_mesh();
        if attached && distance < 0.0 {
            // pushed into its own solid: never through other faces of it (the pocket's floor may end on the far face)
            let corners: std::collections::BTreeSet<u32> = loops.iter().flatten().copied().collect();
            if self.sweep_blocked(&m, face, &corners, n, distance) {
                return Err(TopologyError::PushedThrough);
            }
        }
        let first_new = m.positions.len() as u32;
        let tops: Vec<Vec<u32>> = loops
            .iter()
            .map(|ring| {
                ring.iter()
                    .map(|&v| {
                        let p = m.positions[v as usize];
                        m.add_vertex([p[0] + n[0] * distance, p[1] + n[1] * distance, p[2] + n[2] * distance])
                    })
                    .collect()
            })
            .collect();

        let reversed = |v: &[u32]| -> Vec<u32> { v.iter().rev().copied().collect() };
        // `outward` is true when the walls keep the original edge direction a->b.
        let (base, far, outward) = if attached {
            (None, tops.clone(), true)
        } else if distance > 0.0 {
            (Some(loops.iter().map(|r| reversed(r)).collect::<Vec<_>>()), tops.clone(), true)
        } else {
            (Some(loops.clone()), tops.iter().map(|r| reversed(r)).collect(), false)
        };

        // the pushed face keeps its colour (and so does the base it leaves behind); the new side walls start unpainted
        // and the face that was pushed (the far one) keeps its identity; the base it leaves behind is a new face
        let color = m.color_of(face);
        let id = m.face_id(face);
        let layer = m.layer_of(face);
        m.remove_face(face);
        let put = |m: &mut Mesh, mut rings: Vec<Vec<u32>>, color: Option<crate::Paint>, id: FaceId| {
            let outline = rings.remove(0);
            m.faces.push(outline);
            let f = m.faces.len() - 1;
            m.set_color(f, color);
            m.set_face_id(f, id);
            if id != 0 {
                m.set_layer(f, layer);
            }
            m.set_holes(f, rings);
        };
        if let Some(b) = base {
            put(&mut m, b, color, 0);
        }
        for (ring, top) in loops.iter().zip(&tops) {
            let n_ring = ring.len();
            for i in 0..n_ring {
                let j = (i + 1) % n_ring;
                let (a, b, a2, b2) = (ring[i], ring[j], top[i], top[j]);
                m.faces.push(if outward { vec![a, b, b2, a2] } else { vec![b, a, a2, b2] });
            }
        }
        put(&mut m, far, color, id);

        // a pocket whose floor lands on the face opposite, or flush with a face around it, is closed up (SketchUp)
        let (at, welded) = if attached {
            let new: Vec<u32> = (first_new..m.positions.len() as u32).collect();
            let last = m.faces.len() - 1;
            // the moved corners are new ones (the walls' and the far face's): no face had them before the push
            crate::collapse::settle(&mut m, &new, last, &HashMap::new())?
        } else {
            (Some(m.faces.len() - 1), Vec::new())
        };
        *self = Self::landed(&m)?;
        Ok((at.map(|f| f.min(self.face_count().saturating_sub(1))), welded))
    }

    /// Push/Pull of a face whose every edge borders another face, all of them at right angles to it: the face just moves and
    /// those faces stretch (or shrink) to follow, as in SketchUp, with no walls stacked over the old ones. A face that comes
    /// to lie on another one (flush with the surface it was raised from, or on the far side of the solid) merges with it and
    /// the walls that shrank to nothing go. None when the face is not of that kind (the walls are built instead); else where
    /// the face went (None when it is gone) and the corners welded (see [`HalfEdgeMesh::push_pull_welding`]).
    fn push_pull_by_moving(
        &mut self,
        face: usize,
        n: [f64; 3],
        distance: f64,
    ) -> Result<Option<(Option<usize>, crate::collapse::Welded)>, TopologyError> {
        let loops = self.all_loops(face);
        if loops.iter().flatten().any(|&h| self.half_edges[h as usize].twin == NONE) {
            return Ok(None);
        }
        let moved: std::collections::BTreeSet<u32> = loops.iter().flatten().map(|&h| self.half_edges[h as usize].origin).collect();
        // every face at a moved corner must contain the direction of the push, or it would bend
        let mut around: Vec<usize> = Vec::new();
        for h in &self.half_edges {
            if moved.contains(&h.origin) && h.face as usize != face {
                around.push(h.face as usize);
            }
        }
        around.sort_unstable();
        around.dedup();
        for &f in &around {
            if dot(self.face_normal(f), n).abs() > 1e-6 {
                return Ok(None);
            }
        }
        // the way each of them faces: one the move stretches past its own edge is traced again facing that way
        let mut facing: HashMap<FaceId, [f64; 3]> = around.iter().map(|&f| (self.face_id(f), self.face_normal(f))).collect();

        let before = self.to_mesh();
        let volume_before = crate::inspect::signed_volume(&before);
        let blocked = self.sweep_blocked(&before, face, &moved, n, distance);
        let mut m = before;
        for &v in &moved {
            let p = m.positions[v as usize];
            m.positions[v as usize] = [p[0] + n[0] * distance, p[1] + n[1] * distance, p[2] + n[2] * distance];
        }
        if blocked {
            // through the whole of a solid that is one closed piece: it comes out the other side, inside out, and turns
            // right side out again, as a box pushed past its bottom becomes a box below it. Only a prism along the push does
            // that: every corner that stays lies in the one far face's plane. Any other shape (an L, a step) would cross itself.
            let pieces = pieces(&m);
            let tol = m.tolerance();
            let level = |v: u32| dot(m.positions[v as usize], n);
            let mut staying = m.faces.iter().chain(m.holes.iter().flatten()).flatten().copied().filter(|v| !moved.contains(v));
            let prism = staying.next().is_some_and(|first| staying.all(|v| (level(v) - level(first)).abs() <= tol));
            if pieces != 1 || !prism || volume_before <= 0.0 || crate::inspect::signed_volume(&m) >= 0.0 || !self.is_closed() {
                return Err(TopologyError::PushedThrough);
            }
            for ring in m.faces.iter_mut().chain(m.holes.iter_mut().flatten()) {
                ring.reverse();
            }
            // and so each face round it faces the other way
            facing.values_mut().for_each(|w| *w = w.map(|c| -c));
        }
        let moved: Vec<u32> = moved.into_iter().collect();
        let (at, welded) = crate::collapse::settle(&mut m, &moved, face, &facing)?;
        *self = Self::landed(&m)?;
        Ok(Some((at.map(|f| f.min(self.face_count().saturating_sub(1))), welded)))
    }

    /// The half-edge mesh of what a push left: faces meeting more than two at an edge (two blocks pushed to touch along an
    /// edge only) are no valid solid.
    fn landed(m: &Mesh) -> Result<Self, TopologyError> {
        Self::from_mesh(m).map_err(|e| match e {
            TopologyError::NonManifoldEdge { .. } => TopologyError::NoValidSolid,
            e => e,
        })
    }

    /// Whether the face, moved by `distance` along `n`, would cross faces of its own solid before its end (touching them at
    /// the end, flush, is not crossing).
    fn sweep_blocked(&self, mesh: &Mesh, face: usize, moved: &std::collections::BTreeSet<u32>, n: [f64; 3], distance: f64) -> bool {
        let group = pieces_of(mesh);
        sweeps_through(mesh, face, moved, n, distance, |f| group[f] == group[face])
    }

    /// The box a Push/Pull of `face` by `distance` sweeps through: the face where it is and where it would go. None when there
    /// is no such face or it has no normal.
    pub(crate) fn push_region(&self, face: usize, distance: f64) -> Option<[[f64; 3]; 2]> {
        if face >= self.faces.len() {
            return None;
        }
        let n = self.face_normal(face);
        if n == [0.0; 3] {
            return None;
        }
        let corners: Vec<[f64; 3]> = self.face_vertices(face).iter().map(|&v| self.positions[v as usize]).collect();
        let there: Vec<[f64; 3]> = corners.iter().map(|p| [0, 1, 2].map(|i| p[i] + n[i] * distance)).collect();
        crate::mesh::bounds_of(corners.iter().chain(&there)).map(|(lo, hi)| [lo, hi])
    }

    /// Whether `face`, pushed by `distance`, would cross any other face on its way, of its own solid or not (see
    /// `sweep_blocked`, which counts only its own solid's).
    pub(crate) fn push_crosses(&self, face: usize, distance: f64) -> bool {
        let n = self.face_normal(face);
        let moved: std::collections::BTreeSet<u32> =
            self.all_loops(face).iter().flatten().map(|&h| self.half_edges[h as usize].origin).collect();
        sweeps_through(&self.to_mesh(), face, &moved, n, distance, |_| true)
    }

    /// Nearest face hit by a ray, as (face index, distance along the ray).
    /// Faces are treated as two-sided.
    pub fn pick_face(&self, origin: [f64; 3], dir: [f64; 3]) -> Option<(usize, f64)> {
        self.to_mesh().pick_face(origin, dir)
    }

    /// Splits `face` along the chord between vertices `a` and `b`, which must be
    /// distinct, non-adjacent corners of the face. The original face keeps the
    /// `a..b` side; the returned index is the new face on the `b..a` side.
    pub fn split_face(&mut self, face: usize, a: u32, b: u32) -> Result<usize, TopologyError> {
        if face >= self.face_count() {
            return Err(TopologyError::FaceOutOfRange(face));
        }
        let lp = self.face_loop(face);
        let n = lp.len();
        let pos_a = lp.iter().position(|&h| self.half_edges[h as usize].origin == a);
        let pos_b = lp.iter().position(|&h| self.half_edges[h as usize].origin == b);
        let (Some(ia), Some(ib)) = (pos_a, pos_b) else {
            return Err(TopologyError::InvalidSplit);
        };
        let adjacent = (ia + 1) % n == ib || (ib + 1) % n == ia;
        if ia == ib || adjacent {
            return Err(TopologyError::InvalidSplit);
        }

        let he_a = lp[ia];
        let he_b = lp[ib];
        let last_before_b = lp[(ib + n - 1) % n]; // ends at b, on the a..b side
        let last_before_a = lp[(ia + n - 1) % n]; // ends at a, on the b..a side

        let new_face = self.faces.len() as u32;
        let chord_ba = self.half_edges.len() as u32; // b -> a, closes the a..b side
        let chord_ab = chord_ba + 1; // a -> b, closes the b..a side

        self.half_edges.push(HalfEdge { origin: b, next: he_a, twin: chord_ab, face: face as u32 });
        self.half_edges.push(HalfEdge { origin: a, next: he_b, twin: chord_ba, face: new_face });
        self.half_edges[last_before_b as usize].next = chord_ba;
        self.half_edges[last_before_a as usize].next = chord_ab;

        // Reassign the b..a side to the new face.
        let mut h = he_b;
        while h != chord_ab {
            self.half_edges[h as usize].face = new_face;
            h = self.half_edges[h as usize].next;
        }
        self.faces[face] = he_a;
        self.faces.push(he_b);
        self.face_ids.push(fresh_face_id());
        self.holes.push(Vec::new());
        // each hole goes with the half it lies in
        let holes = std::mem::take(&mut self.holes[face]);
        if !holes.is_empty() {
            let normal = self.face_normal(face);
            let outline_new: Vec<[f64; 3]> = self.face_vertices(new_face as usize).iter().map(|&v| self.positions[v as usize]).collect();
            for start in holes {
                let p = self.positions[self.half_edges[start as usize].origin as usize];
                let owner = if point_in_ring(&outline_new, p, normal) { new_face } else { face as u32 };
                for h in self.walk(start) {
                    self.half_edges[h as usize].face = owner;
                }
                self.holes[owner as usize].push(start);
            }
        }
        // the new half keeps the face's colour
        if let Some(&c @ Some(_)) = self.colors.get(face) {
            self.colors.resize(new_face as usize + 1, None);
            self.colors[new_face as usize] = c;
        }
        if self.hidden.get(face) == Some(&true) {
            self.hidden.resize(new_face as usize + 1, false);
            self.hidden[new_face as usize] = true;
        }
        if let Some(&l) = self.face_layers.get(face).filter(|&&l| l != 0) {
            crate::mesh::set_face_layer(&mut self.face_layers, new_face as usize, l);
        }
        Ok(new_face as usize)
    }
}

/// How close a new line's ends must come to what is there to join it (`HalfEdgeMesh::add_line`): the model's own
/// tolerance (`model`, [`Mesh::tolerance`]), with the new line in it (a first line on an empty model has only itself).
pub(crate) fn line_tolerance(model: f64, a: [f64; 3], b: [f64; 3]) -> f64 {
    let span = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    let reach = a.iter().chain(b.iter()).fold(0.0f64, |r, c| r.max(c.abs()));
    model.max(span * 1e-7).max(reach * 1e-12).max(1e-10)
}

/// What a closed loop of lines becomes (see [`closing`]).
pub(crate) enum Closing {
    /// A new face, wound as given.
    Face(Vec<u32>),
    /// A hole cut in face `host` and a new face filling it (`imprint::cut_hole`), wound as given.
    Hole { host: usize, ring: Vec<u32> },
}

/// What the loop `ring` (corners, from the new line's first end back round to its other end, as `close_loop` finds it) makes
/// in `mesh`: nothing when it has under three corners, does not lie in one plane (within `tol`) or overlaps a face's edge
/// without meeting it; a hole in the face it lies on (wound as that face is); else a face of its own, facing up if it lies
/// flat, else toward the front (-Y), else toward +X. A face lying wholly inside the loop is not one it lies on.
pub(crate) fn closing(mesh: &Mesh, mut ring: Vec<u32>, tol: f64) -> Option<Closing> {
    if ring.len() < 3 {
        return None;
    }
    // one plane: every corner within tol of the plane through the first, by the ring's normal
    let pts: Vec<[f64; 3]> = ring.iter().map(|&v| mesh.positions[v as usize]).collect();
    let mut n = [0.0f64; 3];
    for i in 0..pts.len() {
        let (p, q) = (pts[i], pts[(i + 1) % pts.len()]);
        n[0] += (p[1] - q[1]) * (p[2] + q[2]);
        n[1] += (p[2] - q[2]) * (p[0] + q[0]);
        n[2] += (p[0] - q[0]) * (p[1] + q[1]);
    }
    let len = dot(n, n).sqrt();
    if len < 1e-12 {
        return None;
    }
    let n = n.map(|c| c / len);
    if pts.iter().any(|&p| dot(sub(p, pts[0]), n).abs() > tol) {
        return None;
    }
    // not over a face already there: the middle of the new face (a point just inside its first corner) is in none. A face
    // that lies inside the loop (every corner of its outline inside it, none of them the loop's) does not count: drawn first,
    // the loop closed round it later, as an outline that reaches an opening along a bridge of lines and back closes the
    // opening's loop first
    let probe = {
        let k = pts.len();
        let (p0, p1, pl) = (pts[0], pts[1], pts[k - 1]);
        [(p0[0] + p1[0] + pl[0]) / 3.0, (p0[1] + p1[1] + pl[1]) / 3.0, (p0[2] + p1[2] + pl[2]) / 3.0]
    };
    let within = |f: usize| {
        mesh.faces[f].iter().all(|&v| {
            let p = mesh.positions[v as usize];
            !ring.contains(&v) && dot(sub(p, pts[0]), n).abs() <= tol && point_in_ring(&pts, p, n)
        })
    };
    let mut host = None;
    for f in (0..mesh.faces.len()).filter(|&f| crate::imprint::on_face(mesh, f, probe, tol)) {
        if crate::imprint::on_face_all(mesh, f, &pts, tol) {
            host = Some(f);
            break;
        }
        if !within(f) {
            return None; // it overlaps the face's edge without meeting it: leave the lines
        }
    }

    // which way it faces: up if it lies flat, else toward the front (-Y), else toward +X
    let want = if n[2].abs() > 0.1 {
        n[2] > 0.0
    } else if n[1].abs() > 0.1 {
        n[1] < 0.0
    } else {
        n[0] > 0.0
    };
    if !want {
        ring.reverse();
    }
    // drawn inside a face (a rectangle on a box's top): the face gets a hole there, filled by the new face
    if let Some(f) = host {
        let (hn, _) = crate::imprint::face_plane(mesh, &mesh.faces[f])?;
        // the ring's normal now (it may have been turned round above), to wind as the face around it does
        let now = if want { n } else { n.map(|c| -c) };
        if dot(hn, now) < 0.0 {
            ring.reverse();
        }
        return Some(Closing::Hole { host: f, ring });
    }
    Some(Closing::Face(ring))
}

/// Whether `p` lies inside the polygon `ring` (in the plane with this normal), seen along the normal's main axis.
pub(crate) fn point_in_ring(ring: &[[f64; 3]], p: [f64; 3], normal: [f64; 3]) -> bool {
    let a = normal.map(f64::abs);
    let (x, y) = if a[0] >= a[1] && a[0] >= a[2] {
        (1, 2)
    } else if a[1] >= a[2] {
        (2, 0)
    } else {
        (0, 1)
    };
    let mut inside = false;
    for i in 0..ring.len() {
        let (u, v) = (ring[i], ring[(i + 1) % ring.len()]);
        if (u[y] > p[y]) != (v[y] > p[y]) && p[x] < u[x] + (p[y] - u[y]) * (v[x] - u[x]) / (v[y] - u[y]) {
            inside = !inside;
        }
    }
    inside
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Whether face `face` of `mesh`, moved by `distance` along `n`, would cross a face `among` takes in (other than itself and
/// those with a corner in `moved`) before its end; touching one at the end, flush, is not crossing. Sampled inside each
/// triangle of the face.
fn sweeps_through(
    mesh: &Mesh,
    face: usize,
    moved: &std::collections::BTreeSet<u32>,
    n: [f64; 3],
    distance: f64,
    among: impl Fn(usize) -> bool,
) -> bool {
    let dir = n.map(|c| c * distance.signum());
    let reach = distance.abs();
    let slack = mesh.tolerance() * 100.0;
    let others: Vec<[[f64; 3]; 3]> = (0..mesh.faces.len())
        .filter(|&f| f != face && among(f) && !mesh.faces[f].iter().any(|v| moved.contains(v)))
        .flat_map(|f| mesh.triangulate_face(f).into_iter().map(move |t| t.map(|v| mesh.positions[v as usize])))
        .collect();
    let samples = mesh.triangulate_face(face).into_iter().flat_map(|t| {
        let c = t.map(|v| mesh.positions[v as usize]);
        let mid = [0, 1, 2].map(|i| (c[0][i] + c[1][i] + c[2][i]) / 3.0);
        let towards = move |a: [f64; 3]| [0, 1, 2].map(|i| a[i] + (mid[i] - a[i]) * 0.1);
        [mid, towards(c[0]), towards(c[1]), towards(c[2])]
    });
    samples.into_iter().any(|o| others.iter().any(|&tri| ray_triangle(o, dir, tri).is_some_and(|t| t > slack && t < reach - slack)))
}

/// For every face, the number of the connected piece (faces sharing a vertex) it is in.
fn pieces_of(m: &Mesh) -> Vec<usize> {
    let mut parent: Vec<usize> = (0..m.faces.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut owner: HashMap<u32, usize> = HashMap::new();
    for (f, ring) in m.faces.iter().enumerate() {
        // the openings too: a block on a slab touches the slab's top only at the opening's corners
        for &v in ring.iter().chain(m.holes_of(f).iter().flatten()) {
            match owner.get(&v) {
                Some(&g) => {
                    let (a, b) = (find(&mut parent, f), find(&mut parent, g));
                    parent[a] = b;
                }
                None => {
                    owner.insert(v, f);
                }
            }
        }
    }
    (0..m.faces.len()).map(|f| find(&mut parent, f)).collect()
}

/// How many connected pieces the mesh's faces make.
fn pieces(m: &Mesh) -> usize {
    let mut p = pieces_of(m);
    p.sort_unstable();
    p.dedup();
    p.len()
}

/// Moller-Trumbore ray/triangle intersection, two-sided. Returns the ray parameter.
pub fn ray_triangle(origin: [f64; 3], dir: [f64; 3], tri: [[f64; 3]; 3]) -> Option<f64> {
    let e1 = sub(tri[1], tri[0]);
    let e2 = sub(tri[2], tri[0]);
    let p = cross(dir, e2);
    let det = dot(e1, p);
    // a ray along the triangle's plane, or a triangle of no area, misses; measured against the sizes of the triangle and the
    // ray, so a triangle a hundredth of a millimetre across is met as surely as one a metre across
    if det * det <= 1e-24 * dot(e1, e1) * dot(e2, e2) * dot(dir, dir) {
        return None;
    }
    let inv = 1.0 / det;
    let t0 = sub(origin, tri[0]);
    let u = dot(t0, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(t0, e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot(e2, q) * inv;
    (t > 1e-6).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube() -> Mesh {
        let mut m = Mesh::new();
        for z in [0.0, 1.0] {
            for y in [0.0, 1.0] {
                for x in [0.0, 1.0] {
                    m.add_vertex([x, y, z]);
                }
            }
        }
        // Outward-facing, counter-clockwise quads.
        for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            m.add_face(f.to_vec());
        }
        m
    }

    #[test]
    fn cube_is_a_closed_sphere() {
        let h = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        assert!(h.is_closed());
        assert_eq!(h.edge_count(), 12);
        assert_eq!(h.euler_characteristic(), 2);
        let n = h.face_normal(0);
        assert!((n[2] + 1.0).abs() < 1e-6, "bottom face should point -Z, got {n:?}");
    }

    #[test]
    fn round_trips_through_mesh() {
        let c = cube();
        let mut back = HalfEdgeMesh::from_mesh(&c).unwrap().to_mesh();
        assert_eq!(back.face_ids.len(), 6, "every face has an identity once it is a half-edge mesh");
        assert_eq!(back.vertex_ids.len(), 8, "and every vertex");
        back.face_ids.clear();
        back.vertex_ids.clear();
        assert_eq!(back, c);
    }

    #[test]
    fn rejects_inconsistent_winding() {
        let mut c = cube();
        c.faces[1] = vec![4, 6, 7, 5]; // flipped: now shares directed edges with a neighbour
        c.faces[2] = vec![0, 1, 5, 4];
        c.faces[0] = vec![0, 1, 3, 2]; // flipped
        assert!(matches!(HalfEdgeMesh::from_mesh(&c), Err(TopologyError::NonManifoldEdge { .. })));
    }

    #[test]
    fn split_quad_into_two_triangles() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        let mut h = HalfEdgeMesh::from_mesh(&m).unwrap();
        let new = h.split_face(0, 0, 2).unwrap();

        assert_eq!(h.face_count(), 2);
        assert_eq!(h.face_vertices(0), vec![0, 1, 2]);
        assert_eq!(h.face_vertices(new), vec![2, 3, 0]);
        assert_eq!(h.edge_count(), 5);
        assert_eq!(h.boundary_edge_count(), 4);
        assert_eq!(h.euler_characteristic(), 1); // a disc
        for f in 0..2 {
            assert!((h.face_normal(f)[2] - 1.0).abs() < 1e-6);
        }
    }

    fn square() -> HalfEdgeMesh {
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        h
    }

    fn assert_solid(h: &HalfEdgeMesh, volume: f64) {
        assert!(h.is_closed(), "mesh should be closed");
        assert_eq!(h.euler_characteristic(), 2);
        assert!((h.signed_volume() - volume).abs() < 1e-5, "volume {} != {volume}", h.signed_volume());
    }

    #[test]
    fn push_free_square_up_makes_a_box() {
        let mut h = square();
        h.push_pull(0, 2.0).unwrap();
        assert_eq!(h.face_count(), 6);
        assert_solid(&h, 2.0);
    }

    #[test]
    fn push_free_square_down_makes_a_box() {
        let mut h = square();
        h.push_pull(0, -2.0).unwrap();
        assert_solid(&h, 2.0);
    }

    #[test]
    fn push_cube_top_out_and_in() {
        let top = 1; // [4,5,7,6], the z = 1 face
        let mut out = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        assert!((out.signed_volume() - 1.0).abs() < 1e-5);
        out.push_pull(top, 1.0).unwrap();
        assert_solid(&out, 2.0);

        let mut inward = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        inward.push_pull(top, -0.5).unwrap();
        assert_solid(&inward, 0.5);
    }

    #[test]
    fn push_pull_errors() {
        let mut h = square();
        assert_eq!(h.push_pull(5, 1.0), Err(TopologyError::FaceOutOfRange(5)));
        assert_eq!(h.push_pull(0, 0.0), Err(TopologyError::ZeroDistance));
    }

    #[test]
    fn picks_nearest_face_from_both_sides() {
        let h = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        let (face, t) = h.pick_face([0.5, 0.5, 5.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(face, 1);
        assert!((t - 4.0).abs() < 1e-5);
        let (face, _) = h.pick_face([0.5, 0.5, -5.0], [0.0, 0.0, 1.0]).unwrap();
        assert_eq!(face, 0);
        assert!(h.pick_face([5.0, 5.0, 5.0], [0.0, 0.0, -1.0]).is_none());
    }

    #[test]
    fn a_ray_meets_a_tiny_triangle_as_surely_as_a_large_one() {
        // sides of a hundredth of a millimetre, a metre and a kilometre: met straight on, at a slant and grazing, at the
        // same point a quarter of the way in
        for s in [1e-5, 1.0, 1000.0] {
            let tri = [[0.0, 0.0, 0.0], [s, 0.0, 0.0], [0.0, s, 0.0]];
            let hit = [s / 4.0, s / 4.0, 0.0];
            for dir in [[0.0, 0.0, -1.0], [0.0, 0.6, -0.8], [0.999_95, 0.0, -0.01]] {
                let len = dot(dir, dir).sqrt();
                let from = [0, 1, 2].map(|a| hit[a] - dir[a] / len * s);
                let t = ray_triangle(from, dir.map(|c| c / len), tri);
                assert!(t.is_some_and(|t| (t - s).abs() <= s * 1e-9), "{s} {dir:?}: {t:?}");
            }
            // along its plane, and a triangle of no area: no hit
            assert_eq!(ray_triangle([-s, s / 4.0, 0.0], [1.0, 0.0, 0.0], tri), None, "{s}");
            assert_eq!(ray_triangle([s / 4.0, 0.0, s], [0.0, 0.0, -1.0], [[0.0; 3], [s, 0.0, 0.0], [2.0 * s, 0.0, 0.0]]), None);
        }
    }

    #[test]
    fn edges_and_erase() {
        let mut h = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        h.erase_face(1).unwrap();
        assert_eq!(h.face_count(), 5);
        assert_eq!(h.boundary_edge_count(), 4, "open box");
        assert_eq!(h.edge_count(), 12, "the rim edges stay");
        assert_eq!(h.erase_face(9), Err(TopologyError::FaceOutOfRange(9)));
    }

    #[test]
    fn add_polygon_rejects_degenerate_input() {
        let mut h = HalfEdgeMesh::default();
        assert!(h.add_polygon(&[[0.0; 3], [1.0, 0.0, 0.0]]).is_err());
        let line = [[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        assert_eq!(h.add_polygon(&line), Err(TopologyError::DegenerateNormal));
    }

    #[test]
    fn picks_inside_the_notch_of_a_concave_face_correctly() {
        let mut h = HalfEdgeMesh::default();
        // L-shape: 2 x 2 with the top-right quarter missing.
        let l = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        h.add_polygon(&l).unwrap();
        assert!(h.pick_face([0.5, 1.5, 1.0], [0.0, 0.0, -1.0]).is_some());
        assert!(h.pick_face([1.5, 1.5, 1.0], [0.0, 0.0, -1.0]).is_none(), "the missing quarter");
    }

    #[test]
    fn split_rejects_adjacent_vertices() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        let mut h = HalfEdgeMesh::from_mesh(&m).unwrap();
        assert_eq!(h.split_face(0, 0, 1), Err(TopologyError::InvalidSplit));
    }

    #[test]
    fn erasing_the_edge_between_two_faces_in_one_plane_joins_them() {
        // a 2x1 rectangle split down the middle: two squares sharing the edge 1-4
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 4, 5]);
        m.add_face(vec![1, 2, 3, 4]);
        let mut h = HalfEdgeMesh::from_mesh(&m).unwrap();
        assert_eq!(h.erase_edges(&[[4, 1]]), Ok(0));
        assert_eq!(h.face_count(), 1);
        assert!(h.lines.is_empty());
        let mut ring = h.face_vertices(0);
        ring.sort_unstable();
        assert_eq!(ring, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn erasing_the_edge_between_faces_of_different_paint_hide_or_layer_joins_them_all_the_same() {
        // DAE-97 review: merging keeps such faces apart, the Eraser joins them as SketchUp does; the joined face keeps the
        // first one's paint, Hide flag and layer
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 4, 5]);
        m.add_face(vec![1, 2, 3, 4]);
        m.set_color(0, Some([200, 0, 0].into()));
        m.set_hidden(0, true);
        m.set_layer(0, 2);
        assert_eq!(crate::merge::merge_coplanar(&m, 1e-9).0.faces.len(), 2, "merging keeps them apart");
        let mut h = HalfEdgeMesh::from_mesh(&m).unwrap();
        assert_eq!(h.erase_edges(&[[4, 1]]), Ok(0));
        let after = h.to_mesh();
        assert_eq!(after.faces.len(), 1);
        assert_eq!((after.color_of(0), after.hide_flag(0), after.layer_of(0)), (Some([200, 0, 0].into()), true, 2));
    }

    #[test]
    fn erasing_the_edge_between_two_faces_round_an_opening_joins_them_into_a_face_with_that_opening() {
        // DAE-97: a 3 x 3 square with the opening 1..2 in it, cut in two along x = 1.5 (above and below the opening): the two
        // halves share the edges 1-7 and 10-4. Erasing one joins them, as in SketchUp, and the other goes with it
        let mut m = Mesh::new();
        for [x, y] in [
            [0.0, 0.0],
            [1.5, 0.0],
            [3.0, 0.0],
            [3.0, 3.0],
            [1.5, 3.0],
            [0.0, 3.0],
            [1.0, 1.0],
            [1.5, 1.0],
            [2.0, 1.0],
            [2.0, 2.0],
            [1.5, 2.0],
            [1.0, 2.0],
        ] {
            m.add_vertex([x, y, 0.0]);
        }
        m.add_face(vec![0, 1, 7, 6, 11, 10, 4, 5]);
        m.add_face(vec![1, 2, 3, 4, 10, 9, 8, 7]);
        let mut h = HalfEdgeMesh::from_mesh(&m).unwrap();
        let id = h.face_id(0);
        assert_eq!(h.erase_edges(&[[1, 7]]), Ok(0));
        assert_eq!(h.face_count(), 1);
        assert_eq!(h.face_id(0), id, "the first face's identity");
        assert_eq!(h.face_vertices(0), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(h.face_holes(0), vec![vec![6, 11, 10, 9, 8, 7]], "the opening, run the other way round");
        assert!(h.lines.is_empty(), "the other edge between them is not left as a line");
    }

    #[test]
    fn erasing_an_edge_of_a_box_takes_the_two_faces_on_it() {
        let mut h = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        // the edge 0-1 is on the bottom (0 2 3 1) and the front (0 1 5 4)
        assert_eq!(h.erase_edges(&[[0, 1]]), Ok(0));
        assert_eq!(h.face_count(), 4);
        // every other edge of the two faces still borders a face that is left: no loose lines
        assert!(h.lines.is_empty());
        assert!(!h.to_mesh().edges().contains(&(0, 1)));
    }

    #[test]
    fn erasing_the_outline_edge_of_a_lone_face_leaves_its_other_edges_as_lines() {
        let mut h = square();
        assert_eq!(h.erase_edges(&[[0, 1]]), Ok(0));
        assert_eq!(h.face_count(), 0);
        let mut lines: Vec<(u32, u32)> = h.lines.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
        lines.sort_unstable();
        assert_eq!(lines, vec![(0, 3), (1, 2), (2, 3)]);
        // and a loose line goes when erased
        assert_eq!(h.erase_edges(&[[3, 2]]), Ok(0));
        assert_eq!(h.lines.len(), 2);
    }

    #[test]
    fn small_models_keep_detail_a_micrometre_apart() {
        // a 2 mm square, split by a line 1 um in from its edge: the old fixed 10 um tolerance joined that line to the edge
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [0.002, 0.0, 0.0], [0.002, 0.002, 0.0], [0.0, 0.002, 0.0]]).unwrap();
        let made = h.add_line([0.000001, 0.0, 0.0], [0.000001, 0.002, 0.0]).unwrap();
        assert!(made.is_some(), "the line splits the face");
        assert_eq!(h.face_count(), 2);
        let mesh = h.to_mesh();
        assert!(mesh.tolerance() < 1e-9, "a 2 mm part's tolerance is under a nanometre: {}", mesh.tolerance());
    }

    // ---- face identity (DAE-11) ----

    fn solid_box() -> HalfEdgeMesh {
        let mut h = HalfEdgeMesh::default();
        let f = h.add_polygon(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]]).unwrap();
        h.push_pull(f, 2.0).unwrap();
        h
    }

    fn top_of(h: &HalfEdgeMesh) -> usize {
        (0..h.face_count()).find(|&f| h.face_vertices(f).iter().all(|&v| h.positions[v as usize][2] == 2.0)).expect("a top")
    }

    fn assert_distinct(h: &HalfEdgeMesh) {
        let mut ids = h.face_ids().to_vec();
        assert_eq!(ids.len(), h.face_count(), "one identity per face");
        assert!(!ids.contains(&0));
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), h.face_count(), "no two faces share one");
    }

    /// A rectangle drawn on the box's top, as a hole in the top and a face of its own filling it.
    fn with_square_on_top(h: &mut HalfEdgeMesh) -> usize {
        let pts = [[1.0, 1.0, 2.0], [3.0, 1.0, 2.0], [3.0, 3.0, 2.0], [1.0, 3.0, 2.0]];
        let mut made = None;
        for i in 0..4 {
            made = h.add_line(pts[i], pts[(i + 1) % 4]).unwrap().or(made);
        }
        made.expect("the loop closed")
    }

    #[test]
    fn identities_are_distinct_and_look_up_both_ways() {
        let h = solid_box();
        assert_distinct(&h);
        for f in 0..h.face_count() {
            assert_eq!(h.face_index(h.face_id(f)), Some(f));
        }
        assert_eq!(h.face_index(u64::MAX), None);
        let ids = [h.face_id(3), u64::MAX, h.face_id(0)];
        assert_eq!(h.face_indices(&ids), vec![Some(3), None, Some(0)]);
        // a copy of the mesh and the mesh it was made from agree
        let again = HalfEdgeMesh::from_mesh(&h.to_mesh()).unwrap();
        assert_eq!(again.face_ids(), h.face_ids());
    }

    #[test]
    fn a_mesh_without_identities_gets_new_ones_and_read_ones_are_not_given_out_again() {
        let a = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        let b = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        assert!(a.face_ids().iter().all(|id| !b.face_ids().contains(id)), "two models never share one");
        let mut m = cube();
        m.set_face_id(0, 5_000_000_000);
        let h = HalfEdgeMesh::from_mesh(&m).unwrap();
        assert_eq!(h.face_id(0), 5_000_000_000);
        let c = HalfEdgeMesh::from_mesh(&cube()).unwrap();
        assert!(c.face_ids().iter().all(|&id| id > 5_000_000_000), "numbers a read model holds are taken");
    }

    #[test]
    fn a_pushed_free_face_keeps_its_identity_on_the_far_side() {
        let mut h = HalfEdgeMesh::default();
        let f = h.add_polygon(&[[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]]).unwrap();
        let id = h.face_id(f);
        let far = h.push_pull(f, 1.0).unwrap();
        assert_distinct(&h);
        assert_eq!(h.face_id(far), id, "the face that moved is the same face");
        assert_eq!(h.face_count(), 6);
        assert_eq!(h.face_ids().iter().filter(|&&x| x == id).count(), 1, "the base it leaves is a new one");
        assert!(h.face_vertices(far).iter().all(|&v| h.positions[v as usize][2] == 1.0));
    }

    #[test]
    fn a_face_that_moves_with_its_walls_keeps_every_identity() {
        let mut h = solid_box();
        let before: Vec<(FaceId, usize)> = h.face_ids().iter().map(|&id| (id, 0)).collect();
        let top = top_of(&h);
        let far = h.push_pull(top, 1.0).unwrap();
        assert_distinct(&h);
        assert_eq!(h.face_count(), 6);
        let ids: Vec<FaceId> = before.iter().map(|b| b.0).collect();
        assert_eq!(h.face_id(far), ids[top]);
        let mut now = h.face_ids().to_vec();
        let mut was = ids;
        now.sort_unstable();
        was.sort_unstable();
        assert_eq!(now, was, "nothing was added or lost");
    }

    #[test]
    fn a_pocket_pushed_in_with_new_walls_keeps_the_other_faces_and_the_pushed_one() {
        let mut h = solid_box();
        let inner = with_square_on_top(&mut h);
        assert_distinct(&h);
        let before = h.face_ids().to_vec();
        let id = h.face_id(inner);
        let floor = h.push_pull(inner, -0.5).unwrap();
        assert_distinct(&h);
        assert_eq!(h.face_id(floor), id, "the pushed face is the pocket's floor");
        let kept = h.face_ids().iter().filter(|x| before.contains(x)).count();
        assert_eq!(kept, before.len(), "every face that was there still is, by identity");
        assert_eq!(h.face_count(), before.len() + 4, "four new walls");
    }

    #[test]
    fn collapsing_a_bump_back_into_its_opening_leaves_the_original_faces_with_their_identities() {
        let mut h = solid_box();
        let box_ids = h.face_ids().to_vec();
        let inner = with_square_on_top(&mut h);
        let up = h.push_pull(inner, 0.5).unwrap();
        assert_eq!(h.face_count(), 11);
        // back down flush: the bump's walls shrink to nothing and its top fills the opening
        h.push_pull(up, -0.5).unwrap();
        assert_distinct(&h);
        let mut now = h.face_ids().to_vec();
        let mut was = box_ids;
        now.sort_unstable();
        was.sort_unstable();
        assert_eq!(now, was, "the six faces of the box, each with its own identity");
    }

    #[test]
    fn erasing_a_face_keeps_the_others_and_moves_their_indices() {
        let mut h = solid_box();
        let ids = h.face_ids().to_vec();
        h.erase_face(1).unwrap();
        assert_eq!(h.face_ids(), &[ids[0], ids[2], ids[3], ids[4], ids[5]]);
        assert_eq!(h.face_index(ids[1]), None);
        assert_eq!(h.face_index(ids[5]), Some(4));
    }

    #[test]
    fn erasing_an_edge_between_coplanar_faces_keeps_the_first_face() {
        let mut h = HalfEdgeMesh::default();
        h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        h.add_line([0.0, 0.5, 0.0], [1.0, 0.5, 0.0]).unwrap();
        assert_eq!(h.face_count(), 2);
        let ids = h.face_ids().to_vec();
        let mid: Vec<[u32; 2]> =
            h.to_mesh().edges().into_iter().map(|(a, b)| [a, b]).filter(|e| e.iter().all(|&v| h.positions[v as usize][1] == 0.5)).collect();
        assert_eq!(h.erase_edges(&mid).unwrap(), 0);
        assert_eq!(h.face_ids(), &[ids[0]]);
    }

    #[test]
    fn splitting_a_face_gives_the_new_half_a_new_identity() {
        let mut h = HalfEdgeMesh::default();
        let f = h.add_polygon(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]).unwrap();
        let id = h.face_id(f);
        let g = h.split_face(f, 0, 2).unwrap();
        assert_eq!(h.face_id(f), id);
        assert_ne!(h.face_id(g), id);
        assert_distinct(&h);
    }

    #[test]
    fn repair_keeps_the_identities_of_the_faces_it_keeps() {
        let mut m = HalfEdgeMesh::from_mesh(&cube()).unwrap().to_mesh();
        let ids = m.face_ids.clone();
        m.faces.push(m.faces[0].clone()); // a duplicate, without an identity
        m.faces.push(vec![0, 1, 1]); // a degenerate one
        let (fixed, s) = crate::inspect::repair(&m, 1e-9);
        assert_eq!((s.removed_duplicate_faces, s.removed_degenerate_faces), (1, 1));
        assert_eq!(fixed.face_ids, ids);
        // a face dropped from the middle: the ones after it keep theirs
        let mut open = HalfEdgeMesh::from_mesh(&cube()).unwrap().to_mesh();
        let ids = open.face_ids.clone();
        open.faces.push(open.faces[2].clone());
        open.set_face_id(6, ids[2] + 1_000_000); // a duplicate with an identity of its own
        open.faces.remove(0);
        open.face_ids.remove(0);
        let (fixed, _) = crate::inspect::repair(&open, 1e-9);
        assert_eq!(fixed.face_ids[..4], ids[1..5]);
    }

    #[test]
    fn a_filleted_edge_keeps_the_identities_of_the_faces_round_it_and_adds_new_ones() {
        let h = solid_box();
        let m = h.to_mesh();
        let ids = m.face_ids.clone();
        let e = {
            let at = |p: [f64; 3]| m.positions.iter().position(|&q| q == p).unwrap() as u32;
            [at([4.0, 0.0, 0.0]), at([4.0, 0.0, 2.0])]
        };
        let out = crate::fillet::round_edges(&m, &[e], 0.5, crate::fillet::Round::Fillet { segments: 4 }).unwrap();
        let after = HalfEdgeMesh::from_mesh(&out).unwrap();
        assert_distinct(&after);
        assert_eq!(after.face_count(), 6 + 4);
        for (f, id) in ids.iter().enumerate() {
            assert_eq!(after.face_index(*id), Some(f), "face {f} is still that face");
        }
    }

    #[test]
    fn no_valid_solid_names_each_way_a_landing_fails() {
        // a push returns it for more than two faces at an edge, for faces landed on each other that cannot be taken apart, and
        // for a face stretched over itself (a block's foot pushed over another's); the status bar shows this text for each
        let why = TopologyError::NoValidSolid.to_string();
        assert!(why.contains("more than two faces would meet at an edge"), "{why}");
        assert!(why.contains("could not be taken apart"), "{why}");
        assert!(why.contains("stretched to overlap itself"), "{why}");
    }
}
