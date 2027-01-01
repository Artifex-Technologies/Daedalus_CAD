use crate::collapse::Welded;
use crate::halfedge::{KeptMesh, Part};
use crate::scene::{Context, Definition, Instance, InstanceId, Layer, Notes, Page, PageCamera, Piece, Scene, Section, Texture, Xform};
use crate::{HalfEdgeMesh, Mesh, Paint, TopologyError, VertexId};
use std::sync::Arc;

/// Merges coplanar faces of `m` in place, those for which `touched` holds (by face index) with their neighbours; returns
/// where `face` went (or `face` when nothing could be rebuilt).
fn merge_in_place(m: &mut HalfEdgeMesh, face: Option<usize>, touched: impl Fn(usize) -> bool) -> Option<usize> {
    let mesh = m.to_mesh();
    let flags: Vec<bool> = (0..mesh.faces.len()).map(touched).collect();
    let (merged, map) = crate::merge::merge_coplanar_touching(&mesh, mesh.tolerance(), &flags);
    match HalfEdgeMesh::from_mesh(&merged) {
        Ok(h) => {
            *m = h;
            face.map(|f| map.get(f).copied().unwrap_or(f))
        }
        // never expected; the push stays as it was rather than being undone
        Err(_) => face,
    }
}

/// Push/Pull of `face` by `distance`, then what it made merged with the faces in its plane (a box's top pulled again leaves no
/// seam round the sides): the one edit behind the commit and the preview. Only the pushed face and the faces the push made
/// (new identities) are merged, so a line drawn elsewhere stays. Made on the faces near the push alone
/// ([`HalfEdgeMesh::edit_near`]) unless it would cross a face on its way: what that does (refused, through the solid and out
/// the other side, landed on another solid) depends on the whole of the solids involved. Returns where the face pushed
/// went, None when it is gone (pushed flat onto a face with the same corners): then only what the push made is merged; the
/// corners the push welded onto others (see [`Welded`]); and the part it was made on, if it was.
fn pushed(m: &mut HalfEdgeMesh, face: usize, distance: f64) -> Result<(Option<usize>, Welded, Option<Part>), TopologyError> {
    match push_near(m, face, distance) {
        Some((f, welded, part)) => Ok((f, welded, Some(part))),
        None => pushed_whole(m, face, distance).map(|(f, welded)| (f, welded, None)),
    }
}

/// [`pushed`] on the faces near the push; None, and the mesh as it was, when it is not made there. The welds are by identity,
/// so they hold on the whole mesh as on the part, but for the identities the part gave corners that had none (`Part::gave`):
/// left out, as the whole mesh leaves out a corner with none.
pub(crate) fn push_near(m: &mut HalfEdgeMesh, face: usize, distance: f64) -> Option<(Option<usize>, Welded, Part)> {
    let region = m.push_region(face, distance)?;
    let ((f, mut welded), part) = m.edit_near(region, |p, part| {
        let f = part.of(face)?;
        if p.push_crosses(f, distance) {
            return None;
        }
        pushed_whole(p, f, distance).ok()
    })?;
    welded.retain(|&(x, y)| !part.gave(x) && !part.gave(y));
    Some((f.map(|f| part.placed(f)), welded, part))
}

/// [`pushed`] on the whole mesh.
pub(crate) fn pushed_whole(m: &mut HalfEdgeMesh, face: usize, distance: f64) -> Result<(Option<usize>, Welded), TopologyError> {
    let before: std::collections::HashSet<crate::FaceId> = m.face_ids().iter().copied().filter(|&id| id != 0).collect();
    let (f, welded) = m.push_pull_welding(face, distance)?;
    let ids: Vec<crate::FaceId> = (0..m.face_count()).map(|i| m.face_id(i)).collect();
    Ok((merge_in_place(m, f, |i| Some(i) == f || ids.get(i).is_none_or(|id| *id == 0 || !before.contains(id))), welded))
}

/// The openings the instances `ids` of the open context cut, taken away (they are being erased).
fn uncut_openings(m: &mut HalfEdgeMesh, s: &Scene, open: &[usize], ids: &[usize]) -> Result<(), TopologyError> {
    let Some(ctx) = s.ctx(open) else { return Ok(()) };
    if !ids.iter().filter_map(|&i| ctx.instances.get(i)).any(|inst| s.defs.get(inst.def).is_some_and(|d| d.cut)) {
        return Ok(());
    }
    let mut mesh = m.to_mesh();
    let outlines: Vec<Vec<[f64; 3]>> =
        ids.iter().filter_map(|&i| ctx.instances.get(i)).filter_map(|inst| crate::opening::footprint(s, open, inst, &mesh)).collect();
    for o in &outlines {
        crate::opening::uncut(&mut mesh, o);
    }
    *m = HalfEdgeMesh::from_mesh(&mesh)?;
    Ok(())
}

/// The Solid Tools (see [`Model::solid_tool`] for two solids, [`Model::solid_tool_all`] for a selection of several).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolidTool {
    OuterShell,
    Intersect,
    Union,
    Subtract,
    Trim,
    Split,
}

impl SolidTool {
    /// Whether the tool works on a selection of several solids at once, as SketchUp's do: Outer Shell, Union and Intersect
    /// do; Subtract, Trim and Split take two, one after the other.
    pub fn takes_many(self) -> bool {
        matches!(self, SolidTool::OuterShell | SolidTool::Union | SolidTool::Intersect)
    }

    /// Why the tool's result is empty, for its error: for Intersect the solids share nothing (`all`: over more than two,
    /// nothing all of them share); for the others nothing is left.
    fn empty_result(self, all: bool) -> &'static str {
        match (self, all) {
            (SolidTool::Intersect, false) => "the solids don't overlap",
            (SolidTool::Intersect, true) => "there's no space that all the solids share",
            _ => "nothing would be left",
        }
    }
}

/// Definition `def`'s size along its own axes (its geometry and what is placed in it), and its lowest corner.
fn def_box(scene: &Scene, def: usize) -> ([f64; 3], [f64; 3]) {
    // its own content, not a copy of it: a copy's Copies would count, and placing those asks for this size
    let mut m = Mesh::new();
    scene.flatten_contents(def, &mut m);
    match m.bounds() {
        Some((lo, hi)) => ([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]], lo),
        None => ([0.0; 3], [0.0; 3]),
    }
}

/// The built-in attributes of a copy where it is now (lower-case names): X, Y, Z, LenX, LenY, LenZ, RotZ.
fn placed(scene: &Scene, inst: &Instance) -> std::collections::HashMap<String, f64> {
    let (size, _) = def_box(scene, inst.def);
    let m = &inst.xf.0;
    let col = |c: usize| [m[0][c], m[1][c], m[2][c]];
    let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let o = inst.xf.origin();
    [
        ("x", o[0]),
        ("y", o[1]),
        ("z", o[2]),
        ("lenx", size[0] * len(col(0))),
        ("leny", size[1] * len(col(1))),
        ("lenz", size[2] * len(col(2))),
        ("rotz", col(0)[1].atan2(col(0)[0]).to_degrees()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// The placement attributes X, Y, Z, LenX, LenY, LenZ, RotZ worked out (`v`) made into a copy's transform: what they set
/// replaces where it is (`inst`) and how big; what they leave alone stays. `size` is its definition's size.
fn dynamic_xf(
    size: [f64; 3],
    attrs: &[crate::dynamic::Attribute],
    inst: &Instance,
    given: &std::collections::HashMap<String, f64>,
    v: &std::collections::HashMap<String, crate::dynamic::Value>,
) -> Xform {
    let sets = |n: &str| attrs.iter().any(|a| a.name.eq_ignore_ascii_case(n));
    let num = |n: &str| v.get(n).map(|x| x.num()).unwrap_or_else(|| given.get(n).copied().unwrap_or(0.0));
    let m = &inst.xf.0;
    let col = |c: usize| [m[0][c], m[1][c], m[2][c]];
    let len = |a: [f64; 3]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    // its axes as they are, turned about the blue axis until the red one points to RotZ when that is set: a flip (a mirrored
    // copy) or a tilt stays as it was
    let own: [[f64; 3]; 3] = std::array::from_fn(|c| {
        let a = col(c);
        let l = len(a).max(1e-12);
        a.map(|x| x / l)
    });
    // which way it faces now: its red axis's heading, or when red points straight up or down, its green axis's a quarter
    // turn back (forward for a flip). A turn about blue keeps which of the two it is, so a recompute turns it no further.
    let flat = |a: [f64; 3]| a[0].hypot(a[1]);
    let heading = if flat(own[0]) > 1e-6 {
        Some(own[0][1].atan2(own[0][0]))
    } else if flat(own[1]) > 1e-6 {
        let quarter = if inst.xf.det() < 0.0 { -std::f64::consts::FRAC_PI_2 } else { std::f64::consts::FRAC_PI_2 };
        Some(own[1][1].atan2(own[1][0]) - quarter)
    } else {
        None
    };
    let axes = match heading {
        Some(now) if sets("rotz") => {
            let (s, c) = (num("rotz").to_radians() - now).sin_cos();
            own.map(|a| [a[0] * c - a[1] * s, a[0] * s + a[1] * c, a[2]])
        }
        _ => own,
    };
    // its scale along each axis: from LenX/LenY/LenZ when set (a size of nothing stays at 1), else as it is
    let scale: [f64; 3] = std::array::from_fn(|c| {
        let name = ["lenx", "leny", "lenz"][c];
        if sets(name) && size[c] > 1e-12 {
            (num(name) / size[c]).max(1e-9)
        } else {
            len(col(c))
        }
    });
    let o = [num("x"), num("y"), num("z")];
    let mut xf = [[0.0; 4]; 3];
    for r in 0..3 {
        for c in 0..3 {
            xf[r][c] = axes[c][r] * scale[c];
        }
        xf[r][3] = o[r];
    }
    Xform(xf)
}

/// A copy's built-ins where it is, with the values of the component it sits in under `parent!<name>` (for `Parent!LenX` in
/// a formula) and COPY = `copy` (0: the copy itself; 1, 2, ...: the copies its Copies attribute adds).
fn given_for(
    scene: &Scene,
    inst: &Instance,
    parent: &std::collections::HashMap<String, f64>,
    copy: usize,
) -> std::collections::HashMap<String, f64> {
    let mut given = placed(scene, inst);
    for (k, v) in parent {
        given.insert(format!("parent!{k}"), *v);
    }
    given.insert("copy".into(), copy as f64);
    given
}

/// How a copy is drawn, from its Dynamic Component attributes (SketchUp's names): not at all when Hidden is true; the copy
/// itself and, with Copies = n, n more placed by the same formulas with COPY = 1 .. n; Material (a colour name, `#rrggbb` or
/// `r,g,b`) on every face left unpainted. A formula that goes wrong draws the copy as it is.
pub(crate) struct DcView {
    pub xfs: Vec<Xform>,
    pub paint: Option<Paint>,
    /// Its own values (built-ins and number attributes, lower-case), for the components inside it (`Parent!`).
    pub values: std::collections::HashMap<String, f64>,
}

pub(crate) fn dc_view(scene: &Scene, inst: &Instance, parent: &std::collections::HashMap<String, f64>) -> Option<DcView> {
    use crate::dynamic::{evaluate, Value};
    let plain = || DcView { xfs: vec![inst.xf], paint: None, values: std::collections::HashMap::new() };
    let Some(d) = scene.defs.get(inst.def) else { return Some(plain()) };
    if d.attributes.is_empty() {
        return Some(plain());
    }
    let attrs = &d.attributes;
    let given = given_for(scene, inst, parent, 0);
    let Ok(v) = evaluate(attrs, &given) else { return Some(plain()) };
    let truthy = |n: &str| match v.get(n) {
        Some(Value::Num(x)) => *x != 0.0,
        Some(Value::Text(t)) => matches!(t.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1"),
        None => false,
    };
    if truthy("hidden") {
        return None;
    }
    let paint = v.get("material").and_then(|m| crate::dynamic::parse_color(&m.text())).map(|rgb| Paint { rgb, texture: None });
    let copies = v.get("copies").map(|c| c.num().round().clamp(0.0, crate::dynamic::MAX_COPIES as f64) as usize).unwrap_or(0);
    let mut xfs = vec![inst.xf];
    if copies > 0 {
        let (size, _) = def_box(scene, inst.def);
        for k in 1..=copies {
            let g = given_for(scene, inst, parent, k);
            if let Ok(vk) = evaluate(attrs, &g) {
                xfs.push(dynamic_xf(size, attrs, inst, &g, &vk));
            }
        }
    }
    let mut values: std::collections::HashMap<String, f64> = given.into_iter().filter(|(k, _)| !k.starts_with("parent!")).collect();
    for (k, x) in &v {
        if let Value::Num(n) = x {
            values.insert(k.clone(), *n);
        }
    }
    Some(DcView { xfs, paint, values })
}

/// The values of the component whose inside is open at `open` (none at the top level), for `Parent!` in its copies' formulas.
fn owner_values(scene: &Scene, open: &[usize]) -> std::collections::HashMap<String, f64> {
    let mut vals = std::collections::HashMap::new();
    let mut c = &scene.root;
    for &step in open {
        let Some(inst) = c.instances.get(step) else { break };
        vals = dc_view(scene, inst, &vals).map(|v| v.values).unwrap_or_default();
        c = &scene.defs[inst.def].ctx;
    }
    vals
}

/// Every copy of `def` in the context at `open` placed and sized by its attributes: the built-ins it sets (X, Y, Z, LenX,
/// LenY, LenZ, RotZ) replace where it is and how big; the rest stay as they were.
/// The name for a copy of component `name` made its own: `Door#2` (one more than the highest number on that name), `Door#3`
/// from `Door#2`.
fn copy_name(scene: &Scene, name: &str) -> String {
    let stem = match name.rsplit_once('#') {
        Some((s, n)) if !s.is_empty() && n.parse::<u32>().is_ok() => s,
        _ => name,
    };
    let n = scene.defs.iter().filter_map(|d| d.name.strip_prefix(stem)?.strip_prefix('#')?.parse::<u32>().ok()).max().unwrap_or(1);
    format!("{stem}#{}", n + 1)
}

fn apply_dynamic(scene: &mut Scene, open: &[usize], def: usize) -> Result<(), String> {
    let (size, _) = def_box(scene, def);
    let attrs = scene.defs[def].attributes.clone();
    let parent = owner_values(scene, open);
    let copies: Vec<usize> =
        scene.ctx(open).map(|c| (0..c.instances.len()).filter(|&i| c.instances[i].def == def).collect()).unwrap_or_default();
    for i in copies {
        let inst = scene.ctx(open).expect("there").instances[i];
        let given = given_for(scene, &inst, &parent, 0);
        let v = crate::dynamic::evaluate(&attrs, &given)?;
        let xf = dynamic_xf(size, &attrs, &inst, &given, &v);
        scene.ctx_mut(open).expect("there").instances[i].xf = xf;
    }
    Ok(())
}

/// The editable document: the geometry being edited, the rest of the scene (groups, components, notes), and an undo/redo
/// history.
///
/// Every edit is one atomic history step; a failed edit leaves the model untouched. A step keeps the model as it was in
/// parts shared with the step before it (see [`Snapshot`]), so it costs what the edit changed.
///
/// While a group or component is open for editing, [`Model::mesh`] is its inside, in model coordinates (placed where the
/// instance stands), so every tool works on it the same way; it goes back into the definition when it is closed.
#[derive(Debug, Clone, Default)]
pub struct Model {
    mesh: HalfEdgeMesh,
    /// Everything else. The open context's own mesh in here is stale while it is open: `mesh` holds it.
    scene: Scene,
    /// The instances opened, from the top (see `Scene::ctx`).
    open: Vec<usize>,
    /// The steps to undo and to redo: the model at the step's far end (before it to undo, after it to redo), that end's
    /// state, whether the step only switched layers on or off, and the edges it left known by other ends.
    undo: Vec<(Snapshot, u64, bool, Renamed)>,
    redo: Vec<(Snapshot, u64, bool, Renamed)>,
    /// The edges the last change (an edit, undo or redo) left known by other ends, while it is the last (its revision), and
    /// whether it was an undo (see [`Model::edges_after`]).
    renamed: (u64, Renamed, bool),
    /// The latest snapshot taken: the next one shares what has not changed since with it (see [`Snapshot`]).
    base: Option<Snapshot>,
    /// Which state the mesh is in: a new number for every edit, carried along by undo and redo, so "unchanged since saving"
    /// is a comparison with the number at the save (undoing back to it counts as unchanged).
    state: u64,
    next_state: u64,
    /// See [`Model::revision`], and the stamp it had when the scene last changed (edits of the geometry being edited
    /// alone leave that one: see [`Model::parts_revision`]).
    revision: u64,
    scene_revision: u64,
    /// The layer new geometry, groups and components are put on (see [`Model::current_layer`]).
    current_layer: u16,
    /// What the last step coloured and the state it left: a colour picked again for it before anything else is done joins
    /// that step (see [`Model::set_layer_color`] and [`Model::set_instance_color`]).
    color_run: Option<(ColorRun, u64)>,
}

/// What colours picked one after another are for (see `Model::color_step`): a layer, or a group or component by its
/// identity (its number is in the context open, and opening another changes nothing that marks a step).
#[derive(Debug, Clone, Copy, PartialEq)]
enum ColorRun {
    Layer(usize),
    Instance(InstanceId),
}

/// Stamps for [`Model::revision`]: one count for all models, so no stamp is ever given out twice.
static REVISIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn fresh_revision() -> u64 {
    REVISIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// One undo step: the model as it was, kept in parts. A part an edit did not change is the very one the step before holds
/// (an `Arc`, found by comparing with it), so a step costs what the edit changed: a group moved or a note added copies no
/// mesh, an edit of the loose geometry copies no group's. The geometry being edited is kept in chunks shared the same way
/// ([`KeptMesh`]), so an edit of a few faces of a big group copies the chunks holding them.
#[derive(Debug, Clone)]
struct Snapshot {
    /// The geometry being edited.
    mesh: Arc<KeptMesh>,
    /// The scene, a part each (the open context's own mesh in `root_mesh` or a definition is stale while it is open).
    root_mesh: Arc<Mesh>,
    root_instances: Arc<Vec<Instance>>,
    defs: Vec<Arc<Definition>>,
    notes: Arc<Notes>,
    textures: Arc<Vec<Texture>>,
    layers: Arc<Vec<Layer>>,
    pages: Arc<Vec<Page>>,
    open: Vec<usize>,
}

/// The edges and loose lines a step left known by other ends' identities (a corner of theirs took another's: see
/// [`Model::mirror`] and [`Model::push_pull`]), each as it was known before the step and after it. An edge in two places
/// after it (a flipped face's
/// edge shared with a face that stays: flipped, and left behind) has a pair for each, the flipped one first even when that
/// one is known by the same ends; an edge known by the same ends and nothing else has none.
type Renamed = Arc<[([VertexId; 2], [VertexId; 2])]>;

/// Drops from `steps` (the undo or the redo list, its last next to the model as it is, which has `layers` and is open at
/// `open`) each step that only switched layers and now leaves them as the step nearer the model has them (as after
/// `show_page` gave the history its layers): undoing or redoing it would change nothing.
fn drop_empty_switches(steps: &mut Vec<(Snapshot, u64, bool, Renamed)>, layers: &[Layer], open: &[usize]) {
    let mut keep = vec![true; steps.len()];
    let mut nearer = (layers, open);
    for k in (0..steps.len()).rev() {
        let (snap, _, switch, _) = &steps[k];
        if *switch && snap.layers[..] == *nearer.0 && snap.open == nearer.1 {
            keep[k] = false;
        } else {
            nearer = (&snap.layers, &snap.open);
        }
    }
    let mut keep = keep.into_iter();
    steps.retain(|_| keep.next().unwrap_or(true));
}

/// Layer `i` of `from` among `to`, the layers one step of the history away: at the same place when both have as many (a
/// step that renames, switches or colours a layer leaves every layer in its place), else the one of the same name (a step
/// that adds or deletes a layer leaves the names; no two layers share one).
fn layer_across(from: &[Layer], to: &[Layer], i: usize) -> Option<usize> {
    if from.len() == to.len() {
        (i < to.len()).then_some(i)
    } else {
        let name = &from.get(i)?.name;
        to.iter().position(|l| l.name == *name)
    }
}

/// The edges Mirror in place left known by other ends (see [`Renamed`]): each edge of what was flipped (`flipped`: its mesh,
/// the identities its corners had, and their numbers in `m` now) and of what stays (`stayed`: its edges, whose corners keep
/// their numbers in `m`, and the identities they had), as it was known before and is now. The flipped come first: an edge
/// both have (a flipped face's, shared with a face that stays) goes with its face.
fn renamed_by_mirror(m: &HalfEdgeMesh, flipped: (&Mesh, &[VertexId], &[u32]), stayed: (&[(u32, u32)], &[VertexId])) -> Renamed {
    let ((mesh, was, went), (edges, was_stayed)) = (flipped, stayed);
    let key = |x: VertexId, y: VertexId| [x.min(y), x.max(y)];
    let pairs = mesh
        .all_edges()
        .into_iter()
        .map(|(a, b)| (key(was[a as usize], was[b as usize]), m.edge_id([went[a as usize], went[b as usize]])))
        .chain(edges.iter().map(|&(a, b)| (key(was_stayed[a as usize], was_stayed[b as usize]), m.edge_id([a, b]))));
    // an edge with a corner that had no identity was known by none
    let mut seen = std::collections::HashSet::new();
    let mut pairs: Vec<_> = pairs.filter(|&(was, now)| !was.contains(&0) && seen.insert((was, now))).collect();
    let moved: std::collections::HashSet<[VertexId; 2]> = pairs.iter().filter(|(was, now)| was != now).map(|&(was, _)| was).collect();
    pairs.retain(|(was, now)| was != now || moved.contains(was));
    pairs.into()
}

/// The edges a step that welded corners onto others (`welded`, see [`Welded`]) left known by other ends (see [`Renamed`]):
/// each edge of `was` (the geometry before it, as the step keeps it) ending at a corner welded, as it was known before and is
/// now. An edge whose two ends became one is gone and has none. The edges at those corners are read from the step's lists
/// where its chunks keep them ([`KeptMesh::edges_at`]): the mesh is not made again.
fn renamed_by_welds(was: &KeptMesh, welded: &[(VertexId, VertexId)]) -> Renamed {
    if welded.is_empty() {
        return Renamed::default();
    }
    let to: std::collections::HashMap<VertexId, VertexId> = welded.iter().copied().collect();
    let mut from: Vec<VertexId> = to.keys().copied().collect();
    from.sort_unstable();
    let to = |x: VertexId| to.get(&x).copied().unwrap_or(x);
    // an edge with a corner that had no identity was known by none
    let edges = was.edges_at(&from).into_iter().filter(|ids| !ids.contains(&0));
    edges
        .filter_map(|ids| {
            let [x, y] = ids.map(to);
            let now = [x.min(y), x.max(y)];
            (x != y && now != ids).then_some((ids, now))
        })
        .collect()
}

/// `now` as an `Arc`: the one `old` holds when it is equal (nothing to copy), else a copy.
fn shared<T: Clone + PartialEq>(now: &T, old: Option<&Arc<T>>) -> Arc<T> {
    match old {
        Some(a) if **a == *now => a.clone(),
        _ => Arc::new(now.clone()),
    }
}

/// Puts what `from` holds into `live`, copying only when they differ.
fn put<T: Clone + PartialEq>(live: &mut T, from: &Arc<T>) {
    if *live != **from {
        *live = (**from).clone();
    }
}

/// Why a group operation could not be done.
fn nothing() -> TopologyError {
    TopologyError::FaceOutOfRange(usize::MAX)
}

/// Paint Bucket on faces: `faces` of `m` painted `color` (None: the default material), in place.
fn paint_faces(m: &mut HalfEdgeMesh, faces: &[usize], color: Option<Paint>) -> Result<(), TopologyError> {
    if let Some(&f) = faces.iter().find(|&&f| f >= m.face_count()) {
        return Err(TopologyError::FaceOutOfRange(f));
    }
    for &f in faces {
        m.set_color(f, color);
    }
    Ok(())
}

impl Model {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_mesh(mesh: HalfEdgeMesh) -> Self {
        let revision = fresh_revision();
        Model { mesh, revision, scene_revision: revision, ..Default::default() }
    }

    /// A whole scene (an opened file): its top level must be editable.
    pub fn from_scene(mut scene: Scene) -> Result<Self, TopologyError> {
        scene.sync_layers();
        scene.identify();
        let mesh = HalfEdgeMesh::from_mesh(&scene.root.mesh)?;
        scene.root.mesh = Mesh::new();
        let revision = fresh_revision();
        Ok(Model { mesh, scene, revision, scene_revision: revision, ..Default::default() })
    }

    /// A stamp that changes whenever anything here may have changed: an edit (even one that failed), undo, redo, opening
    /// or closing a group. Unlike [`Model::state`] it never comes back, so what is worked out from the model and kept is up
    /// to date while the stamp it was made at is still this one. A new, empty model has 0; a copy keeps its model's stamp
    /// until either changes; no other model ever has it.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// As [`Model::revision`], for [`Model::parts`] (and [`Model::with_part_pieces`]): at the top level an edit of the
    /// loose geometry alone leaves it, as no part is made of that geometry there. Inside an open group every change counts
    /// (copies of a component outside it show the geometry being edited).
    pub fn parts_revision(&self) -> u64 {
        if self.open.is_empty() {
            self.scene_revision
        } else {
            self.revision
        }
    }

    /// The geometry being edited: the top level, or the inside of the open group or component (in model coordinates).
    pub fn mesh(&self) -> &HalfEdgeMesh {
        &self.mesh
    }

    /// The scene as it is now, with the open context's geometry in its place: what a save writes.
    pub fn document(&self) -> Scene {
        let mut s = self.scene.clone();
        let back = self.scene.world(&self.open).inverse().unwrap_or(Xform::IDENTITY);
        let local = if self.open.is_empty() { self.mesh.to_mesh() } else { self.mesh.to_mesh().transformed(&back) };
        if let Some(c) = s.ctx_mut(&self.open) {
            c.mesh = local;
        }
        s
    }

    /// Everything as one mesh in model coordinates (export, solid inspector).
    pub fn flatten(&self) -> Mesh {
        self.document().flatten()
    }

    /// The open context's instances, placed in the model (by index), and what lies outside the open context (empty at the
    /// top level). For drawing and picking.
    pub fn parts(&self) -> (Vec<(usize, Mesh)>, Mesh) {
        self.document().parts(&self.open)
    }

    /// [`Model::parts`] piece by piece ([`Scene::part_pieces`] of the [`Model::document`]), handed to `f`, without copying
    /// the scene.
    pub fn with_part_pieces<R>(&mut self, f: impl for<'s> FnOnce(Vec<(usize, Vec<Piece<'s>>)>, Vec<Piece<'s>>) -> R) -> R {
        self.with_live_scene(|s, open| {
            let (inside, outside) = s.part_pieces(open);
            f(inside, outside)
        })
    }

    /// Runs `f` on the scene and the open path without copying the scene: while `f` runs, the open context's geometry stands
    /// in its definition as a save would write it (copies of an open component elsewhere show what is being edited).
    fn with_live_scene<R>(&mut self, f: impl FnOnce(&Scene, &[usize]) -> R) -> R {
        // at the top level nothing `f` reads is made of the loose geometry being edited
        let live = if self.open.is_empty() {
            None
        } else {
            let back = self.scene.world(&self.open).inverse().unwrap_or(Xform::IDENTITY);
            let local = self.mesh.to_mesh().transformed(&back);
            self.scene.ctx_mut(&self.open).map(|c| std::mem::replace(&mut c.mesh, local))
        };
        let r = f(&self.scene, &self.open);
        if let (Some(stale), Some(c)) = (live, self.scene.ctx_mut(&self.open)) {
            c.mesh = stale;
        }
        r
    }

    pub fn notes(&self) -> &Notes {
        &self.scene.notes
    }

    /// How deep groups are open (0: the top level).
    pub fn open_depth(&self) -> usize {
        self.open.len()
    }

    /// The open context's instances (their transforms are in the open context's coordinates).
    pub fn instances(&self) -> &[Instance] {
        self.scene.ctx(&self.open).map_or(&[], |c| &c.instances)
    }

    /// Instance `i` of the open context as placed in the model.
    pub fn instance_world(&self, i: usize) -> Option<Xform> {
        let inst = self.instances().get(i)?;
        Some(self.scene.world(&self.open).after(&inst.xf))
    }

    pub fn definition(&self, def: usize) -> Option<&Definition> {
        self.scene.defs.get(def)
    }

    /// The names of the definitions opened, from the top ("Group#1 > Component#2").
    /// The groups and components open for editing, as instance numbers from the top.
    pub fn open_path(&self) -> &[usize] {
        &self.open
    }

    /// The Outliner: every group and component placed, depth first from the top: (depth, name, component, path of instance
    /// numbers from the top level down to it).
    pub fn outline(&self) -> Vec<(usize, String, bool, Vec<usize>)> {
        fn walk(
            scene: &Scene,
            ctx: &crate::scene::Context,
            path: &mut Vec<usize>,
            out: &mut Vec<(usize, String, bool, Vec<usize>)>,
            depth: usize,
        ) {
            for (i, inst) in ctx.instances.iter().enumerate() {
                let Some(d) = scene.defs.get(inst.def) else { continue };
                path.push(i);
                out.push((depth, d.name.clone(), d.component, path.clone()));
                if depth < 32 {
                    walk(scene, &d.ctx, path, out, depth + 1);
                }
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.scene, &self.scene.root, &mut Vec::new(), &mut out, 0);
        out
    }

    pub fn open_names(&self) -> Vec<String> {
        (1..=self.open.len())
            .filter_map(|k| {
                let parent = self.scene.ctx(&self.open[..k - 1])?;
                Some(self.scene.defs.get(parent.instances.get(self.open[k - 1])?.def)?.name.clone())
            })
            .collect()
    }

    /// The state the model is in now (see the field). Keep it at a save; the model is unchanged while this equals it.
    pub fn state(&self) -> u64 {
        self.state
    }

    /// The model as it is now, sharing with the latest snapshot what is the same.
    fn snapshot(&mut self) -> Snapshot {
        let b = self.base.as_ref();
        let sc = &self.scene;
        let kept = KeptMesh::keep(&self.mesh, b.map(|b| &*b.mesh));
        let snap = Snapshot {
            mesh: match b {
                Some(b) if kept.same(&b.mesh) => b.mesh.clone(),
                _ => Arc::new(kept),
            },
            root_mesh: shared(&sc.root.mesh, b.map(|b| &b.root_mesh)),
            root_instances: shared(&sc.root.instances, b.map(|b| &b.root_instances)),
            defs: sc.defs.iter().enumerate().map(|(i, d)| shared(d, b.and_then(|b| b.defs.get(i)))).collect(),
            notes: shared(&sc.notes, b.map(|b| &b.notes)),
            textures: shared(&sc.textures, b.map(|b| &b.textures)),
            layers: shared(&sc.layers, b.map(|b| &b.layers)),
            pages: shared(&sc.pages, b.map(|b| &b.pages)),
            open: self.open.clone(),
        };
        self.base = Some(snap.clone());
        snap
    }

    /// Puts the model back as `s` has it; only what differs is copied.
    fn restore(&mut self, s: &Snapshot) {
        // the current layer is not part of the history: it stays the layer it is, wherever undo puts it (a snapshot restored
        // is one step away)
        let layers = self.scene.layers.clone();
        s.mesh.put(&mut self.mesh);
        let sc = &mut self.scene;
        put(&mut sc.root.mesh, &s.root_mesh);
        put(&mut sc.root.instances, &s.root_instances);
        sc.defs.truncate(s.defs.len());
        for (i, d) in s.defs.iter().enumerate() {
            match sc.defs.get_mut(i) {
                Some(live) => put(live, d),
                None => sc.defs.push((**d).clone()),
            }
        }
        put(&mut sc.notes, &s.notes);
        put(&mut sc.textures, &s.textures);
        put(&mut sc.layers, &s.layers);
        put(&mut sc.pages, &s.pages);
        self.current_layer = layer_across(&layers, &sc.layers, self.current_layer as usize).map_or(0, |i| i as u16);
        self.open = s.open.clone();
        // a step's layers may have been switched since by going to a scene (see `show_page`): every mesh is told again
        sc.sync_layers();
        self.mesh.layers_off = sc.layers_off();
        self.leave_off();
        self.revision = fresh_revision();
        self.scene_revision = self.revision;
    }

    /// Closes the open groups and components while one of them is on a layer that is off: what is inside it is not shown,
    /// so it is not edited either (see [`Model::open`]).
    fn leave_off(&mut self) {
        while self.scene.path_off(&self.open) && self.close() {}
    }

    fn edit<R>(&mut self, f: impl FnOnce(&mut HalfEdgeMesh) -> Result<R, TopologyError>) -> Result<R, TopologyError> {
        self.edit_with(false, true, |m, _, _| f(m))
    }

    /// An edit of the geometry being edited that may be made on a part of it: `f` also returns the part it was made on, if it
    /// was ([`HalfEdgeMesh::edit_near`]), and nothing else changed, so what it made is found there.
    fn edit_on_part<R>(
        &mut self,
        f: impl FnOnce(&mut HalfEdgeMesh) -> Result<(R, Option<Part>), TopologyError>,
    ) -> Result<R, TopologyError> {
        self.edit_parts(false, true, |m, _, _| f(m))
    }

    /// An edit that may change the scene too (groups, notes): one undo step, undone whole when it fails.
    fn edit_scene<R>(
        &mut self,
        f: impl FnOnce(&mut HalfEdgeMesh, &mut Scene, &[usize]) -> Result<R, TopologyError>,
    ) -> Result<R, TopologyError> {
        self.edit_with(true, true, f)
    }

    /// An edit as one undo step; `scene`: `f` may change the scene (else it only gets to see the geometry being edited);
    /// `makes`: what `f` adds is made by it (else it only moves what is already in the model, as Explode and Mirror in place
    /// do, and nothing goes on the current layer; see [`Model::settle_layers`]).
    fn edit_with<R>(
        &mut self,
        scene: bool,
        makes: bool,
        f: impl FnOnce(&mut HalfEdgeMesh, &mut Scene, &[usize]) -> Result<R, TopologyError>,
    ) -> Result<R, TopologyError> {
        self.edit_parts(scene, makes, |m, s, open| f(m, s, open).map(|r| (r, None)))
    }

    /// [`Model::edit_with`] for an edit that also returns the part of the geometry it was made on, when all of it was made on
    /// one (see [`Model::edit_on_part`]).
    fn edit_parts<R>(
        &mut self,
        scene: bool,
        makes: bool,
        f: impl FnOnce(&mut HalfEdgeMesh, &mut Scene, &[usize]) -> Result<(R, Option<Part>), TopologyError>,
    ) -> Result<R, TopologyError> {
        let before = self.snapshot();
        let open = self.open.clone();
        let scene_before = self.scene_revision;
        let done = f(&mut self.mesh, &mut self.scene, &open);
        self.revision = fresh_revision();
        if scene {
            self.scene_revision = self.revision;
        }
        match done {
            Ok((r, part)) => {
                if scene {
                    // what the edit made (a group, a Solid Tool's result) gets its identities
                    self.scene.identify();
                }
                self.settle_layers(&before, makes, part.as_ref());
                self.leave_off();
                self.undo.push((before, self.state, false, Renamed::default()));
                self.redo.clear();
                self.next_state += 1;
                self.state = self.next_state;
                Ok(r)
            }
            Err(e) => {
                self.restore(&before);
                // nothing was kept of the failed step: the latest snapshot is the one on top again
                self.base = self.undo.last().map(|(s, ..)| s.clone());
                if !scene {
                    // `f` never saw the scene, and what was put back is a copy of it
                    self.scene_revision = scene_before;
                }
                Err(e)
            }
        }
    }

    /// After an edit: what it made (`makes`; an edit that only moves what is there makes nothing) is put on the current
    /// layer, and every mesh is told which layers are off. What it made is found by identity in the context open (faces by
    /// theirs, edges and loose lines by their ends', groups by theirs): what was there before the edit is not new, however its
    /// number moved, and nor is a piece of an edge or line the edit cut, nor a piece of a face the edit cut along edges that
    /// were there (see [`crate::settle::made`]). A new thing the edit already put on a layer (the half of a face split by a
    /// line, on its face's layer) stays there. When the edit was made on a part of the geometry (`part`), what it made is
    /// found there; else on the whole geometry, unless the chunks that changed show it made nothing
    /// ([`KeptMesh::may_have_made`]).
    fn settle_layers(&mut self, before: &Snapshot, makes: bool, part: Option<&Part>) {
        let cur = self.current_layer();
        if makes && cur != 0 && self.open == before.open {
            let tol = crate::mesh::tolerance_within(crate::mesh::bounds_of(self.mesh.positions.iter())) * 10.0;
            let (faces, edges) = match part {
                Some(part) => part.made_on_layer0(tol),
                None if before.mesh.may_have_made(&self.mesh) => {
                    let was = before.mesh.mesh().to_mesh();
                    crate::settle::made(&was, &self.mesh.to_mesh(), crate::settle::Outside::default(), tol)
                }
                None => (Vec::new(), Vec::new()),
            };
            for f in faces {
                crate::mesh::set_face_layer(&mut self.mesh.face_layers, f, cur);
            }
            for [a, b] in edges {
                crate::mesh::set_edge_layer_in(&mut self.mesh.edge_layers, a, b, cur);
            }
            // groups and components: the new ones still on Layer0 (what the edit made got its identity after it, see
            // `Scene::identify`)
            let mut ctx = Some(&before.root_instances[..]);
            for &i in &before.open {
                ctx = ctx.and_then(|c| before.defs.get(c.get(i)?.def)).map(|d| &d.ctx.instances[..]);
            }
            let placed: std::collections::HashSet<InstanceId> = ctx.unwrap_or_default().iter().map(|i| i.id).collect();
            if let Some(c) = self.scene.ctx_mut(&self.open) {
                for i in c.instances.iter_mut().filter(|i| !placed.contains(&i.id) && i.layer == 0) {
                    i.layer = cur;
                }
            }
        }
        self.scene.sync_layers();
        self.mesh.layers_off = self.scene.layers_off();
    }

    /// Changes the notes (a guide placed, a dimension deleted ...), as one undo step.
    pub fn edit_notes(&mut self, f: impl FnOnce(&mut Notes)) {
        let _ = self.edit_scene(|_, s, _| {
            f(&mut s.notes);
            Ok(())
        });
    }

    /// The section planes placed in the open context (the model's own at the top level, else the open group's or
    /// component's, see [`Scene::sections`]), in the model's coordinates.
    pub fn sections(&self) -> Vec<Section> {
        let w = self.scene.world(&self.open);
        self.scene.sections(&self.open).iter().map(|s| s.placed(&w)).collect()
    }

    /// Changes the open context's section planes, handed to `f` in the model's coordinates (see [`Model::sections`]), as one
    /// undo step; a plane `f` leaves where it was keeps its own coordinates to the bit. No step when nothing changed.
    pub fn edit_sections(&mut self, f: impl FnOnce(&mut Vec<Section>)) {
        let before = self.sections();
        let mut after = before.clone();
        f(&mut after);
        if after == before {
            return;
        }
        let _ = self.edit_scene(|_, s, open| {
            let back = s.world(open).inverse().ok_or(TopologyError::DegenerateNormal)?;
            let own = s.sections(open).to_vec();
            let kept = |a: &Section| before.iter().position(|b| b.point == a.point && b.normal == a.normal).map(|j| own[j]);
            let list: Vec<Section> =
                after.iter().map(|a| kept(a).map_or_else(|| a.placed(&back), |o| Section { active: a.active, ..o })).collect();
            *s.sections_mut(open).ok_or_else(nothing)? = list;
            Ok(())
        });
    }

    /// The section plane cutting the open context's own geometry: the cutting one of the nearest group or component it
    /// lies in (see [`Scene::cut_around`]), in the model's coordinates.
    pub fn cut_around(&self) -> Option<Section> {
        self.scene.cut_around(&self.open)
    }

    /// Create Group from Slice: the lines where the open context's section plane `i` crosses what it holds (its own
    /// geometry and its groups and components, what is shown of them), as a new group of loose lines in it. One undo
    /// step; returns the new instance's index.
    pub fn group_from_slice(&mut self, i: usize) -> Result<usize, TopologyError> {
        let plane = *self.sections().get(i).ok_or_else(nothing)?;
        let w = self.scene.world(&self.open);
        let mut held = self.mesh.to_mesh().without_hidden();
        for inst in self.instances() {
            self.scene.flatten_instance(inst, &w, &mut held);
        }
        // the pieces' ends meet to the bit (see `section::cut_lines`), so each corner is made once
        let mut slice = Mesh::new();
        let mut corners: std::collections::HashMap<[u64; 3], u32> = std::collections::HashMap::new();
        for (a, b) in crate::section::cut_lines(&held, 0..held.faces.len(), plane.point, plane.normal) {
            let [a, b] = [a, b].map(|p| *corners.entry(p.map(f64::to_bits)).or_insert_with(|| slice.add_vertex(p)));
            slice.lines.push([a, b]);
        }
        self.place_group(&slice, false)
    }

    /// Make Group / Make Component: `faces` of the open context, and its `instances`, become one new instance of a new
    /// definition, whose origin is the lowest corner of what went in. Returns the new instance's index.
    pub fn make_group(&mut self, faces: &[usize], instances: &[usize], component: bool) -> Result<usize, TopologyError> {
        self.edit_scene(|m, s, open| {
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let mesh = m.to_mesh();
            if let Some(&bad) = faces.iter().find(|&&f| f >= mesh.faces.len()) {
                return Err(TopologyError::FaceOutOfRange(bad));
            }
            let ctx = s.ctx(open).ok_or_else(nothing)?;
            let mut taken: Vec<usize> = instances.to_vec();
            taken.sort_unstable();
            taken.dedup();
            if taken.iter().any(|&i| i >= ctx.instances.len()) || (faces.is_empty() && taken.is_empty()) {
                return Err(nothing());
            }
            let (rest, part) = if faces.is_empty() { (mesh.clone(), Mesh::new()) } else { mesh.extract(faces) };
            // the lowest corner of the faces and of the instances' origins, in the open context's coordinates
            let mut pts: Vec<[f64; 3]> = part.positions.iter().map(|&p| back.apply(p)).collect();
            pts.extend(taken.iter().map(|&i| ctx.instances[i].xf.origin()));
            let corner = pts.iter().fold([f64::INFINITY; 3], |lo, p| [lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])]);
            let xf = Xform::translation(corner);
            let to_def = w.after(&xf).inverse().ok_or(TopologyError::DegenerateNormal)?;
            let un = xf.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let inner: Vec<Instance> = taken.iter().map(|&i| Instance { xf: un.after(&ctx.instances[i].xf), ..ctx.instances[i] }).collect();
            let name = s.new_name(component);
            s.defs.push(Definition {
                name,
                component,
                glue: false,
                cut: false,
                attributes: Vec::new(),
                part: None,
                sections: Vec::new(),
                ctx: Context { mesh: part.transformed(&to_def), instances: inner },
            });
            let def = s.defs.len() - 1;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in taken.iter().rev() {
                ctx.instances.remove(i);
            }
            ctx.instances.push(Instance { def, xf, hidden: false, layer: 0, paint: None, id: 0 });
            let n = ctx.instances.len() - 1;
            *m = HalfEdgeMesh::from_mesh(&rest)?;
            Ok(n)
        })
    }

    /// Adds `mesh` (in model coordinates; faces, loose lines or both) as a new group or component in the open context, its
    /// origin at the lowest corner (3D Text, Create Group from Slice). One undo step; returns the new instance's index.
    pub fn place_group(&mut self, mesh: &Mesh, component: bool) -> Result<usize, TopologyError> {
        if mesh.faces.is_empty() && mesh.lines.is_empty() {
            return Err(nothing());
        }
        HalfEdgeMesh::from_mesh(mesh)?;
        self.edit_scene(|_, s, open| {
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let (lo, _) = mesh.bounds().ok_or_else(nothing)?;
            let xf = Xform::translation(back.apply(lo));
            let to_def = w.after(&xf).inverse().ok_or(TopologyError::DegenerateNormal)?;
            let name = s.new_name(component);
            s.defs.push(Definition {
                name,
                component,
                glue: false,
                cut: false,
                attributes: Vec::new(),
                part: None,
                sections: Vec::new(),
                ctx: Context { mesh: mesh.transformed(&to_def), instances: Vec::new() },
            });
            let def = s.defs.len() - 1;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            ctx.instances.push(Instance { def, xf, hidden: false, layer: 0, paint: None, id: 0 });
            Ok(ctx.instances.len() - 1)
        })
    }

    /// An exact part (sheet metal): a new component in the open context standing for `text` (the part's own description,
    /// see `Definition::part`), its faces `faces` in the part's coordinates (metres), put at `place` (model coordinates).
    /// `from_face`: a face of the geometry being edited that the part is made from; it goes, as it would into a component.
    /// One undo step; returns the new instance.
    pub fn place_part(
        &mut self,
        stem: &str,
        text: String,
        faces: &Mesh,
        place: &Xform,
        from_face: Option<usize>,
    ) -> Result<usize, TopologyError> {
        if faces.faces.is_empty() {
            return Err(nothing());
        }
        self.edit_scene(|m, s, open| {
            let back = s.world(open).inverse().ok_or(TopologyError::DegenerateNormal)?;
            if let Some(f) = from_face {
                let mesh = m.to_mesh();
                if f >= mesh.faces.len() {
                    return Err(TopologyError::FaceOutOfRange(f));
                }
                let (rest, _) = mesh.extract(&[f]);
                *m = HalfEdgeMesh::from_mesh(&rest)?;
            }
            let n = s.defs.iter().filter_map(|d| d.name.strip_prefix(stem)?.strip_prefix('#')?.parse::<u32>().ok()).max().unwrap_or(0);
            let name = format!("{stem}#{}", n + 1);
            s.defs.push(Definition {
                name,
                component: true,
                glue: false,
                cut: false,
                attributes: Vec::new(),
                part: Some(text),
                sections: Vec::new(),
                ctx: Context { mesh: faces.clone(), instances: Vec::new() },
            });
            let def = s.defs.len() - 1;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            ctx.instances.push(Instance { def, xf: back.after(place), hidden: false, layer: 0, paint: None, id: 0 });
            Ok(ctx.instances.len() - 1)
        })
    }

    /// A part's new description and faces (every copy of it changes), as one undo step. A group or component that is no
    /// part yet becomes one (Convert to Sheet Metal): it must have no groups inside it, and it becomes a component.
    pub fn set_part(&mut self, def: usize, text: String, faces: Mesh) -> Result<(), TopologyError> {
        self.edit_scene(|_, s, _| {
            let d = s.defs.get_mut(def).ok_or_else(nothing)?;
            if d.part.is_none() {
                if !d.ctx.instances.is_empty() {
                    return Err(nothing());
                }
                d.component = true;
            }
            d.part = Some(text);
            d.ctx.mesh = faces;
            Ok(())
        })
    }

    /// The closed solids that instances `members` of the open context make, in the world frame; every member that is no
    /// solid is named in the error (none is dropped silently). A face hidden inside a member, or on a layer that is off, is
    /// still part of its solid, as in SketchUp, and keeps its Hide flag and layer through the Solid Tools
    /// ([`Scene::flatten_instance_whole`]).
    fn solid_meshes(&self, members: &[usize]) -> Result<Vec<Mesh>, String> {
        let w = self.scene.world(&self.open);
        let mut meshes = Vec::new();
        let mut bad = Vec::new();
        for &i in members {
            let inst = *self.instances().get(i).ok_or("it isn't a group or component")?;
            let name = self.scene.defs.get(inst.def).map(|d| d.name.clone()).unwrap_or_default();
            if inst.hidden {
                return Err(format!("{name} is hidden. Unhide it first"));
            }
            let mut m = Mesh::new();
            self.scene.flatten_instance_whole(&inst, &w, &mut m);
            let closed = HalfEdgeMesh::from_mesh(&m).map(|h| h.is_closed()).unwrap_or(false);
            if !closed || m.faces.is_empty() {
                bad.push(name);
            } else {
                meshes.push(m);
            }
        }
        match bad.len() {
            0 => Ok(meshes),
            1 => Err(format!("{} isn't a closed solid. Each of its edges needs a face on both sides", bad[0])),
            _ => Err(format!("{} aren't closed solids. Each of their edges needs a face on both sides", bad.join(", "))),
        }
    }

    /// Solid Tools on instances `first` and `second` of the open context (both must be closed solids), as SketchUp's: Union
    /// and Outer Shell join them; Intersect keeps what they share; Subtract takes `first` away from `second` (and `first`
    /// goes); Trim does the same but keeps `first`; Split leaves the three parts (each alone, and the shared part). The
    /// results are new groups, all as one undo step, each on the layer of the solid it is made from, as in SketchUp: `first`'s,
    /// but `second`'s for what is left of it after Subtract and Trim and for its own part after Split. Returns their
    /// instance numbers. (Outer Shell, Union and Intersect over more than two: [`Model::solid_tool_all`].)
    pub fn solid_tool(&mut self, first: usize, second: usize, tool: SolidTool) -> Result<Vec<usize>, String> {
        use crate::csg::{boolean, Op};
        if first == second {
            return Err("choose two different solids".into());
        }
        let mut both = self.solid_meshes(&[first, second])?.into_iter();
        let (a, b) = (both.next().ok_or("there's nothing to join")?, both.next().ok_or("there's nothing to join")?);
        let layer = |i: usize| self.instances().get(i).map_or(0, |inst| inst.layer);
        let (la, lb) = (layer(first), layer(second));
        let results: Vec<(Mesh, u16)> = match tool {
            SolidTool::Union | SolidTool::OuterShell => vec![(boolean(&a, &b, Op::Union), la)],
            SolidTool::Intersect => vec![(boolean(&a, &b, Op::Intersect), la)],
            SolidTool::Subtract | SolidTool::Trim => vec![(boolean(&b, &a, Op::Subtract), lb)],
            SolidTool::Split => {
                vec![(boolean(&a, &b, Op::Subtract), la), (boolean(&b, &a, Op::Subtract), lb), (boolean(&a, &b, Op::Intersect), la)]
            }
        };
        let results: Vec<(Mesh, u16)> = results.into_iter().filter(|(m, _)| !m.faces.is_empty()).collect();
        if results.is_empty() {
            return Err(tool.empty_result(false).into());
        }
        let mut gone = if tool == SolidTool::Trim { vec![second] } else { vec![first, second] };
        self.replace_with_solids(&mut gone, &results)
    }

    /// Outer Shell, Union or Intersect over `members`, two or more instances of the open context (all must be closed
    /// solids), as SketchUp does with a selection of several: Outer Shell and Union join them all (members that touch or
    /// overlap fuse; ones that do not stay separate pieces of the same group), Intersect keeps what all of them share. The
    /// tool goes through them in the order given; the result is one new group, on the first member's layer, and one undo step, and the members go.
    /// Subtract, Trim and Split take two solids ([`Model::solid_tool`]). Returns the new instance's number.
    pub fn solid_tool_all(&mut self, members: &[usize], tool: SolidTool) -> Result<usize, String> {
        use crate::csg::{boolean, Op};
        if !tool.takes_many() {
            return Err("choose two solids. This tool works on two at a time".into());
        }
        let op = if tool == SolidTool::Intersect { Op::Intersect } else { Op::Union };
        let mut order: Vec<usize> = Vec::new();
        for &i in members {
            if !order.contains(&i) {
                order.push(i);
            }
        }
        if order.len() < 2 {
            return Err("choose at least two solids".into());
        }
        let mut meshes = self.solid_meshes(&order)?.into_iter();
        let first = meshes.next().ok_or("there's nothing to join")?;
        let result = meshes.try_fold(first, |acc, m| {
            let r = boolean(&acc, &m, op);
            if r.faces.is_empty() {
                Err(tool.empty_result(order.len() > 2))
            } else {
                Ok(r)
            }
        })?;
        let layer = order.first().and_then(|&i| self.instances().get(i)).map_or(0, |inst| inst.layer);
        let made = self.replace_with_solids(&mut order, &[(result, layer)])?;
        made.first().copied().ok_or_else(|| "nothing would be left".to_string())
    }

    /// Instances `gone` of the open context become one new group for each of `results` (world frame), on the layer given
    /// with it, as one undo step. Returns the new instances' numbers.
    fn replace_with_solids(&mut self, gone: &mut [usize], results: &[(Mesh, u16)]) -> Result<Vec<usize>, String> {
        for (r, _) in results {
            HalfEdgeMesh::from_mesh(r).map_err(|e| format!("the result wouldn't be a valid solid, so nothing was changed ({e})"))?;
        }
        gone.sort_unstable_by(|x, y| y.cmp(x));
        self.edit_scene(|_, s, open| {
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in gone.iter() {
                ctx.instances.remove(i);
            }
            let mut made = Vec::new();
            for (r, layer) in results {
                let (lo, _) = r.bounds().ok_or_else(nothing)?;
                let xf = Xform::translation(back.apply(lo));
                let to_def = w.after(&xf).inverse().ok_or(TopologyError::DegenerateNormal)?;
                let name = s.new_name(false);
                s.defs.push(Definition {
                    name,
                    component: false,
                    glue: false,
                    cut: false,
                    attributes: Vec::new(),
                    part: None,
                    sections: Vec::new(),
                    ctx: Context { mesh: r.transformed(&to_def), instances: Vec::new() },
                });
                let def = s.defs.len() - 1;
                let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
                ctx.instances.push(Instance { def, xf, hidden: false, layer: *layer, paint: None, id: 0 });
                made.push(ctx.instances.len() - 1);
            }
            s.purge();
            Ok(made)
        })
        .map_err(|e| e.to_string())
    }

    /// Sandbox From Contours: a terrain group through the corners of `edges` (selected contour lines of the open context).
    pub fn sandbox_from_contours(&mut self, edges: &[[u32; 2]]) -> Result<usize, String> {
        let mesh = self.mesh.to_mesh();
        let pts: Vec<[f64; 3]> = edges.iter().flatten().filter_map(|&v| mesh.positions.get(v as usize).copied()).collect();
        if pts.len() < 3 {
            return Err("select the contour lines first. They need at least three corners".into());
        }
        let t = crate::sandbox::from_contours(&pts, mesh.tolerance().max(1e-6) * 10.0)
            .ok_or("these lines don't cover an area. Make sure they aren't all in a row")?;
        self.place_group(&t, false).map_err(|e| e.to_string())
    }

    /// Sandbox From Scratch: a flat terrain group of squares `spacing` across, over the rectangle from `a` to `b` (seen from
    /// above, at `a`'s height).
    pub fn sandbox_from_scratch(&mut self, a: [f64; 3], b: [f64; 3], spacing: f64) -> Result<usize, String> {
        let lo = [a[0].min(b[0]), a[1].min(b[1]), a[2]];
        let t = crate::sandbox::grid(lo, (a[0] - b[0]).abs(), (a[1] - b[1]).abs(), spacing)
            .ok_or("the grid needs an area, and it can have up to 250,000 corners")?;
        self.place_group(&t, false).map_err(|e| e.to_string())
    }

    /// Smoove on the open context (a terrain being edited): corners within `radius` of `center` raised by `height`, easing
    /// to nothing at the edge. One undo step.
    pub fn smoove(&mut self, center: [f64; 3], radius: f64, height: f64) -> Result<usize, TopologyError> {
        self.edit(|m| {
            let mut mesh = m.to_mesh();
            let n = crate::sandbox::smoove(&mut mesh, center, radius, height);
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(n)
        })
    }

    /// Add Detail on faces of the open context. One undo step.
    pub fn add_detail(&mut self, faces: &[usize]) -> Result<(), TopologyError> {
        self.edit(|m| {
            let mut mesh = m.to_mesh();
            crate::sandbox::add_detail(&mut mesh, faces);
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(())
        })
    }

    /// Flip Edge on the edge `a`-`b` of the open context. One undo step; fails (changing nothing) when it cannot flip.
    pub fn flip_edge(&mut self, a: u32, b: u32) -> Result<(), TopologyError> {
        self.edit(|m| {
            let mut mesh = m.to_mesh();
            crate::sandbox::flip_edge(&mut mesh, a, b).ok_or(TopologyError::InvalidSplit)?;
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(())
        })
    }

    /// Stamp and Drape: instance `object` of the open context worked onto the terrain instance `terrain`. Stamp flattens the
    /// ground under the object's lowest face to its height, easing back within `offset` round it; Drape lays the object's
    /// edges onto the ground as lines. The terrain's own geometry changes (every copy of it, if it is a component). One
    /// undo step.
    pub fn sandbox_onto(&mut self, terrain: usize, object: usize, drape: bool, offset: f64) -> Result<(), String> {
        if terrain == object {
            return Err("click the object first, then the ground".into());
        }
        let w = self.scene.world(&self.open);
        let t_inst = *self.instances().get(terrain).ok_or("it isn't a group")?;
        let o_inst = *self.instances().get(object).ok_or("it isn't a group")?;
        let place = w.after(&t_inst.xf);
        let back = place.inverse().ok_or("the ground's group has no size")?;
        let mut ground = self.scene.defs.get(t_inst.def).ok_or("the group isn't in the model")?.ctx.mesh.transformed(&place);
        let mut obj = Mesh::new();
        self.scene.flatten_instance(&o_inst, &w, &mut obj);
        if obj.faces.is_empty() && obj.lines.is_empty() {
            return Err("the object is empty".into());
        }
        if drape {
            let lines: Vec<(u32, u32)> = obj.visible_edges();
            let mut runs = Vec::new();
            for (a, b) in lines {
                let (pa, pb) = (obj.positions[a as usize], obj.positions[b as usize]);
                runs.extend(crate::sandbox::drape(&ground, &[[pa[0], pa[1]], [pb[0], pb[1]]]));
            }
            if runs.is_empty() {
                return Err("the object's edges aren't over the ground".into());
            }
            let mut h = HalfEdgeMesh::from_mesh(&ground).map_err(|e| e.to_string())?;
            for run in runs {
                for seg in run.windows(2) {
                    h.add_line(seg[0], seg[1]).map_err(|e| e.to_string())?;
                }
            }
            ground = h.to_mesh();
        } else {
            // the object's lowest face, seen from above, and its height
            let low = (0..obj.faces.len())
                .filter(|&f| crate::imprint::face_plane(&obj, &obj.faces[f]).is_some_and(|(n, _)| n[2] < -0.9))
                .min_by(|&a, &b| {
                    let z = |f: usize| obj.faces[f].iter().map(|&v| obj.positions[v as usize][2]).fold(f64::MAX, f64::min);
                    z(a).total_cmp(&z(b))
                })
                .ok_or("the object has no face on its underside")?;
            let ring: Vec<[f64; 2]> =
                obj.faces[low].iter().map(|&v| [obj.positions[v as usize][0], obj.positions[v as usize][1]]).collect();
            let z = obj.positions[obj.faces[low][0] as usize][2];
            if crate::sandbox::stamp(&mut ground, &ring, z, offset) == 0 {
                return Err("the object isn't over the ground".into());
            }
        }
        let local = ground.transformed(&back);
        HalfEdgeMesh::from_mesh(&local).map_err(|e| e.to_string())?;
        self.edit_scene(|_, s, _| {
            s.defs.get_mut(t_inst.def).ok_or_else(nothing)?.ctx.mesh = local;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Dynamic Components: definition `def`'s attributes.
    pub fn attributes(&self, def: usize) -> &[crate::dynamic::Attribute] {
        self.scene.defs.get(def).map(|d| d.attributes.as_slice()).unwrap_or(&[])
    }

    /// The values of copy `i` (of the open context)'s attributes, the built-ins included (from where it is).
    pub fn attribute_values(&self, i: usize) -> Result<std::collections::HashMap<String, crate::dynamic::Value>, String> {
        let inst = *self.instances().get(i).ok_or("it isn't a component")?;
        let given = given_for(&self.scene, &inst, &owner_values(&self.scene, &self.open), 0);
        crate::dynamic::evaluate(&self.scene.defs[inst.def].attributes, &given)
    }

    /// Component Attributes: definition `def`'s attributes replaced by `attrs`, and every copy of it in the open context
    /// placed and sized by them. One undo step; nothing changes when a formula goes wrong.
    pub fn set_attributes(&mut self, def: usize, attrs: Vec<crate::dynamic::Attribute>) -> Result<(), String> {
        if def >= self.scene.defs.len() {
            return Err("the component isn't in the model".into());
        }
        let mut trial = self.scene.clone();
        trial.defs[def].attributes = attrs;
        apply_dynamic(&mut trial, &self.open, def)?;
        self.edit_scene(|_, s, _| {
            *s = trial;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Component Options: copy `i`'s attributes become `attrs`, for that copy alone. A component placed more than once gets a
    /// definition of its own first (`Door#2` beside `Door`, as SketchUp's dynamic components do), so the other copies keep
    /// their values. One undo step; nothing changes when a formula goes wrong.
    pub fn set_copy_attributes(&mut self, i: usize, attrs: Vec<crate::dynamic::Attribute>) -> Result<(), String> {
        let inst = *self.instances().get(i).ok_or("it isn't a component")?;
        let mut trial = self.scene.clone();
        let def = if trial.uses(inst.def) > 1 {
            let mut d = trial.defs[inst.def].clone();
            d.name = copy_name(&trial, &d.name);
            trial.defs.push(d);
            let def = trial.defs.len() - 1;
            trial.ctx_mut(&self.open).ok_or("it isn't a component")?.instances[i].def = def;
            def
        } else {
            inst.def
        };
        trial.defs[def].attributes = attrs;
        apply_dynamic(&mut trial, &self.open, def)?;
        self.edit_scene(|_, s, _| {
            *s = trial;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Interact: copy `i`'s onClick actions run; they change that copy's attributes alone (see
    /// [`set_copy_attributes`](Self::set_copy_attributes)). Returns whether it had anything to do.
    pub fn interact(&mut self, i: usize) -> Result<bool, String> {
        let inst = *self.instances().get(i).ok_or("click a dynamic component")?;
        let mut attrs = self.scene.defs[inst.def].attributes.clone();
        let given = given_for(&self.scene, &inst, &owner_values(&self.scene, &self.open), 0);
        if !crate::dynamic::on_click(&mut attrs, &given)? {
            return Ok(false);
        }
        self.set_copy_attributes(i, attrs)?;
        Ok(true)
    }

    /// Explode: instance `i`'s geometry joins the open context's (welded where it touches, when that stays a valid
    /// surface), and its own instances become the context's. What comes out is the same geometry and the same groups: they
    /// keep their identities (a second copy of a component exploded gets new ones where the first took them) and their
    /// layers (nothing is made, so nothing goes on the current layer). The paint it showed (a Dynamic Component's Material,
    /// else its own paint) goes to what showed it, as SketchUp's material does: the faces and loose lines with no colour of
    /// their own, and the groups and components with no paint.
    pub fn explode(&mut self, i: usize) -> Result<(), TopologyError> {
        self.edit_with(true, false, |m, s, open| {
            let w = s.world(open);
            let inst = *s.ctx(open).and_then(|c| c.instances.get(i)).ok_or_else(nothing)?;
            let def = s.defs.get(inst.def).ok_or_else(nothing)?.ctx.clone();
            let shown = dc_view(s, &inst, &owner_values(s, open)).and_then(|v| v.paint).or(inst.paint);
            let mut geo = def.mesh.transformed(&w.after(&inst.xf));
            if let Some(p) = shown {
                geo.paint_unpainted(p);
            }
            let mut joined = m.to_mesh();
            let tol = joined.tolerance().max(geo.tolerance());
            joined.append_moved(&geo, Some(tol));
            *m = match HalfEdgeMesh::from_mesh(&joined) {
                Ok(h) => h,
                Err(_) => {
                    let mut apart = m.to_mesh();
                    apart.append_moved(&geo, None);
                    HalfEdgeMesh::from_mesh(&apart)?
                }
            };
            // its section planes come out into the open context, the cutting one still cutting when none here does
            let planes: Vec<Section> = s.defs[inst.def].sections.iter().map(|p| p.placed(&inst.xf)).collect();
            let here = s.sections_mut(open).ok_or_else(nothing)?;
            let cutting = here.iter().any(|p| p.active);
            here.extend(planes.into_iter().map(|p| Section { active: p.active && !cutting, ..p }));
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            ctx.instances.remove(i);
            // a group inside keeps its identity, unless one here has it already (see `Scene::identify`)
            ctx.instances.extend(def.instances.iter().map(|n| Instance { xf: inst.xf.after(&n.xf), paint: n.paint.or(shown), ..*n }));
            s.purge();
            Ok(())
        })
    }

    /// Move, Rotate, Scale on instances: `t` (in model coordinates) applied to each, as one undo step.
    pub fn transform_instances(&mut self, ids: &[usize], t: &Xform) -> Result<(), TopologyError> {
        self.edit_scene(|_, s, open| {
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let local = back.after(&t.after(&w));
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in ids {
                let inst = ctx.instances.get_mut(i).ok_or_else(nothing)?;
                inst.xf = local.after(&inst.xf);
            }
            Ok(())
        })
    }

    /// Move or Rotate with Ctrl on instances: copies of each, `t` applied, as one undo step. A group's copy gets its own
    /// definition; a component's copy shares it. Returns the copies' indices.
    pub fn copy_instances(&mut self, ids: &[usize], t: &Xform) -> Result<Vec<usize>, TopologyError> {
        self.edit_scene(|_, s, open| {
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let local = back.after(&t.after(&w));
            let mut made = Vec::new();
            for &i in ids {
                let inst = *s.ctx(open).and_then(|c| c.instances.get(i)).ok_or_else(nothing)?;
                let def = if s.defs[inst.def].component {
                    inst.def
                } else {
                    let mut d = s.defs[inst.def].clone();
                    d.name = s.new_name(false);
                    s.defs.push(d);
                    s.defs.len() - 1
                };
                let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
                ctx.instances.push(Instance { def, xf: local.after(&inst.xf), id: 0, ..inst });
                made.push(ctx.instances.len() - 1);
            }
            Ok(made)
        })
    }

    /// The middle of the box round `faces`, `edges` (vertex pairs) and `instances` of the open context, in the model (where
    /// Flip Along puts its plane).
    pub fn selection_centre(&self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize]) -> Option<[f64; 3]> {
        let mut pts: Vec<[f64; 3]> = faces
            .iter()
            .filter(|&&f| f < self.mesh.face_count())
            .flat_map(|&f| self.mesh.face_vertices(f))
            .chain(edges.iter().flatten().copied())
            .filter_map(|v| self.mesh.positions.get(v as usize).copied())
            .collect();
        let w = self.scene.world(&self.open);
        for &i in instances {
            let mut m = Mesh::new();
            self.scene.flatten_instance(&Instance { hidden: false, ..*self.instances().get(i)? }, &w, &mut m);
            pts.extend(m.positions);
        }
        let first = *pts.first()?;
        let (lo, hi) = pts
            .iter()
            .fold((first, first), |(lo, hi), p| (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k]))));
        Some(std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0))
    }

    /// Mirror: the faces of the open context (`faces`), the loose lines among `edges` (vertex pairs; a face's edge goes with
    /// its face, and alone is not flipped) and its groups and components (`instances`) flipped across the plane through
    /// `point` with the given `normal`, as one undo step. The faces' winding is reversed with the flip, so a mirrored solid is
    /// still a closed solid facing outward. A group or component is flipped by its transform (it stays one piece, and a
    /// component's copies elsewhere do not change). With `copy` the originals stay and the flipped ones are added (a group's
    /// copy gets its own definition; a component's shares it), as Move's Ctrl copy does; what of the copy touches the
    /// originals is welded to them when that stays a valid surface. Returns the number of things flipped; with nothing that
    /// can be flipped, or an edge that is not there, nothing changes.
    pub fn mirror(
        &mut self,
        faces: &[usize],
        edges: &[[u32; 2]],
        instances: &[usize],
        point: [f64; 3],
        normal: [f64; 3],
        copy: bool,
    ) -> Result<usize, TopologyError> {
        let t = Xform::reflection(point, normal).ok_or(TopologyError::DegenerateNormal)?;
        // only instances: the geometry being edited is not needed
        let mesh = if faces.is_empty() && edges.is_empty() { Mesh::new() } else { self.mesh.to_mesh() };
        let there: std::collections::HashSet<(u32, u32)> = mesh.all_edges().into_iter().collect();
        if let Some(&[a, b]) = edges.iter().find(|&&[a, b]| !there.contains(&(a.min(b), a.max(b)))) {
            return Err(TopologyError::NonManifoldEdge { from: a, to: b });
        }
        let picked: std::collections::HashSet<(u32, u32)> = edges.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
        let taken = |&[a, b]: &[u32; 2]| picked.contains(&(a.min(b), a.max(b)));
        let lines: Vec<[u32; 2]> = mesh.lines.iter().copied().filter(taken).collect();
        if faces.is_empty() && lines.is_empty() && instances.is_empty() {
            return Err(nothing());
        }
        // flipped in place, nothing is made (nothing goes on the current layer); a copy is made
        let (n, renamed) = self.edit_with(true, copy, |m, s, open| {
            let mut renamed = Renamed::default();
            if !faces.is_empty() || !lines.is_empty() {
                if let Some(&bad) = faces.iter().find(|&&f| f >= mesh.faces.len()) {
                    return Err(TopologyError::FaceOutOfRange(bad));
                }
                // the lines taken go with the faces, keeping their Hide flag, layer and colour
                let mut kept = mesh.clone();
                kept.lines.retain(|l| !taken(l));
                let (rest, mut part) = kept.extract(faces);
                let on_line: std::collections::HashSet<(u32, u32)> = lines.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
                let is_line = |&[a, b]: &[u32; 2]| on_line.contains(&(a.min(b), a.max(b)));
                let mut loose = Mesh {
                    positions: mesh.positions.clone(),
                    vertex_ids: mesh.vertex_ids.clone(),
                    lines: lines.clone(),
                    ..Mesh::default()
                };
                loose.hidden_edges = mesh.hidden_edges.iter().copied().filter(is_line).collect();
                loose.edge_layers = mesh.edge_layers.iter().copied().filter(|(e, _)| is_line(e)).collect();
                loose.edge_colors = mesh.edge_colors.iter().copied().filter(|(e, _)| is_line(e)).collect();
                loose.compact();
                // the identities the corners flipped had (a corner of both a face and a line taken is in `part` twice, the
                // line's without one there)
                let mut was_flipped: Vec<VertexId> = (0..part.positions.len() as u32).map(|v| part.vertex_id(v)).collect();
                was_flipped.extend((0..loose.positions.len() as u32).map(|v| loose.vertex_id(v)));
                part.append_moved(&loose, None);
                let flipped = part.transformed(&t);
                let mut base = if copy { mesh.clone() } else { rest };
                let tol = base.tolerance().max(flipped.tolerance());
                // what stays, and the identities its corners had before some are split below
                let (stayed, was_stayed): (Vec<(u32, u32)>, Vec<VertexId>) = if copy {
                    Default::default()
                } else {
                    (base.all_edges(), (0..base.positions.len() as u32).map(|v| base.vertex_id(v)).collect())
                };
                if !copy {
                    // a corner shared with what stays is split in two where the flip moves it away (where it stays, the two
                    // weld again): the flipped one keeps its identity, so what is flipped is still itself, and the one left
                    // behind gets a new one
                    let key = |p: [f64; 3]| p.map(|c| (c / tol).round() as i64);
                    let moved: std::collections::HashMap<crate::VertexId, [i64; 3]> = (0..flipped.positions.len() as u32)
                        .map(|v| (flipped.vertex_id(v), key(flipped.positions[v as usize])))
                        .filter(|&(id, _)| id != 0)
                        .collect();
                    for v in 0..base.positions.len() as u32 {
                        if moved.get(&base.vertex_id(v)).is_some_and(|&k| k != key(base.positions[v as usize])) {
                            base.set_vertex_id(v, 0);
                        }
                    }
                }
                // flipped in place, the faces and lines are the same ones and keep their identities, and where each corner
                // went says which edges are known by other ends; a copy is new
                let add = |m: &mut Mesh, weld: Option<f64>| match (copy, weld) {
                    (false, _) => m.append_moved(&flipped, weld),
                    (true, Some(tol)) => m.append_welded(&flipped, tol),
                    (true, None) => {
                        m.append(&flipped);
                        Vec::new()
                    }
                };
                let mut joined = base.clone();
                let went = add(&mut joined, Some(tol));
                // welded where it touches, when that stays a valid surface (a copy that shares a whole face with the original
                // does not: it is kept beside it, unjoined)
                let went = match HalfEdgeMesh::from_mesh(&joined) {
                    Ok(h) => {
                        *m = h;
                        went
                    }
                    Err(_) => {
                        let mut apart = base;
                        let went = add(&mut apart, None);
                        *m = HalfEdgeMesh::from_mesh(&apart)?;
                        went
                    }
                };
                if !copy {
                    renamed = renamed_by_mirror(m, (&flipped, &was_flipped, &went), (&stayed, &was_stayed));
                }
            }
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            let local = back.after(&t.after(&w));
            for &i in instances {
                let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
                let inst = *ctx.instances.get(i).ok_or_else(nothing)?;
                if !copy {
                    ctx.instances[i].xf = local.after(&inst.xf);
                    continue;
                }
                let def = if s.defs[inst.def].component {
                    inst.def
                } else {
                    let mut d = s.defs[inst.def].clone();
                    d.name = s.new_name(false);
                    s.defs.push(d);
                    s.defs.len() - 1
                };
                let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
                ctx.instances.push(Instance { def, xf: local.after(&inst.xf), id: 0, ..inst });
            }
            Ok((faces.len() + lines.len() + instances.len(), renamed))
        })?;
        self.rename(renamed);
        Ok(n)
    }

    /// Move with Ctrl on loose geometry: a copy of `faces`, `t` applied, added beside them (welded where it touches).
    pub fn copy_faces(&mut self, faces: &[usize], t: &Xform) -> Result<(), TopologyError> {
        self.edit(|m| {
            let mesh = m.to_mesh();
            if let Some(&bad) = faces.iter().find(|&&f| f >= mesh.faces.len()) {
                return Err(TopologyError::FaceOutOfRange(bad));
            }
            let (_, part) = mesh.extract(faces);
            let mut joined = mesh.clone();
            {
                let part = part.transformed(t);
                let tol = joined.tolerance().max(part.tolerance());
                joined.append_welded(&part, tol);
            }
            *m = HalfEdgeMesh::from_mesh(&joined)?;
            Ok(())
        })
    }

    /// Move, Rotate, Scale on a mixed selection: `vertices` of the open context and its `instances`, `t` applied to
    /// both, as one undo step.
    pub fn transform_all(&mut self, vertices: &[u32], instances: &[usize], t: &Xform) -> Result<(), TopologyError> {
        self.edit_scene(|m, s, open| {
            // components that cut an opening take it with them: their old holes go before the move, new ones are cut after
            let cuts = |s: &Scene| {
                s.ctx(open).is_some_and(|c| {
                    instances.iter().filter_map(|&i| c.instances.get(i)).any(|inst| s.defs.get(inst.def).is_some_and(|d| d.cut))
                })
            };
            let cutting = |s: &Scene, host: &Mesh| -> Vec<Vec<[f64; 3]>> {
                let Some(ctx) = s.ctx(open) else { return Vec::new() };
                instances
                    .iter()
                    .filter_map(|&i| ctx.instances.get(i))
                    .filter_map(|inst| crate::opening::footprint(s, open, inst, host))
                    .collect()
            };
            let mut mesh = cuts(s).then(|| m.to_mesh());
            if let Some(mesh) = mesh.as_mut() {
                for o in cutting(s, mesh) {
                    crate::opening::uncut(mesh, &o);
                }
            }
            for &v in vertices {
                let p = match mesh.as_mut() {
                    Some(mesh) => mesh.positions.get_mut(v as usize),
                    None => m.positions.get_mut(v as usize),
                };
                if let Some(p) = p {
                    *p = t.apply(*p);
                }
            }
            let w = s.world(open);
            let local = w.inverse().ok_or(TopologyError::DegenerateNormal)?.after(&t.after(&w));
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in instances {
                let inst = ctx.instances.get_mut(i).ok_or_else(nothing)?;
                inst.xf = local.after(&inst.xf);
            }
            if let Some(mut mesh) = mesh {
                for o in cutting(s, &mesh) {
                    crate::opening::cut(&mut mesh, &o);
                }
                *m = HalfEdgeMesh::from_mesh(&mesh)?;
            }
            Ok(())
        })
    }

    /// The plane a glued instance `i` of the open context slides in (its face's normal), if it is glued and sits on one.
    pub fn glue_normal(&self, i: usize) -> Option<[f64; 3]> {
        let inst = self.instances().get(i)?;
        crate::opening::glue_normal(&self.scene, &self.open, inst, &self.mesh.to_mesh())
    }

    /// Entity Info on a component: glued to faces, and cutting an opening in the face it is on. The openings of its copies
    /// in the open context are cut or taken away to match, as one undo step.
    pub fn set_glue_cut(&mut self, def: usize, glue: bool, cut: bool) -> Result<(), TopologyError> {
        self.edit_scene(|m, s, open| {
            let d = s.defs.get(def).ok_or_else(nothing)?;
            let was = d.cut;
            let copies: Vec<Instance> =
                s.ctx(open).map(|c| c.instances.iter().copied().filter(|i| i.def == def).collect()).unwrap_or_default();
            let mut mesh = m.to_mesh();
            if was {
                for inst in &copies {
                    if let Some(o) = crate::opening::footprint(s, open, inst, &mesh.clone()) {
                        crate::opening::uncut(&mut mesh, &o);
                    }
                }
            }
            s.defs[def].glue = glue || cut;
            s.defs[def].cut = cut;
            if cut {
                for inst in &copies {
                    if let Some(o) = crate::opening::footprint(s, open, inst, &mesh.clone()) {
                        crate::opening::cut(&mut mesh, &o);
                    }
                }
            }
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(())
        })
    }

    /// Move with Ctrl, and arrays: for each transform in `ts`, a copy of `faces` and of `instances` put there, all as
    /// one undo step. Returns the new faces and the new instances (the last copy's, which SketchUp leaves selected).
    pub fn copy_all(&mut self, faces: &[usize], instances: &[usize], ts: &[Xform]) -> Result<(Vec<usize>, Vec<usize>), TopologyError> {
        self.edit_scene(|m, s, open| {
            let mut made = (Vec::new(), Vec::new());
            let w = s.world(open);
            let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
            for t in ts {
                if !faces.is_empty() {
                    let mesh = m.to_mesh();
                    if let Some(&bad) = faces.iter().find(|&&f| f >= mesh.faces.len()) {
                        return Err(TopologyError::FaceOutOfRange(bad));
                    }
                    let (_, part) = mesh.extract(faces);
                    let mut joined = mesh.clone();
                    {
                        let part = part.transformed(t);
                        let tol = joined.tolerance().max(part.tolerance());
                        joined.append_welded(&part, tol);
                    }
                    *m = HalfEdgeMesh::from_mesh(&joined)?;
                    made.0 = (mesh.faces.len()..joined.faces.len()).collect();
                }
                let local = back.after(&t.after(&w));
                made.1.clear();
                for &i in instances {
                    let inst = *s.ctx(open).and_then(|c| c.instances.get(i)).ok_or_else(nothing)?;
                    let def = if s.defs[inst.def].component {
                        inst.def
                    } else {
                        let mut d = s.defs[inst.def].clone();
                        d.name = s.new_name(false);
                        s.defs.push(d);
                        s.defs.len() - 1
                    };
                    let copy = Instance { def, xf: local.after(&inst.xf), id: 0, ..inst };
                    // a copy of a component that cuts an opening cuts its own
                    let mut mesh = m.to_mesh();
                    if let Some(o) = crate::opening::footprint(s, open, &copy, &mesh) {
                        if crate::opening::cut(&mut mesh, &o) {
                            *m = HalfEdgeMesh::from_mesh(&mesh)?;
                        }
                    }
                    let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
                    ctx.instances.push(copy);
                    made.1.push(ctx.instances.len() - 1);
                }
            }
            Ok(made)
        })
    }

    /// Delete on a mixed selection: faces, edges (vertex pairs, see [`HalfEdgeMesh::erase_edges`]) and instances of the open
    /// context, as one undo step. Returns how many edges were kept (two faces in one plane that could not become one).
    pub fn erase_all(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize]) -> Result<usize, TopologyError> {
        let mut faces = faces.to_vec();
        faces.sort_unstable_by(|a, b| b.cmp(a));
        faces.dedup();
        let mut ids = instances.to_vec();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids.dedup();
        self.edit_parts(true, true, |m, s, open| {
            faces.iter().try_for_each(|&f| m.erase_face(f))?;
            let (kept, part) = if edges.is_empty() { (0, None) } else { m.erase_edges_with_part(edges)? };
            // what was made is found on the part only when the edges were all that went
            let part = part.filter(|_| faces.is_empty() && ids.is_empty());
            uncut_openings(m, s, open, &ids)?;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in &ids {
                if i >= ctx.instances.len() {
                    return Err(nothing());
                }
                ctx.instances.remove(i);
            }
            s.purge();
            Ok((kept, part))
        })
    }

    /// Hide on a selection of the open context: `faces`, `edges` (vertex pairs) and `instances` (groups and components) are
    /// hidden, as one undo step. Hidden things are not drawn, picked, snapped to or exported; they are saved, and the Solid
    /// Tools (and the Stress Test) still count a hidden face or edge as part of the solid it is in, as SketchUp's do. Returns
    /// how many things were hidden.
    pub fn hide(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize]) -> Result<usize, TopologyError> {
        self.set_hidden(faces, edges, instances, true)
    }

    /// Unhide on a selection of the open context (what View > Hidden Geometry lets you select), as one undo step.
    pub fn unhide(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize]) -> Result<usize, TopologyError> {
        self.set_hidden(faces, edges, instances, false)
    }

    fn set_hidden(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize], hide: bool) -> Result<usize, TopologyError> {
        self.edit_scene(|m, s, open| {
            m.set_hidden(faces, edges, hide)?;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in instances {
                ctx.instances.get_mut(i).ok_or_else(nothing)?.hidden = hide;
            }
            Ok(faces.len() + edges.len() + instances.len())
        })
    }

    /// The layers, Layer0 first.
    pub fn layers(&self) -> &[Layer] {
        &self.scene.layers
    }

    /// Whether layer `i` is switched off.
    pub fn layer_off(&self, i: u16) -> bool {
        self.scene.layer_off(i)
    }

    /// The layer the geometry being edited shows with View > Colour by Layer where it is on Layer0: that of the nearest
    /// open group or component on another (see `Scene::layer_around`).
    pub fn open_layer(&self) -> u16 {
        self.scene.layer_around(&self.open)
    }

    /// The paint the geometry being edited shows where it has no colour of its own: that of the nearest open group or
    /// component that has one (see `Scene::paint_around`).
    pub fn open_paint(&self) -> Option<Paint> {
        self.scene.paint_around(&self.open)
    }

    /// The layer what is drawn next goes on: new faces and lines, and groups and components made (Layer0 until another is
    /// chosen). Not a step of the history; it goes back to Layer0 if its layer is deleted.
    pub fn current_layer(&self) -> u16 {
        if (self.current_layer as usize) < self.scene.layers.len() {
            self.current_layer
        } else {
            0
        }
    }

    /// Makes layer `i` the current one. False if there is no such layer.
    pub fn set_current_layer(&mut self, i: usize) -> bool {
        if i >= self.scene.layers.len() {
            return false;
        }
        self.current_layer = i as u16;
        true
    }

    fn layer_name_ok(&self, name: &str, except: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a layer needs a name".into());
        }
        if self.scene.layers.iter().enumerate().any(|(i, l)| Some(i) != except && l.name.eq_ignore_ascii_case(name)) {
            return Err(format!("there's already a layer called {name}"));
        }
        Ok(name.to_string())
    }

    /// Adds a layer, shown, as one undo step. Returns its number.
    pub fn add_layer(&mut self, name: &str) -> Result<usize, String> {
        let name = self.layer_name_ok(name, None)?;
        if self.scene.layers.len() > u16::MAX as usize {
            return Err("the model can't have any more layers".into());
        }
        self.edit_scene(|_, s, _| {
            let color = s.new_layer_color();
            s.layers.push(Layer { name, visible: true, color });
            Ok(s.layers.len() - 1)
        })
        .map_err(|e| e.to_string())
    }

    /// Renames layer `i` (not Layer0), as one undo step.
    pub fn rename_layer(&mut self, i: usize, name: &str) -> Result<(), String> {
        if i == 0 || i >= self.scene.layers.len() {
            return Err("Layer0 can't be renamed".into());
        }
        let name = self.layer_name_ok(name, Some(i))?;
        self.edit_scene(|_, s, _| {
            s.layers[i].name = name;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Deletes layer `i` (not Layer0): what is on it moves to Layer0 (`delete` in SketchUp's dialog), as one undo step.
    pub fn delete_layer(&mut self, i: usize) -> Result<(), String> {
        if i == 0 || i >= self.scene.layers.len() {
            return Err("Layer0 can't be deleted".into());
        }
        let cur = self.current_layer();
        self.edit_scene(|m, s, _| {
            let map = |l: u16| match l.cmp(&(i as u16)) {
                std::cmp::Ordering::Less => l,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => l - 1,
            };
            // the open context's geometry is the live mesh (its copy in the scene is stale)
            crate::mesh::remap_layers(&mut m.face_layers, &mut m.edge_layers, map);
            s.remove_layer(i as u16);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        self.current_layer = match (cur as usize).cmp(&i) {
            std::cmp::Ordering::Less => cur,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => cur - 1,
        };
        Ok(())
    }

    /// Switches layer `i` on or off, as one undo step: what is on a layer that is off is hidden the way Hide hides it (not
    /// drawn, picked, snapped to or exported; saved; still part of a solid for the Solid Tools).
    pub fn set_layer_visible(&mut self, i: usize, visible: bool) -> Result<(), String> {
        if i >= self.scene.layers.len() {
            return Err("that layer isn't in the model".into());
        }
        self.edit_scene(|_, s, _| {
            s.layers[i].visible = visible;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        // a step `show_page` may leave with nothing to do
        if let Some(step) = self.undo.last_mut() {
            step.2 = true;
        }
        Ok(())
    }

    /// Gives layer `i` the colour View > Colour by Layer draws what is on it in, as one undo step; colours picked for the
    /// same layer one after another with nothing done between (dragging in a colour picker) are one step together.
    pub fn set_layer_color(&mut self, i: usize, color: [u8; 3]) -> Result<(), String> {
        let layer = self.scene.layers.get(i).ok_or("that layer isn't in the model")?;
        if layer.color != color {
            self.color_step(ColorRun::Layer(i), |s, _| s.layers[i].color = color);
        }
        Ok(())
    }

    /// A colour change `f` makes to what `run` names (found there before): one undo step, or part of the step on top when
    /// that step's colour was picked for the same thing and nothing has been done since (a drag in a colour picker).
    fn color_step(&mut self, run: ColorRun, f: impl FnOnce(&mut Scene, &[usize])) {
        // the step on top is still that run's (an undo since would have left a step to redo)
        if self.color_run == Some((run, self.state)) && self.redo.is_empty() {
            f(&mut self.scene, &self.open);
            self.next_state += 1;
            self.state = self.next_state;
            self.revision = fresh_revision();
            self.scene_revision = self.revision;
        } else {
            let _ = self.edit_scene(|_, s, open| {
                f(s, open);
                Ok(())
            });
        }
        self.color_run = Some((run, self.state));
    }

    /// Puts a selection of the open context on `layer`, as one undo step: `faces` (with their edges that no unselected face
    /// shares), `edges` (vertex pairs) and `instances` (groups and components). Returns how many things were moved.
    pub fn assign_layer(&mut self, faces: &[usize], edges: &[[u32; 2]], instances: &[usize], layer: usize) -> Result<usize, TopologyError> {
        if layer >= self.scene.layers.len() {
            return Err(nothing());
        }
        let layer16 = layer as u16;
        self.edit_scene(|m, s, open| {
            m.set_layer(faces, edges, layer16)?;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in instances {
                ctx.instances.get_mut(i).ok_or_else(nothing)?.layer = layer16;
            }
            Ok(faces.len() + edges.len() + instances.len())
        })
    }

    /// The saved scenes, in their order.
    pub fn pages(&self) -> &[Page] {
        &self.scene.pages
    }

    fn page_name_ok(&self, name: &str, except: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a scene needs a name".into());
        }
        if self.scene.pages.iter().enumerate().any(|(i, p)| Some(i) != except && p.name == name) {
            return Err(format!("there's already a scene called {name}"));
        }
        Ok(name.to_string())
    }

    /// Saves a scene: the camera and style given, and which layers are on now, under `name`, as one undo step. Returns its
    /// number.
    pub fn add_page(&mut self, name: &str, camera: PageCamera, style: &str, back_edges: bool) -> Result<usize, String> {
        let name = self.page_name_ok(name, None)?;
        let style = style.to_string();
        self.edit_scene(|_, s, _| {
            let layers_off = s.layers_off();
            s.pages.push(Page { name, camera, layers_off, style, back_edges });
            Ok(s.pages.len() - 1)
        })
        .map_err(|e| e.to_string())
    }

    /// Update on scene `i`: it takes the camera and style given and the layers that are on now, as one undo step.
    pub fn update_page(&mut self, i: usize, camera: PageCamera, style: &str, back_edges: bool) -> Result<(), String> {
        if i >= self.scene.pages.len() {
            return Err("that scene isn't in the model".into());
        }
        let style = style.to_string();
        self.edit_scene(|_, s, _| {
            let layers_off = s.layers_off();
            let p = &mut s.pages[i];
            (p.camera, p.layers_off, p.style, p.back_edges) = (camera, layers_off, style, back_edges);
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Renames scene `i`, as one undo step.
    pub fn rename_page(&mut self, i: usize, name: &str) -> Result<(), String> {
        if i >= self.scene.pages.len() {
            return Err("that scene isn't in the model".into());
        }
        let name = self.page_name_ok(name, Some(i))?;
        self.edit_scene(|_, s, _| {
            s.pages[i].name = name;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Deletes scene `i`, as one undo step.
    pub fn delete_page(&mut self, i: usize) -> Result<(), String> {
        if i >= self.scene.pages.len() {
            return Err("that scene isn't in the model".into());
        }
        self.edit_scene(|_, s, _| {
            s.pages.remove(i);
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Goes to scene `i`, as SketchUp does: the layers it saved are switched on and off, and the scene is returned for its
    /// caller to set the camera and style. Not an undo step, as the camera's moves are not: undo and redo keep the layers
    /// as the scene left them, so going to a scene and undoing an edit does not bring the scene before back, and a step
    /// that only switched layers, which would now change nothing, is dropped. A change to the layers is a change to save.
    pub fn show_page(&mut self, i: usize) -> Option<Page> {
        let page = self.scene.pages.get(i)?.clone();
        let want: Vec<bool> = (0..self.scene.layers.len()).map(|l| !page.layers_off.contains(&(l as u16))).collect();
        if self.scene.layers.iter().map(|l| l.visible).eq(want.iter().copied()) {
            return Some(page);
        }
        for (l, v) in self.scene.layers.iter_mut().zip(&want) {
            l.visible = *v;
        }
        // every step of the history is given the layers as they are now, carried from the model a step at a time (see
        // `layer_across`); a layer a step has that is gone by the next keeps what it had, and a step changed so is a state
        // of its own
        let live = Arc::new(self.scene.layers.clone());
        for steps in [&mut self.undo, &mut self.redo] {
            let mut nearer = live.clone();
            let mut known: Vec<Option<bool>> = live.iter().map(|l| Some(l.visible)).collect();
            for (snap, state, ..) in steps.iter_mut().rev() {
                let shown: Vec<Option<bool>> =
                    (0..snap.layers.len()).map(|j| layer_across(&snap.layers, &nearer, j).and_then(|n| known[n])).collect();
                if snap.layers.iter().zip(&shown).any(|(l, v)| v.is_some_and(|v| v != l.visible)) {
                    for (l, v) in Arc::make_mut(&mut snap.layers).iter_mut().zip(&shown) {
                        l.visible = v.unwrap_or(l.visible);
                    }
                    self.next_state += 1;
                    *state = self.next_state;
                }
                nearer = snap.layers.clone();
                known = shown;
            }
        }
        self.scene.sync_layers();
        self.mesh.layers_off = self.scene.layers_off();
        self.leave_off();
        self.next_state += 1;
        self.state = self.next_state;
        self.revision = fresh_revision();
        self.scene_revision = self.revision;
        drop_empty_switches(&mut self.undo, &self.scene.layers, &self.open);
        drop_empty_switches(&mut self.redo, &self.scene.layers, &self.open);
        Some(page)
    }

    /// Edit > Unhide > All: everything hidden in the open context (its faces, edges, groups and components) is shown again, as
    /// one undo step. As SketchUp's, it works in the context being edited: what is hidden inside a closed group stays hidden
    /// (View > Hidden Geometry shows it faded; open the group and Unhide All there). Returns whether anything was hidden;
    /// nothing is recorded when nothing was.
    pub fn unhide_all(&mut self) -> bool {
        if !self.has_hidden() {
            return false;
        }
        self.edit_scene(|m, s, open| {
            m.hidden.clear();
            m.hidden_edges.clear();
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            ctx.instances.iter_mut().for_each(|i| i.hidden = false);
            Ok(())
        })
        .is_ok()
    }

    /// Whether anything in the open context is hidden (its faces, edges, groups and components).
    pub fn has_hidden(&self) -> bool {
        self.mesh.hidden.iter().any(|&h| h)
            || !self.mesh.hidden_edges.is_empty()
            || self.scene.ctx(&self.open).is_some_and(|c| c.instances.iter().any(|i| i.hidden))
    }

    /// What is hidden outside the geometry being edited, placed in the model with nothing hidden in it, for View > Hidden
    /// Geometry to draw faded: what is hidden inside each shown group or component of the open context (closed ones too), by
    /// its number, and the rest (the hidden groups and components whole, and the levels around the open one), as
    /// [`Scene::hidden_geometry`] has them.
    pub fn hidden_parts(&mut self) -> (Vec<(usize, Mesh)>, Mesh) {
        self.with_live_scene(|s, open| s.hidden_geometry(open))
    }

    /// Replaces the open context's geometry (Repair Solid), as one undo step.
    pub fn set_mesh(&mut self, mesh: HalfEdgeMesh) {
        let _ = self.edit(|m| {
            *m = mesh;
            Ok(())
        });
    }

    /// Deletes instances of the open context, as one undo step.
    pub fn erase_instances(&mut self, ids: &[usize]) -> Result<(), TopologyError> {
        let mut ids = ids.to_vec();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids.dedup();
        self.edit_scene(|m, s, open| {
            uncut_openings(m, s, open, &ids)?;
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in &ids {
                if i >= ctx.instances.len() {
                    return Err(nothing());
                }
                ctx.instances.remove(i);
            }
            s.purge();
            Ok(())
        })
    }

    /// Make Unique: instance `i` of a component gets a definition of its own, so editing it leaves the other copies alone.
    pub fn make_unique(&mut self, i: usize) -> Result<(), TopologyError> {
        self.edit_scene(|_, s, open| {
            let inst = *s.ctx(open).and_then(|c| c.instances.get(i)).ok_or_else(nothing)?;
            let mut d = s.defs[inst.def].clone();
            d.name = s.new_name(d.component);
            s.defs.push(d);
            let def = s.defs.len() - 1;
            s.ctx_mut(open).ok_or_else(nothing)?.instances[i].def = def;
            Ok(())
        })
    }

    /// Edit Group / Edit Component: opens instance `i` of the open context, so the tools work on its inside. Not an undo
    /// step (an edit made inside it is). One on a layer that is off is not opened: nothing in it is shown, so nothing in it
    /// may be picked, and switching its layer off while it is open closes it.
    pub fn open(&mut self, i: usize) -> Result<(), TopologyError> {
        let inst = *self.instances().get(i).ok_or_else(nothing)?;
        if self.scene.layer_off(inst.layer) {
            return Err(TopologyError::LayerOff);
        }
        let w = self.scene.world(&self.open);
        let back = w.inverse().ok_or(TopologyError::DegenerateNormal)?;
        let inside = self.scene.defs[inst.def].ctx.mesh.transformed(&w.after(&inst.xf));
        let mesh = HalfEdgeMesh::from_mesh(&inside)?;
        let local = if self.open.is_empty() { self.mesh.to_mesh() } else { self.mesh.to_mesh().transformed(&back) };
        if let Some(c) = self.scene.ctx_mut(&self.open) {
            c.mesh = local;
        }
        self.open.push(i);
        self.mesh = mesh;
        self.revision = fresh_revision();
        self.scene_revision = self.revision;
        Ok(())
    }

    /// Close Group / Component: back to the context around it. False when nothing is open.
    pub fn close(&mut self) -> bool {
        if self.open.is_empty() {
            return false;
        }
        let back = self.scene.world(&self.open).inverse().unwrap_or(Xform::IDENTITY);
        let local = self.mesh.to_mesh().transformed(&back);
        if let Some(c) = self.scene.ctx_mut(&self.open) {
            c.mesh = local;
        }
        self.open.pop();
        let w = self.scene.world(&self.open);
        let outer = self.scene.ctx(&self.open).map(|c| c.mesh.clone()).unwrap_or_default();
        let outer = if self.open.is_empty() { outer } else { outer.transformed(&w) };
        // it was editable when it was opened
        self.mesh = HalfEdgeMesh::from_mesh(&outer).unwrap_or_default();
        self.revision = fresh_revision();
        self.scene_revision = self.revision;
        true
    }

    /// Closes every open group and component.
    pub fn close_all(&mut self) {
        while self.close() {}
    }

    /// Draws a rectangle spanned by edge vectors `u` and `v` from `origin`.
    pub fn add_rectangle(&mut self, origin: [f64; 3], u: [f64; 3], v: [f64; 3]) -> Result<usize, TopologyError> {
        let add = |a: [f64; 3], b: [f64; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
        let pts = [origin, add(origin, u), add(add(origin, u), v), add(origin, v)];
        self.edit_on_part(|m| m.add_polygon_with_part(&pts))
    }

    /// Adds a closed outline as a new face (Line, Rectangle, Circle and Polygon tools).
    pub fn add_polygon(&mut self, points: &[[f64; 3]]) -> Result<usize, TopologyError> {
        self.edit_on_part(|m| m.add_polygon_with_part(points))
    }

    pub fn erase_face(&mut self, face: usize) -> Result<(), TopologyError> {
        self.edit_on_part(|m| Ok(((), m.erase_face_with_part(face)?)))
    }

    /// Line tool: one segment, as one undo step. Returns the face it closed, if it closed one.
    pub fn add_line(&mut self, a: [f64; 3], b: [f64; 3]) -> Result<Option<usize>, TopologyError> {
        self.edit_on_part(|m| m.add_line_with_part(a, b))
    }

    /// A shape's outline (Rectangle, Circle, Polygon, Pie ...) drawn as its lines in one undo step, so it joins and cuts what
    /// is there like lines do: on a face it splits it, or cuts a hole that it fills. Returns the face it made, if any.
    pub fn add_outline(&mut self, points: &[[f64; 3]]) -> Result<Option<usize>, TopologyError> {
        if points.len() < 3 {
            return Err(TopologyError::DegenerateFace(self.mesh.face_count()));
        }
        self.edit_on_part(|m| m.add_outline_with_part(points))
    }

    /// The arc or circle the edge `a`-`b` of the open context belongs to, if any (see [`crate::curve`]).
    pub fn curve_at(&self, a: u32, b: u32) -> Option<crate::curve::Curve> {
        crate::curve::curve_through(&self.mesh.to_mesh(), a, b)
    }

    /// Entity Info on an arc or circle: redraws it with `segments` segments and radius `radius`, as one undo step. Fails
    /// (and changes nothing) once it has been pushed or pulled into walls, as in SketchUp.
    pub fn reshape_curve(&mut self, a: u32, b: u32, segments: usize, radius: f64) -> Result<crate::curve::Curve, String> {
        let mesh = self.mesh.to_mesh();
        let c = crate::curve::curve_through(&mesh, a, b).ok_or("that edge isn't part of an arc or circle")?;
        let mut trial = mesh.clone();
        let made = crate::curve::reshape(&mut trial, &c, segments, radius)?;
        HalfEdgeMesh::from_mesh(&trial).map_err(|e| e.to_string())?;
        self.edit(|m| {
            *m = HalfEdgeMesh::from_mesh(&trial)?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        Ok(made)
    }

    /// Chamfer: the `edges` (vertex pairs of the open context) cut flat, `distance` in from the edge across each face, as one
    /// undo step. Fails, changing nothing, with the reason when an edge cannot be cut (see [`crate::fillet::round_edges`]).
    pub fn chamfer(&mut self, edges: &[[u32; 2]], distance: f64) -> Result<(), String> {
        self.round_edges(edges, distance, crate::fillet::Round::Chamfer)
    }

    /// Fillet: the `edges` rounded with `radius`, the arc in `segments` segments (see [`crate::fillet::FILLET_SEGMENTS`]), the
    /// edges across the strip soft; one undo step. Fails, changing nothing, with the reason when an edge cannot be rounded.
    pub fn fillet(&mut self, edges: &[[u32; 2]], radius: f64, segments: usize) -> Result<(), String> {
        self.round_edges(edges, radius, crate::fillet::Round::Fillet { segments })
    }

    fn round_edges(&mut self, edges: &[[u32; 2]], size: f64, kind: crate::fillet::Round) -> Result<(), String> {
        let before = self.mesh.to_mesh();
        let after = crate::fillet::round_edges(&before, edges, size, kind)?;
        let tol = before.tolerance();
        if crate::inspect::inspect(&before, tol).is_solid() && !crate::inspect::inspect(&after, tol).is_solid() {
            return Err("That wouldn't leave a valid solid because the cut runs into other faces.".into());
        }
        self.edit(|m| {
            *m = HalfEdgeMesh::from_mesh(&after)?;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Trim: the line or edge `a`-`b` of the open context (the click `t` along it, 0 at `a`) cut back to the nearest
    /// crossings either side of the click, the stretch taken as the Eraser takes it (an edge's faces go with it), as one undo
    /// step (see [`crate::trim::trim_line`]). Fails with the reason, changing nothing.
    pub fn trim_line(&mut self, a: u32, b: u32, t: f64) -> Result<(), String> {
        let mut mesh = self.mesh.to_mesh();
        crate::trim::trim_line(&mut mesh, a, b, t)?;
        self.edit(|m| {
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Extend: the line or edge `a`-`b` of the open context lengthened at its end nearest the click (`t` along it, 0 at `a`)
    /// to the first line or edge it meets, as one undo step; drawn as the Line tool draws, it joins what it meets, splits a
    /// face it runs across and closes the face it completes. Fails with the reason, changing nothing.
    pub fn extend_line(&mut self, a: u32, b: u32, t: f64) -> Result<(), String> {
        let (from, to) = crate::trim::extend_target(&self.mesh.to_mesh(), a, b, t)?;
        self.add_line(from, to).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Offset outward: a ring face round face `face`, its outline `outline` (the face's outline moved outward, same way
    /// round) and its hole the face's own outline, so the two share those edges; painted and on the layer as the face is.
    /// One undo step; returns the ring's index.
    /// Fails when the face's edges already border other faces (the ring would make them shared three ways).
    pub fn offset_outward(&mut self, face: usize, outline: &[[f64; 3]]) -> Result<usize, TopologyError> {
        if face >= self.mesh.face_count() {
            return Err(TopologyError::FaceOutOfRange(face));
        }
        self.edit(|m| {
            let mut mesh = m.to_mesh();
            let old: std::collections::HashSet<(u32, u32)> = mesh.all_edges().into_iter().collect();
            let inner: Vec<u32> = mesh.faces[face].iter().rev().copied().collect();
            let ring: Vec<u32> = outline.iter().map(|&p| mesh.add_vertex(p)).collect();
            mesh.faces.push(ring);
            let f = mesh.faces.len() - 1;
            mesh.set_holes(f, vec![inner]);
            let (c, layer) = (mesh.color_of(face), mesh.layer_of(face));
            mesh.set_color(f, c);
            mesh.set_layer(f, layer);
            mesh.layer_new_edges(f, &old);
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(f)
        })
    }

    /// The textures faces can be painted with (`Paint::texture` numbers them).
    pub fn textures(&self) -> &[crate::scene::Texture] {
        &self.scene.textures
    }

    /// Adds a texture (or finds the one from the same file), as one undo step; returns its number.
    pub fn add_texture(&mut self, t: crate::scene::Texture) -> usize {
        if let Some(i) = self.scene.textures.iter().position(|x| x.path == t.path) {
            return i;
        }
        self.edit_scene(|_, s, _| {
            s.textures.push(t);
            Ok(s.textures.len() - 1)
        })
        .unwrap_or(0)
    }

    /// Entity Info on a textured face: the size of one tile of texture `i` (width, height, metres), as one undo step.
    pub fn set_texture_size(&mut self, i: usize, size: [f64; 2]) -> Result<(), TopologyError> {
        if !(size[0] > 0.0 && size[1] > 0.0) {
            return Err(TopologyError::ZeroDistance);
        }
        self.edit_scene(|_, s, _| {
            s.textures.get_mut(i).ok_or_else(nothing)?.size = size;
            Ok(())
        })
    }

    /// Paint Bucket: paints `faces` with `color` (None: back to the default material), as one undo step.
    pub fn paint(&mut self, faces: &[usize], color: Option<crate::Paint>) -> Result<(), TopologyError> {
        self.edit(|m| paint_faces(m, faces, color))
    }

    /// Paint Bucket on a selection: paints `faces` and the groups and components `instances` of the open context with
    /// `color` (None: back to the default material), as one undo step. A group or component painted shows its paint on what
    /// has no colour of its own inside it; what has one keeps it (see [`Instance::paint`]).
    pub fn paint_all(&mut self, faces: &[usize], instances: &[usize], color: Option<Paint>) -> Result<(), TopologyError> {
        if instances.is_empty() {
            return self.paint(faces, color);
        }
        self.edit_scene(|m, s, open| {
            if !faces.is_empty() {
                paint_faces(m, faces, color)?;
            }
            let ctx = s.ctx_mut(open).ok_or_else(nothing)?;
            for &i in instances {
                ctx.instances.get_mut(i).ok_or_else(nothing)?.paint = color;
            }
            Ok(())
        })
    }

    /// Entity Info on a group or component (a texture picked, or Clear): paints instance `i` of the open context `paint`
    /// (None: takes its paint off), as one undo step of its own, never joined to a run of picked colours (none when it has
    /// that paint already).
    pub fn set_instance_paint(&mut self, i: usize, paint: Option<Paint>) -> Result<(), TopologyError> {
        let inst = self.instances().get(i).ok_or_else(nothing)?;
        if inst.paint == paint {
            return Ok(());
        }
        self.edit_scene(|_, s, open| {
            s.ctx_mut(open).and_then(|c| c.instances.get_mut(i)).ok_or_else(nothing)?.paint = paint;
            Ok(())
        })
    }

    /// Entity Info's colour picker on a group or component: paints instance `i` of the open context the plain colour
    /// `color`, as one undo step; colours picked for the same one one after another with nothing done between (a drag in
    /// the picker) are one step together, as a layer's colours are (see [`Model::set_layer_color`]).
    pub fn set_instance_color(&mut self, i: usize, color: [u8; 3]) -> Result<(), TopologyError> {
        let inst = self.instances().get(i).ok_or_else(nothing)?;
        let paint = Some(Paint::from(color));
        if inst.paint != paint {
            let id = inst.id;
            self.color_step(ColorRun::Instance(id), |s, open| {
                if let Some(inst) = s.ctx_mut(open).and_then(|c| c.instances.get_mut(i)) {
                    inst.paint = paint;
                }
            });
        }
        Ok(())
    }

    /// Follow Me: sweeps face `profile` along `path` (points in order; `closed` when it runs round back to its start). The
    /// profile is taken to stand at the path's first point; at every bend the cross-section is mitred (projected onto the
    /// plane halfway between the two directions). An open path gets end caps (the profile's place and the far end); a
    /// closed one makes a ring with no caps. What it makes is on the profile's layer, and the caps keep its paint. One undo
    /// step; returns the end cap's face (or the last face made).
    pub fn follow_me(&mut self, profile: usize, path: &[[f64; 3]], closed: bool) -> Result<usize, TopologyError> {
        self.edit(|m| {
            let mut mesh = m.to_mesh();
            if profile >= mesh.faces.len() {
                return Err(TopologyError::FaceOutOfRange(profile));
            }
            let n = path.len();
            if n < 2 || (closed && n < 3) {
                return Err(TopologyError::InvalidSplit);
            }
            let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let unit = |a: [f64; 3]| {
                let l = dot(a, a).sqrt();
                if l > 0.0 {
                    a.map(|c| c / l)
                } else {
                    a
                }
            };
            // the directions along the path, one per piece (a closed path has one more, back to the start)
            let pieces = if closed { n } else { n - 1 };
            let dirs: Vec<[f64; 3]> = (0..pieces).map(|i| unit(sub(path[(i + 1) % n], path[i]))).collect();
            if dirs.iter().any(|d| dot(*d, *d) < 0.5) {
                return Err(TopologyError::DegenerateFace(profile));
            }
            let (color, layer) = (mesh.color_of(profile), mesh.layer_of(profile));
            let made = mesh.faces.len() - 1;
            let old: std::collections::HashSet<(u32, u32)> = mesh.all_edges().into_iter().collect();
            let (outline, holes) = mesh.remove_face_loops(profile);
            // the profile wound counter-clockwise about the way the path sets off (its holes the other way)
            let pts: Vec<[f64; 3]> = outline.iter().map(|&v| mesh.positions[v as usize]).collect();
            let mut nrm = [0.0f64; 3];
            for i in 0..pts.len() {
                let (p, q) = (pts[i], pts[(i + 1) % pts.len()]);
                nrm[0] += (p[1] - q[1]) * (p[2] + q[2]);
                nrm[1] += (p[2] - q[2]) * (p[0] + q[0]);
                nrm[2] += (p[0] - q[0]) * (p[1] + q[1]);
            }
            let mut loops: Vec<Vec<u32>> = std::iter::once(outline).chain(holes).collect();
            if dot(nrm, dirs[0]) < 0.0 {
                for l in &mut loops {
                    l.reverse();
                }
            }
            // a point carried along direction `d` onto the plane through `at` with normal `mitre`
            let carry = |mesh: &mut Mesh, v: u32, at: [f64; 3], d: [f64; 3], mitre: [f64; 3], denom: f64| {
                let p = mesh.positions[v as usize];
                let t = dot(sub(at, p), mitre) / denom;
                mesh.add_vertex([p[0] + d[0] * t, p[1] + d[1] * t, p[2] + d[2] * t])
            };
            // a closed path has a corner at its start too: the profile is carried onto that corner's mitre plane first
            if closed {
                let d0 = dirs[0];
                let last = dirs[pieces - 1];
                let mitre = unit([last[0] + d0[0], last[1] + d0[1], last[2] + d0[2]]);
                let denom = dot(d0, mitre);
                if denom.abs() < 1e-6 {
                    return Err(TopologyError::DegenerateNormal);
                }
                for l in &mut loops {
                    *l = l.iter().map(|&v| carry(&mut mesh, v, path[0], d0, mitre, denom)).collect();
                }
            }
            // each next cross-section: the last one carried along the piece onto the mitre plane at the next corner
            let mut sections: Vec<Vec<Vec<u32>>> = vec![loops.clone()];
            let corners = if closed { n } else { n - 1 };
            for i in 1..=corners {
                let at = path[i % n];
                let d_in = dirs[i - 1];
                let mitre = if !closed && i == n - 1 {
                    d_in
                } else {
                    unit([d_in[0] + dirs[i % pieces][0], d_in[1] + dirs[i % pieces][1], d_in[2] + dirs[i % pieces][2]])
                };
                let denom = dot(d_in, mitre);
                if denom.abs() < 1e-6 {
                    return Err(TopologyError::DegenerateNormal); // a bend that turns right back
                }
                if closed && i == n {
                    break; // the ring closes onto the first section
                }
                let prev = sections.last().expect("one at least").clone();
                let next: Vec<Vec<u32>> =
                    prev.iter().map(|l| l.iter().map(|&v| carry(&mut mesh, v, at, d_in, mitre, denom)).collect()).collect();
                sections.push(next);
            }
            if closed {
                // the last corner's section is the profile itself, carried round: join back to it
                let first = sections[0].clone();
                sections.push(first);
            }
            // walls along every loop: round the outside, and inside each hole (its loop runs the other way, so they face in)
            for w in sections.windows(2) {
                for (l0, l1) in w[0].iter().zip(&w[1]) {
                    let k = l0.len();
                    for j in 0..k {
                        let (a, b) = (l0[j], l0[(j + 1) % k]);
                        let (a2, b2) = (l1[j], l1[(j + 1) % k]);
                        mesh.faces.push(vec![a, b, b2, a2]);
                    }
                }
            }
            if !closed {
                // caps, with their holes: the start faces back along the path, the end forward
                let rev = |ls: &Vec<Vec<u32>>| -> Vec<Vec<u32>> { ls.iter().map(|l| l.iter().rev().copied().collect()).collect() };
                for mut cap in [rev(&sections[0]), sections.last().expect("two at least").clone()] {
                    let outline = cap.remove(0);
                    mesh.faces.push(outline);
                    let f = mesh.faces.len() - 1;
                    mesh.set_color(f, color);
                    mesh.set_holes(f, cap);
                }
            }
            for f in made..mesh.faces.len() {
                mesh.set_layer(f, layer);
            }
            mesh.layer_new_edges(made, &old);
            *m = HalfEdgeMesh::from_mesh(&mesh)?;
            Ok(m.face_count() - 1)
        })
    }

    /// An open chain of lines (an arc, a freehand stroke) in one undo step. Returns the face it closed, if any.
    pub fn add_polyline(&mut self, points: &[[f64; 3]]) -> Result<Option<usize>, TopologyError> {
        self.edit(|m| {
            let mut made = None;
            for w in points.windows(2) {
                if let Some(f) = m.add_line(w[0], w[1])? {
                    made = Some(f);
                }
            }
            Ok(made)
        })
    }

    pub fn erase_line(&mut self, i: usize) -> Result<(), TopologyError> {
        self.edit(|m| m.erase_line(i))
    }

    /// Erases several faces as one undo step (Delete on a selection). Highest numbers first, so the others keep theirs.
    pub fn erase_faces(&mut self, faces: &[usize]) -> Result<(), TopologyError> {
        let mut faces = faces.to_vec();
        faces.sort_unstable_by(|a, b| b.cmp(a));
        faces.dedup();
        self.edit(|m| faces.iter().try_for_each(|&f| m.erase_face(f)))
    }

    /// Pushes or pulls a face, then merges coplanar faces as SketchUp does (pushing a face of a solid again leaves no seam).
    /// Returns the pushed face's index after the merge (0 when it is gone: pushed flat onto a face with the same corners).
    pub fn push_pull(&mut self, face: usize, distance: f64) -> Result<usize, TopologyError> {
        let (f, welded) = self.edit_on_part(|m| pushed(m, face, distance).map(|(f, welded, part)| ((f, welded), part)))?;
        // a face landed on another has its corners welded onto the corners there: the edges ending at them are known by
        // other ends
        let renamed = self.undo.last().map(|(before, ..)| renamed_by_welds(&before.mesh, &welded)).unwrap_or_default();
        self.rename(renamed);
        Ok(f.unwrap_or(0))
    }

    /// The mesh a push/pull of `face` by `distance` would leave (the live drag's preview), made by the very code the commit runs.
    pub fn push_pull_preview(&self, face: usize, distance: f64) -> Result<HalfEdgeMesh, TopologyError> {
        let mut m = self.mesh.clone();
        pushed(&mut m, face, distance)?;
        Ok(m)
    }

    /// Merges coplanar neighbouring faces (Tools > Merge Coplanar Faces). Returns how many faces went.
    pub fn merge_coplanar(&mut self) -> Result<usize, TopologyError> {
        // nothing to merge: no step is made (an empty one, taken back, would still have cleared Redo)
        let Some(merging) = self.mesh.merge_changes() else {
            return Ok(0);
        };
        let before = self.mesh.face_count();
        self.edit_on_part(|m| {
            let part = m.merge_near(&merging);
            if part.is_none() {
                merge_in_place(m, None, |_| true);
            }
            Ok((before - m.face_count(), part))
        })
    }

    /// Move, Rotate and Scale: puts each of `vertices` where `f` sends it, as one undo step. Faces keep their numbers.
    /// Faces that share some of the vertices but not all of them stretch to follow, as in SketchUp.
    pub fn transform_vertices(&mut self, vertices: &[u32], f: impl Fn([f64; 3]) -> [f64; 3]) -> Result<(), TopologyError> {
        self.edit(|m| {
            for &v in vertices {
                if let Some(p) = m.positions.get_mut(v as usize) {
                    *p = f(*p);
                }
            }
            Ok(())
        })
    }

    pub fn split_face(&mut self, face: usize, a: u32, b: u32) -> Result<usize, TopologyError> {
        self.edit(|m| m.split_face(face, a, b))
    }

    /// Keeps on the step just made the edges it left known by other ends (see [`Renamed`]), so undo and redo follow them too,
    /// and follows them across it now (see [`Model::edges_after`]).
    fn rename(&mut self, renamed: Renamed) {
        if let Some(step) = self.undo.last_mut() {
            step.3 = renamed.clone();
        }
        self.renamed = (self.revision, renamed, false);
    }

    /// The edges and loose lines `ids` named before the last change (each by its ends' identities, see
    /// [`HalfEdgeMesh::edge_id`]), as they are known after it, so a selection follows them (found again with
    /// [`HalfEdgeMesh::edge_indices`]). An edge is known by other ends when a corner of it took another's identity: Mirror in
    /// place welds a flipped corner onto one already there (it is that one) and splits one it flips away from what stays (the
    /// one left behind is new), and Push/Pull welds the corners of a face landed on another onto the corners there. Undone,
    /// such an edge is known by its old ends again, and an edge two were welded into is both of them. Every other edge is
    /// known as it was. Only right after the change (an edit, undo or redo), until anything else changes the model (see
    /// [`Model::revision`]).
    pub fn edges_after(&self, ids: &[[VertexId; 2]]) -> Vec<[VertexId; 2]> {
        use std::collections::{HashMap, HashSet};
        let (at, renamed, undone) = &self.renamed;
        if *at != self.revision || renamed.is_empty() {
            return ids.to_vec();
        }
        if !undone {
            // each where its first pair says
            let mut ahead = HashMap::new();
            for &(was, now) in renamed.iter() {
                ahead.entry(was).or_insert(now);
            }
            return ids.iter().map(|id| ahead.get(id).copied().unwrap_or(*id)).collect();
        }
        // each back to every edge that went to it, and to itself unless it went elsewhere
        let mut back: HashMap<[VertexId; 2], Vec<[VertexId; 2]>> = HashMap::new();
        for &(was, now) in renamed.iter() {
            back.entry(now).or_default().push(was);
        }
        let went: HashSet<[VertexId; 2]> = renamed.iter().map(|&(was, _)| was).collect();
        ids.iter().flat_map(|id| back.get(id).into_iter().flatten().copied().chain((!went.contains(id)).then_some(*id))).collect()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some((prev, state, switch, renamed)) => {
                let now = self.snapshot();
                self.restore(&prev);
                self.renamed = (self.revision, renamed.clone(), true);
                self.redo.push((now, self.state, switch, renamed));
                self.state = state;
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some((next, state, switch, renamed)) => {
                let now = self.snapshot();
                self.restore(&next);
                self.renamed = (self.revision, renamed.clone(), false);
                self.undo.push((now, self.state, switch, renamed));
                self.state = state;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pushing_a_solid_face_again_merges_the_seam() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [3.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let top = m.push_pull(f, 1.0).unwrap();
        let top = m.push_pull(top, 0.5).unwrap();
        assert_eq!(m.mesh().face_count(), 6);
        assert_eq!(m.mesh().vertex_count(), 8);
        assert!((m.mesh().signed_volume() - 9.0).abs() < 1e-4);
        assert_eq!(m.mesh().face_vertices(top).len(), 4);
        // the top can be pushed once more, by its returned index
        m.push_pull(top, -0.5).unwrap();
        assert!((m.mesh().signed_volume() - 6.0).abs() < 1e-4);
        m.undo();
        assert!((m.mesh().signed_volume() - 9.0).abs() < 1e-4, "push and merge are one undo step");
        let state = m.state();
        assert_eq!(m.merge_coplanar().unwrap(), 0);
        assert_eq!(m.state(), state, "merging nothing is no step");
    }

    #[test]
    fn the_state_follows_undo_and_redo() {
        let mut m = Model::new();
        let saved = m.state();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let drawn = m.state();
        assert_ne!(drawn, saved);
        m.undo();
        assert_eq!(m.state(), saved, "undone back to the save: unchanged");
        m.redo();
        assert_eq!(m.state(), drawn);
        m.push_pull(f, 1.0).unwrap();
        m.undo();
        m.undo();
        m.add_rectangle([5.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_ne!(m.state(), saved, "a different edit from the same start is a change");
        assert_ne!(m.state(), drawn);
        assert!(m.push_pull(99, 1.0).is_err());
        let before = m.state();
        assert_eq!(m.state(), before, "a failed edit changes nothing");
    }

    #[test]
    fn draw_pull_undo_redo() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(f, 3.0).unwrap();
        assert_eq!(m.mesh().face_count(), 6);
        assert!((m.mesh().signed_volume() - 12.0).abs() < 1e-4);

        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), 1);
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), 0);
        assert!(!m.undo());

        assert!(m.redo() && m.redo());
        assert_eq!(m.mesh().face_count(), 6);
        assert!(!m.redo());
    }

    #[test]
    fn failed_edit_changes_nothing_and_adds_no_history() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert!(m.push_pull(9, 1.0).is_err());
        assert_eq!(m.mesh().face_count(), 1);
        assert!(m.undo());
        assert!(!m.can_undo());
    }

    #[test]
    fn degenerate_outline_is_rejected_without_a_history_step() {
        let mut m = Model::new();
        assert!(m.add_polygon(&[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]).is_err());
        assert_eq!(m.mesh().face_count(), 0);
        assert!(!m.can_undo());
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.undo();
        m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert!(!m.can_redo());
    }

    #[test]
    fn lines_stay_until_they_close_a_face() {
        let mut m = Model::new();
        assert_eq!(m.add_line([0.0, 0.0, 0.0], [3.0, 0.0, 0.0]).unwrap(), None);
        assert_eq!(m.add_line([3.0, 0.0, 0.0], [3.0, 2.0, 0.0]).unwrap(), None);
        assert_eq!(m.add_line([3.0, 2.0, 0.0], [0.0, 2.0, 0.0]).unwrap(), None);
        assert_eq!(m.mesh().lines.len(), 3, "three loose lines, no face yet");
        assert_eq!(m.mesh().vertex_count(), 4, "corners are shared");
        let face = m.add_line([0.0, 2.0, 0.0], [0.0, 0.0, 0.0]).unwrap().expect("the fourth line closes the face");
        assert!(m.mesh().lines.is_empty(), "the lines became the face's edges");
        assert_eq!(m.mesh().face_normal(face), [0.0, 0.0, 1.0], "a floor faces up");
        m.push_pull(face, 1.0).unwrap();
        assert!((m.mesh().signed_volume() - 6.0).abs() < 1e-4);
        // each line was its own step
        m.undo();
        m.undo();
        assert_eq!(m.mesh().lines.len(), 3);
    }

    #[test]
    fn a_wall_from_lines_and_a_crooked_loop() {
        let mut m = Model::new();
        let pts = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 0.0, 3.0], [0.0, 0.0, 3.0]];
        let mut face = None;
        for i in 0..4 {
            face = m.add_line(pts[i], pts[(i + 1) % 4]).unwrap();
        }
        let n = m.mesh().face_normal(face.unwrap());
        assert!((n[1] + 1.0).abs() < 1e-6, "an upright face looks to the front: {n:?}");

        // four lines that do not lie in one plane stay lines
        let mut m = Model::new();
        let pts = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 1.0], [0.0, 2.0, 0.0]];
        for i in 0..4 {
            assert_eq!(m.add_line(pts[i], pts[(i + 1) % 4]).unwrap(), None);
        }
        assert_eq!(m.mesh().lines.len(), 4);
        assert_eq!(m.mesh().face_count(), 0);
        // the same line twice is one line
        m.add_line([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]).unwrap();
        assert_eq!(m.mesh().lines.len(), 4);
    }

    #[test]
    fn erasing_a_face_leaves_its_edges_and_lines_survive_edits() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.erase_face(f).unwrap();
        assert_eq!(m.mesh().face_count(), 0);
        assert_eq!(m.mesh().lines.len(), 4, "SketchUp keeps the edges");
        // a box elsewhere, pushed (which merges coplanar faces): the lines stay
        let b = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(b, 1.0).unwrap();
        assert_eq!(m.mesh().lines.len(), 4);
        let mesh = m.mesh().to_mesh();
        assert!(mesh.lines.iter().all(|l| l.iter().all(|&v| mesh.positions[v as usize][0] < 2.0)), "still the old square");
        m.erase_line(0).unwrap();
        assert_eq!(m.mesh().lines.len(), 3);
    }

    #[test]
    fn a_line_across_a_face_splits_it() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        // from the middle of one side to the middle of the other: two faces, the sides get a corner each
        m.add_line([1.0, 0.0, 0.0], [1.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 2);
        assert!(m.mesh().lines.is_empty());
        assert_eq!(m.mesh().vertex_count(), 6);
        // corner to corner: a triangle splits off
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.add_line([0.0, 0.0, 0.0], [2.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 2);
        assert!((0..2).all(|f| m.mesh().face_vertices(f).len() == 3));
        // one half pulls up on its own
        let half = (0..2).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        m.push_pull(half, 1.0).unwrap();
        assert!((m.mesh().signed_volume() - 2.0).abs() < 1e-4, "a triangular prism of 2 x 2 / 2 x 1");
    }

    #[test]
    fn crossing_lines_meet() {
        let mut m = Model::new();
        m.add_line([0.0, 1.0, 0.0], [2.0, 1.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().lines.len(), 4, "both lines broke where they cross");
        assert_eq!(m.mesh().vertex_count(), 5);
        // a line ending on another's middle breaks it too
        m.add_line([0.0, 1.0, 0.0], [0.0, 3.0, 0.0]).unwrap();
        m.add_line([-1.0, 2.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().lines.len(), 7);
    }

    #[test]
    fn lines_close_a_face_against_a_face_edge() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.add_line([2.0, 0.0, 0.0], [3.0, 0.0, 0.0]).unwrap();
        m.add_line([3.0, 0.0, 0.0], [3.0, 2.0, 0.0]).unwrap();
        let f = m.add_line([3.0, 2.0, 0.0], [2.0, 2.0, 0.0]).unwrap();
        assert!(f.is_some(), "the square's side closes the new face");
        assert_eq!(m.mesh().face_count(), 2);
        assert!(m.mesh().lines.is_empty());
        // the two faces share the side: pulled together they make one closed box
        let up = m.mesh().to_mesh();
        assert_eq!(up.edges().len(), 7);
    }

    #[test]
    fn pushing_through_a_solid_that_is_not_a_prism_is_refused() {
        // an L: a 3 x 1 x 1 base with a 1 x 1 tower on its left end, up to z = 3
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [3.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(0, 1.0).unwrap();
        m.add_line([1.0, 0.0, 1.0], [1.0, 1.0, 1.0]).unwrap();
        let ups = |m: &Model| (0..m.mesh().face_count()).filter(|&f| m.mesh().face_normal(f) == [0.0, 0.0, 1.0]).collect::<Vec<_>>();
        let x_mid = |m: &Model, f: usize| {
            let vs = m.mesh().face_vertices(f);
            vs.iter().map(|&v| m.mesh().to_mesh().positions[v as usize][0]).sum::<f64>() / vs.len() as f64
        };
        let left = ups(&m).into_iter().find(|&f| x_mid(&m, f) < 1.0).expect("the left half of the top");
        let tower = m.push_pull(left, 2.0).unwrap();
        assert!((m.mesh().signed_volume() - 5.0).abs() < 1e-9);
        let before = m.mesh().to_mesh();
        // down 6: through the base and out of its bottom; an L inside out is no solid
        assert_eq!(m.push_pull(tower, -6.0), Err(TopologyError::PushedThrough));
        assert_eq!(m.mesh().to_mesh(), before, "the model is as it was");
    }

    #[test]
    fn a_push_leaves_lines_drawn_elsewhere() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 2, "the line splits the rectangle");
        let halves: Vec<crate::FaceId> = (0..2).map(|f| m.mesh().face_id(f)).collect();
        let b = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(b, 1.0).unwrap();
        assert_eq!(m.mesh().face_count(), 2 + 6, "the halves stay apart; the pushed rectangle is a box");
        for id in halves {
            assert!(m.mesh().face_index(id).is_some(), "both halves keep their identity");
        }

        // a box whose top is split by a line: pushing a side out leaves the line on the top
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let top = m.push_pull(0, 1.0).unwrap();
        assert_eq!(m.mesh().face_normal(top), [0.0, 0.0, 1.0]);
        m.add_line([1.0, 0.0, 1.0], [1.0, 2.0, 1.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 7);
        let side = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f) == [-1.0, 0.0, 0.0]).unwrap();
        m.push_pull(side, 1.0).unwrap();
        let ups = (0..m.mesh().face_count()).filter(|&f| m.mesh().face_normal(f) == [0.0, 0.0, 1.0]).count();
        // the new strip joins the half beside it (as in SketchUp); the line between the halves stays
        assert_eq!(ups, 2, "the top keeps its line: two faces, not one");
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 6.0).abs() < 1e-9);
    }

    #[test]
    fn a_square_drawn_inside_a_face_becomes_a_hole_that_pushes_in() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
        let top = m.push_pull(0, 2.0).unwrap();
        assert_eq!(m.mesh().face_normal(top), [0.0, 0.0, 1.0]);
        let sq = [[1.0, 1.0, 2.0], [3.0, 1.0, 2.0], [3.0, 3.0, 2.0], [1.0, 3.0, 2.0]];
        let mut inner = None;
        for i in 0..4 {
            inner = m.add_line(sq[i], sq[(i + 1) % 4]).unwrap();
        }
        let inner = inner.expect("the square closed into a face");
        assert!(m.mesh().lines.is_empty());
        assert_eq!(m.mesh().face_vertices(inner).len(), 4);
        assert!((m.mesh().face_normal(inner)[2] - 1.0).abs() < 1e-6, "faces up like the top around it");
        assert!(m.mesh().is_closed(), "still a closed solid");
        assert!((m.mesh().signed_volume() - 32.0).abs() < 1e-3);
        // a true hole in the top: no seams, every edge drawn
        let mesh = m.mesh().to_mesh();
        assert!(mesh.seams.is_empty());
        assert_eq!(mesh.all_edges().len(), mesh.visible_edges().len());
        assert_eq!(mesh.holes.iter().map(Vec::len).sum::<usize>(), 1, "the top has one hole");
        assert_eq!(m.mesh().euler_characteristic(), 2);
        // pushed in by 1: a pocket of 2 x 2 x 1
        m.push_pull(inner, -1.0).unwrap();
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 28.0).abs() < 1e-3, "{}", m.mesh().signed_volume());
    }

    #[test]
    fn a_box_pushed_flat_leaves_the_faces_elsewhere_as_they_were() {
        let mut m = Model::new();
        // a rectangle split in two by a line (the first faces of the model)
        m.add_rectangle([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        assert_eq!((m.mesh().face_count(), m.mesh().edge_count()), (2, 7));
        // a box elsewhere, its top pushed down onto its bottom: the box goes, and nothing else changes
        let f = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let top = m.push_pull(f, 1.0).unwrap();
        m.push_pull(top, -1.0).unwrap();
        assert_eq!((m.mesh().face_count(), m.mesh().edge_count()), (2, 7));
    }

    #[test]
    fn a_bump_pushed_back_into_its_opening_leaves_a_rectangle_drawn_on_another_box_as_it_was() {
        let square = |m: &mut Model, x: f64, z: f64| {
            let sq = [[x + 1.0, 1.0, z], [x + 3.0, 1.0, z], [x + 3.0, 3.0, z], [x + 1.0, 3.0, z]];
            (0..4).fold(None, |made, i| m.add_line(sq[i], sq[(i + 1) % 4]).unwrap().or(made)).expect("the square closed")
        };
        let mut m = Model::new();
        // two boxes, a rectangle drawn on each one's top
        for x in [0.0, 10.0] {
            let f = m.add_rectangle([x, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]).unwrap();
            m.push_pull(f, 2.0).unwrap();
            square(&mut m, x, 2.0);
        }
        let drawn = |m: &Model| (0..m.mesh().face_count()).filter(|&f| m.mesh().has_holes(f)).count();
        assert_eq!((m.mesh().face_count(), drawn(&m)), (14, 2));
        // the second rectangle pulled up and pushed back down: it lands in its opening and closes it, as in SketchUp
        let at = |m: &Model, x: f64, z: f64| {
            m.mesh().pick_face([x, 2.0, 10.0], [0.0, 0.0, -1.0]).filter(|&(_, t)| (t - 10.0 + z).abs() < 1e-9).unwrap().0
        };
        let up = m.push_pull(at(&m, 12.0, 2.0), 0.5).unwrap();
        assert_eq!(m.mesh().face_normal(up), [0.0, 0.0, 1.0]);
        m.push_pull(at(&m, 12.0, 2.5), -0.5).unwrap();
        // the first box's rectangle is still there, its own face in the top's opening
        assert_eq!((m.mesh().face_count(), drawn(&m)), (13, 1));
        assert!(m.mesh().has_holes(at(&m, 0.5, 2.0)));
        assert_eq!(m.mesh().face_vertices(at(&m, 2.0, 2.0)).len(), 4);
        assert!((m.mesh().signed_volume() - 64.0).abs() < 1e-9);
    }

    #[test]
    fn follow_me_sweeps_a_profile_with_a_hole_into_a_tube() {
        let mut m = Model::new();
        // a 2 x 2 square standing in the x = 0 plane, a 1 x 1 hole in it
        m.add_rectangle([0.0; 3], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]).unwrap();
        let inner = m.add_outline(&[[0.0, 0.5, 0.5], [0.0, 1.5, 0.5], [0.0, 1.5, 1.5], [0.0, 0.5, 1.5]]).unwrap().expect("a hole");
        m.erase_face(inner).unwrap();
        let ring = (0..m.mesh().face_count()).find(|&f| m.mesh().has_holes(f)).expect("the ring");
        m.follow_me(ring, &[[0.0, 1.0, 1.0], [3.0, 1.0, 1.0]], false).unwrap();
        assert!(m.mesh().is_closed(), "a closed tube");
        assert!((m.mesh().signed_volume().abs() - 9.0).abs() < 1e-9, "{}", m.mesh().signed_volume());
        assert_eq!(m.mesh().euler_characteristic(), 0, "a tube: one hole right through");
    }

    #[test]
    fn a_window_component_takes_its_opening_along() {
        let mut m = Model::new();
        // a 6 x 3 wall standing in the x-z plane
        m.add_rectangle([0.0; 3], [6.0, 0.0, 0.0], [0.0, 0.0, 3.0]).unwrap();
        // a window drawn on it (a hole and the pane), the pane pushed out 0.1 into a frame
        let pane = m.add_outline(&[[1.0, 0.0, 1.0], [2.0, 0.0, 1.0], [2.0, 0.0, 2.0], [1.0, 0.0, 2.0]]).unwrap().unwrap();
        m.push_pull(pane, 0.1).unwrap();
        let wall = (0..m.mesh().face_count()).find(|&f| m.mesh().has_holes(f)).unwrap();
        let window: Vec<usize> = (0..m.mesh().face_count()).filter(|&f| f != wall).collect();
        let inst = m.make_group(&window, &[], true).unwrap();
        let def = m.instances()[inst].def;
        m.set_glue_cut(def, true, true).unwrap();
        assert!(m.definition(def).unwrap().glue);
        let hole_x = |m: &Model| -> Vec<f64> {
            let mesh = m.mesh().to_mesh();
            let mut xs: Vec<f64> = mesh.holes.iter().flatten().flatten().map(|&v| mesh.positions[v as usize][0]).collect();
            xs.sort_by(f64::total_cmp);
            xs.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
            xs
        };
        assert_eq!(hole_x(&m), vec![1.0, 2.0], "the opening where it was drawn");
        // moved 2 m along the wall: the opening goes with it
        m.transform_all(&[], &[inst], &Xform::translation([2.0, 0.0, 0.0])).unwrap();
        assert_eq!(hole_x(&m), vec![3.0, 4.0]);
        assert_eq!(m.mesh().to_mesh().holes.iter().map(Vec::len).sum::<usize>(), 1, "one opening, not two");
        // erased: the wall is whole again
        m.erase_instances(&[inst]).unwrap();
        assert!(m.mesh().to_mesh().holes.iter().all(|h| h.is_empty()));
    }

    #[test]
    fn solid_tools_on_two_box_groups() {
        // two 2 m cubes as groups, overlapping by 1 m along x
        let two_boxes = || {
            let mut m = Model::new();
            m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
            m.push_pull(0, 2.0).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            let a = m.make_group(&all, &[], false).unwrap();
            let f = m.add_rectangle([1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
            m.push_pull(f, 2.0).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            let b = m.make_group(&all, &[], false).unwrap();
            (m, a, b)
        };
        let volume = |m: &Model, i: usize| {
            let mut mesh = Mesh::new();
            m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut mesh);
            HalfEdgeMesh::from_mesh(&mesh).unwrap().signed_volume()
        };
        let (mut m, a, b) = two_boxes();
        // the first clicked is taken away from the second
        let made = m.solid_tool(a, b, SolidTool::Subtract).unwrap();
        assert_eq!(m.instances().len(), 1);
        assert!((volume(&m, made[0]) - 4.0).abs() < 1e-9);
        assert!(m.undo());
        assert_eq!(m.instances().len(), 2, "one undo step");
        let (mut m, a, b) = two_boxes();
        let made = m.solid_tool(a, b, SolidTool::Split).unwrap();
        let mut v: Vec<f64> = made.iter().map(|&i| volume(&m, i)).collect();
        v.sort_by(f64::total_cmp);
        assert!(v.iter().zip([4.0, 4.0, 4.0]).all(|(x, y)| (x - y).abs() < 1e-9), "{v:?}");
        // loose geometry is no solid group
        let (mut m, a, _) = two_boxes();
        assert!(m.solid_tool(a, a, SolidTool::Union).is_err());
    }

    /// Box groups of the given corner and size (metres), each pushed up from a rectangle on the ground.
    fn box_groups(boxes: &[([f64; 3], [f64; 3])]) -> (Model, Vec<usize>) {
        let mut m = Model::new();
        let mut ids = Vec::new();
        for &(at, size) in boxes {
            let f = m.add_rectangle(at, [size[0], 0.0, 0.0], [0.0, size[1], 0.0]).unwrap();
            m.push_pull(f, size[2]).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            ids.push(m.make_group(&all, &[], false).unwrap());
        }
        (m, ids)
    }

    fn group_solid(m: &Model, i: usize) -> HalfEdgeMesh {
        let mut mesh = Mesh::new();
        m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut mesh);
        HalfEdgeMesh::from_mesh(&mesh).unwrap()
    }

    fn group_volume(m: &Model, i: usize) -> f64 {
        group_solid(m, i).signed_volume()
    }

    #[test]
    fn union_and_intersect_over_three_overlapping_boxes() {
        // A: a 2 m cube at the origin; B: the same, 1 m along x and y; C: 2 x 2 x 1 at (1.5, 0.5). By hand, A and B share
        // 1 x 1 x 2 = 2 m³, A and C 0.5 x 1.5 x 1 = 0.75, B and C 1.5 x 1.5 x 1 = 2.25, all three 0.5 x 1 x 1 = 0.5; so the
        // union is 8 + 8 + 4 - 2 - 0.75 - 2.25 + 0.5 = 15.5 m³ and the intersection 0.5
        let boxes = [([0.0; 3], [2.0; 3]), ([1.0, 1.0, 0.0], [2.0; 3]), ([1.5, 0.5, 0.0], [2.0, 2.0, 1.0])];
        for (tool, want) in [(SolidTool::Union, 15.5), (SolidTool::Intersect, 0.5)] {
            let (mut m, ids) = box_groups(&boxes);
            let made = m.solid_tool_all(&ids, tool).unwrap();
            assert_eq!(m.instances().len(), 1, "{tool:?}: the three went");
            let v = group_volume(&m, made);
            assert!((v - want).abs() < 1e-9, "{tool:?}: {v}");
            assert_eq!(group_solid(&m, made).euler_characteristic(), 2, "{tool:?}: one piece, no hole through it");
            assert!(m.undo());
            assert_eq!(m.instances().len(), 3, "{tool:?}: one undo step");
        }
    }

    #[test]
    fn intersect_over_several_needs_a_part_all_of_them_share() {
        // A and B overlap, B and C overlap, A and C are 0.5 m apart: nothing is in all three
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0; 3]), ([1.0, 0.0, 0.0], [2.0; 3]), ([2.5, 0.0, 0.0], [2.0; 3])]);
        let state = m.state();
        let err = m.solid_tool_all(&ids, SolidTool::Intersect).unwrap_err();
        assert!(err.contains("all the solids share"), "{err}");
        assert_eq!((m.instances().len(), m.state()), (3, state), "nothing changed");
        // two of them that overlap are fine
        let made = m.solid_tool_all(&ids[..2], SolidTool::Intersect).unwrap();
        assert!((group_volume(&m, made) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn subtract_trim_and_split_take_two_solids_one_after_the_other() {
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0; 3]), ([1.0, 0.0, 0.0], [2.0; 3]), ([1.5, 0.0, 0.0], [2.0; 3])]);
        let state = m.state();
        for tool in [SolidTool::Subtract, SolidTool::Trim, SolidTool::Split] {
            assert!(!tool.takes_many());
            for members in [&ids[..], &ids[..2]] {
                let err = m.solid_tool_all(members, tool).unwrap_err();
                assert!(err.starts_with("choose two solids"), "{tool:?}: {err}");
            }
        }
        assert_eq!((m.instances().len(), m.state()), (3, state), "nothing changed");
        assert!([SolidTool::OuterShell, SolidTool::Union, SolidTool::Intersect].iter().all(|t| t.takes_many()));
    }

    #[test]
    fn only_intersect_explains_an_empty_result_by_what_the_solids_share() {
        // solids that do not overlap still join, so an empty join or shell is no matter of sharing (the operation failed)
        for all in [false, true] {
            let why = SolidTool::Intersect.empty_result(all);
            assert!(why.contains(if all { "share" } else { "overlap" }), "{why}");
            assert_eq!(why.contains("all the solids"), all, "{why}");
            for tool in [SolidTool::OuterShell, SolidTool::Union, SolidTool::Subtract, SolidTool::Trim, SolidTool::Split] {
                assert_eq!(tool.empty_result(all), "nothing would be left", "{tool:?}");
            }
        }
    }

    #[test]
    fn outer_shell_over_three_overlapping_boxes() {
        // 2 m cubes at x = 0, 1 and 2: each overlaps the next by 1 m, the first and last only touch along a face
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0; 3]), ([1.0, 0.0, 0.0], [2.0; 3]), ([2.0, 0.0, 0.0], [2.0; 3])]);
        let made = m.solid_tool_all(&ids, SolidTool::OuterShell).unwrap();
        assert_eq!(m.instances().len(), 1);
        // one 4 x 2 x 2 bar
        assert!((group_volume(&m, made) - 16.0).abs() < 1e-9);
        assert!(m.undo());
        assert_eq!(m.instances().len(), 3, "one undo step");
        assert!(m.redo());
        assert_eq!(m.instances().len(), 1);
    }

    #[test]
    fn outer_shell_over_a_chain_where_only_neighbours_touch() {
        // A (x 0..2) and B (1..3) overlap, B and C (2.5..4.5) overlap, A and C are 0.5 m apart: one 4.5 x 2 x 2 bar;
        // the order of picking does not matter
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0; 3]), ([1.0, 0.0, 0.0], [2.0; 3]), ([2.5, 0.0, 0.0], [2.0; 3])]);
        let made = m.solid_tool_all(&[ids[2], ids[0], ids[1]], SolidTool::OuterShell).unwrap();
        assert_eq!(m.instances().len(), 1);
        assert!((group_volume(&m, made) - 18.0).abs() < 1e-9);
    }

    #[test]
    fn outer_shell_keeps_disjoint_solids_as_pieces_of_one_group() {
        // two cubes far apart: SketchUp keeps them as separate pieces of one shell
        let (mut m, ids) = box_groups(&[([0.0; 3], [1.0; 3]), ([5.0, 0.0, 0.0], [2.0; 3]), ([0.0, 5.0, 0.0], [1.0; 3])]);
        let made = m.solid_tool_all(&ids, SolidTool::OuterShell).unwrap();
        assert_eq!(m.instances().len(), 1);
        assert!((group_volume(&m, made) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn a_selection_of_several_needs_two_solids_and_names_non_solids() {
        for tool in [SolidTool::OuterShell, SolidTool::Union, SolidTool::Intersect] {
            let (mut m, ids) = box_groups(&[([0.0; 3], [1.0; 3]), ([0.5, 0.0, 0.0], [1.0; 3])]);
            assert!(m.solid_tool_all(&[ids[0]], tool).is_err(), "{tool:?}");
            assert!(m.solid_tool_all(&[ids[0], ids[0]], tool).is_err(), "{tool:?}: the same group twice is one");
            assert!(m.solid_tool_all(&[], tool).is_err(), "{tool:?}");
            // two is still fine
            assert!(m.solid_tool_all(&ids, tool).is_ok(), "{tool:?}");
            // an open surface (a lone face, grouped) is no solid: it is named, and nothing changes
            let (mut m, ids) = box_groups(&[([0.0; 3], [1.0; 3]), ([0.5, 0.0, 0.0], [1.0; 3])]);
            let f = m.add_rectangle([9.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            let g = m.make_group(&[f], &[], false).unwrap();
            let name = m.definition(m.instances()[g].def).unwrap().name.clone();
            let state = m.state();
            let err = m.solid_tool_all(&[ids[0], ids[1], g], tool).unwrap_err();
            assert!(err.contains(&format!("{name} isn't a closed solid")), "{tool:?}: {err}");
            assert_eq!((m.instances().len(), m.state()), (3, state), "{tool:?}: nothing changed");
        }
    }

    #[test]
    fn sandbox_ground_stamped_and_draped() {
        let mut m = Model::new();
        let t = m.sandbox_from_scratch([0.0; 3], [10.0, 10.0, 0.0], 1.0).unwrap();
        // a 2 x 2 x 1 box group standing 1 m up, over the middle
        let f = m.add_rectangle([4.3, 4.3, 1.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let o = m.make_group(&all, &[], false).unwrap();
        let ground = |m: &Model| {
            let mut g = Mesh::new();
            m.scene.flatten_instance(&m.instances()[t], &Xform::IDENTITY, &mut g);
            g
        };
        m.sandbox_onto(t, o, false, 1.0).unwrap();
        let g = ground(&m);
        assert!((crate::sandbox::height_at(&g, [5.3, 5.3]).unwrap() - 1.0).abs() < 1e-9, "flat at the box foot");
        assert_eq!(crate::sandbox::height_at(&g, [0.5, 0.5]), Some(0.0), "untouched far off");
        let lines_before = ground(&m).lines.len() + ground(&m).faces.len();
        m.sandbox_onto(t, o, true, 0.0).unwrap();
        assert!(ground(&m).lines.len() + ground(&m).faces.len() > lines_before, "the box's outline laid on the ground");
        // one undo takes the drape back, another the stamp
        assert!(m.undo() && m.undo());
        assert_eq!(crate::sandbox::height_at(&ground(&m), [5.0, 5.0]), Some(0.0));
    }

    #[test]
    fn a_dynamic_component_sized_by_its_attributes() {
        use crate::dynamic::Attribute;
        let a = |n: &str, f: &str| Attribute { name: n.into(), formula: f.into(), label: None };
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(0, 1.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let i = m.make_group(&all, &[], true).unwrap();
        let def = m.instances()[i].def;
        let size = |m: &Model| {
            let mut mesh = Mesh::new();
            m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut mesh);
            let (lo, hi) = mesh.bounds().unwrap();
            ([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]], lo)
        };
        m.set_attributes(def, vec![a("Width", "2"), a("LenX", "=Width"), a("onClick", "ALTER(\"Width\", 2, 3)")]).unwrap();
        let (s, _) = size(&m);
        assert!((s[0] - 2.0).abs() < 1e-9 && (s[1] - 1.0).abs() < 1e-9, "{s:?}");
        assert!(m.interact(i).unwrap());
        assert!((size(&m).0[0] - 3.0).abs() < 1e-9, "clicked: 3 m");
        let mut attrs = m.attributes(def).to_vec();
        attrs.push(a("X", "5"));
        m.set_attributes(def, attrs).unwrap();
        assert!((size(&m).1[0] - 5.0).abs() < 1e-9, "moved to x = 5");
        // a bad formula changes nothing
        assert!(m.set_attributes(def, vec![a("LenX", "=Nope*2")]).is_err());
        assert!((size(&m).0[0] - 3.0).abs() < 1e-9);
        assert_eq!(m.attribute_values(i).unwrap()["width"].num(), 3.0);
    }

    #[test]
    fn options_changed_on_one_copy_leave_the_other_copies_as_they_were() {
        use crate::dynamic::Attribute;
        let a = |n: &str, f: &str| Attribute { name: n.into(), formula: f.into(), label: (n == "Width").then_some("Width".into()) };
        let (mut m, i, def) = cube_component();
        m.set_attributes(def, vec![a("Width", "1"), a("LenX", "=Width"), a("onClick", "ALTER(\"Width\", 1, 2)")]).unwrap();
        let j = m.copy_instances(&[i], &Xform::translation([3.0, 0.0, 0.0])).unwrap()[0];
        let width = |m: &Model, k: usize| {
            let mut mesh = Mesh::new();
            m.scene.flatten_instance(&m.instances()[k], &Xform::IDENTITY, &mut mesh);
            let (lo, hi) = mesh.bounds().unwrap();
            hi[0] - lo[0]
        };
        assert_eq!(m.instances()[j].def, def, "copies share their component");
        let defs = m.scene.defs.len();
        // Component Options on the copy: it gets a component of its own, the first keeps 1 m
        m.set_copy_attributes(j, vec![a("Width", "2.5"), a("LenX", "=Width"), a("onClick", "ALTER(\"Width\", 1, 2)")]).unwrap();
        assert!((width(&m, j) - 2.5).abs() < 1e-9 && (width(&m, i) - 1.0).abs() < 1e-9);
        assert_eq!(m.scene.defs.len(), defs + 1);
        let own = m.instances()[j].def;
        assert_ne!(own, def);
        assert_eq!(
            m.scene.defs[own].name,
            format!("{}#2", m.scene.defs[def].name.rsplit_once('#').map(|p| p.0).unwrap_or(&m.scene.defs[def].name))
        );
        // now alone in its component, it changes in place
        m.set_copy_attributes(j, vec![a("Width", "3"), a("LenX", "=Width")]).unwrap();
        assert_eq!((m.instances()[j].def, m.scene.defs.len()), (own, defs + 1));
        // Interact on the first: only it turns to 2 m
        let k = m.copy_instances(&[i], &Xform::translation([0.0, 3.0, 0.0])).unwrap()[0];
        assert!(m.interact(i).unwrap());
        assert!((width(&m, i) - 2.0).abs() < 1e-9 && (width(&m, k) - 1.0).abs() < 1e-9 && (width(&m, j) - 3.0).abs() < 1e-9);
        // each change one undo step, a bad one none
        let before = m.scene.defs.len();
        assert!(m.set_copy_attributes(k, vec![a("LenX", "=Nope")]).is_err());
        assert_eq!(m.scene.defs.len(), before);
        assert!(m.undo());
        assert!((width(&m, i) - 1.0).abs() < 1e-9 && m.instances()[i].def == def);
    }

    /// A 1 m cube made a component; returns the model, its instance and its definition.
    fn cube_component() -> (Model, usize, usize) {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(0, 1.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let i = m.make_group(&all, &[], true).unwrap();
        let def = m.instances()[i].def;
        (m, i, def)
    }

    /// The section plane each instance's pieces are cut by (see `Piece::cut`), by instance of the open context.
    fn cuts(m: &mut Model) -> Vec<Vec<Option<Section>>> {
        m.with_part_pieces(|inside, _| inside.iter().map(|(_, pieces)| pieces.iter().map(|p| p.cut).collect()).collect())
    }

    #[test]
    fn a_section_plane_placed_in_an_open_group_cuts_only_that_group_and_comes_out_when_it_is_exploded() {
        // two cubes, each a group of its own: the second's origin is 3 m along x
        let mut m = Model::new();
        for x in [0.0, 3.0] {
            let f = m.add_rectangle([x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            m.make_group(&all, &[], false).unwrap();
        }
        m.open(1).unwrap();
        let plane = Section { point: [3.5, 0.5, 0.5], normal: [1.0, 0.0, 0.0], active: true };
        m.edit_sections(|s| s.push(plane));
        assert_eq!(m.sections(), vec![plane], "shown where it was placed");
        assert_eq!(m.cut_around(), Some(plane), "it cuts the open group's own faces");
        let def = m.document().root.instances[1].def;
        assert_eq!(m.document().defs[def].sections[0].point, [0.5, 0.5, 0.5], "kept in the group's own coordinates");
        m.close();
        assert!(m.sections().is_empty() && m.notes().cutting().is_none(), "the model's own planes are not the group's");
        assert_eq!(m.cut_around(), None);
        assert_eq!(cuts(&mut m), vec![vec![None], vec![Some(plane)]], "the other group is not cut");
        // moved, the group takes its plane with it
        m.transform_instances(&[1], &Xform::translation([0.0, 2.0, 0.0])).unwrap();
        assert_eq!(cuts(&mut m)[1][0].map(|s| s.point), Some([3.5, 2.5, 0.5]));
        m.undo();
        // exploded, its plane is the model's, still cutting (the model had none cutting)
        m.explode(1).unwrap();
        assert_eq!(m.notes().sections, vec![plane]);
        assert_eq!(cuts(&mut m), vec![vec![None]]);
        m.undo();
        assert_eq!(cuts(&mut m)[1], vec![Some(plane)], "one undo step");
    }

    #[test]
    fn create_group_from_slice_makes_a_group_of_the_lines_the_plane_cuts() {
        let (mut m, _, _) = cube_component();
        // a loose box beside the component, and a plane across both at a quarter of the way up
        let f = m.add_rectangle([3.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        m.edit_sections(|s| crate::scene::add_section(s, [0.0, 0.0, 0.25], [0.0, 0.0, 1.0]));
        let state = m.state();
        let g = m.group_from_slice(0).unwrap();
        let mut slice = Mesh::new();
        let doc = m.document();
        doc.flatten_instance(&doc.root.instances[g], &Xform::IDENTITY, &mut slice);
        assert_eq!((slice.lines.len(), slice.positions.len(), slice.faces.len()), (8, 8, 0), "a square round each, corners shared");
        assert!(slice.positions.iter().all(|p| (p[2] - 0.25).abs() < 1e-12));
        assert_eq!(m.mesh().face_count(), 6, "the loose box is left as it was");
        m.undo();
        assert_eq!(m.state(), state, "one undo step");
        // a plane past everything slices nothing, and nothing is made
        m.edit_sections(|s| crate::scene::add_section(s, [0.0, 0.0, 5.0], [0.0, 0.0, 1.0]));
        let before = m.document();
        assert!(m.group_from_slice(1).is_err());
        assert_eq!(m.document(), before);
    }

    #[test]
    fn a_section_plane_in_a_component_cuts_every_copy_where_it_is_placed() {
        let (mut m, i, _) = cube_component();
        m.copy_instances(&[i], &Xform::translation([2.0, 0.0, 0.0])).unwrap();
        m.open(i).unwrap();
        m.edit_sections(|s| s.push(Section { point: [0.0, 0.0, 0.25], normal: [0.0, 0.0, 1.0], active: true }));
        m.close();
        let cut = cuts(&mut m);
        assert_eq!(cut.len(), 2);
        for c in cut {
            assert_eq!(c[0].map(|s| (s.point[2], s.normal)), Some((0.25, [0.0, 0.0, 1.0])));
        }
        // stopped from cutting, it is still there and cuts nothing
        m.open(i).unwrap();
        m.edit_sections(|s| s[0].active = false);
        assert_eq!(m.sections().len(), 1);
        m.close();
        assert_eq!(cuts(&mut m), vec![vec![None], vec![None]]);
    }

    #[test]
    fn an_undo_step_shares_what_the_edit_did_not_change() {
        let (mut m, i, _) = cube_component();
        m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let steps = m.undo.len();
        m.edit_notes(|n| n.guides.push(crate::scene::Guide::Point([0.0; 3])));
        m.transform_instances(&[i], &Xform::translation([0.0, 3.0, 0.0])).unwrap();
        m.add_rectangle([9.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let s = |k: usize| &m.undo[steps + k].0;
        // the step before a notes edit and the one before the move: the geometry and the definitions are the same copies
        assert!(Arc::ptr_eq(&s(0).mesh, &s(1).mesh) && Arc::ptr_eq(&s(0).defs[0], &s(1).defs[0]));
        assert!(!Arc::ptr_eq(&s(0).notes, &s(1).notes), "the notes are what changed");
        // a moved group is the instance list alone: no mesh, no definition copied
        assert!(Arc::ptr_eq(&s(1).mesh, &s(2).mesh) && Arc::ptr_eq(&s(1).defs[0], &s(2).defs[0]));
        assert!(!Arc::ptr_eq(&s(1).root_instances, &s(2).root_instances));
        // a step that fails leaves the model and the history as they were, and the next one still shares
        let before = m.document();
        let depth = m.undo.len();
        assert!(m.push_pull(99, 1.0).is_err());
        assert_eq!((m.document(), m.undo.len()), (before.clone(), depth));
        m.edit_notes(|n| n.guides.clear());
        assert!(Arc::ptr_eq(&m.undo[depth].0.defs[0], &m.undo[depth - 1].0.defs[0]));
        // a rectangle drawn copied the mesh it changed and not the group's definition
        assert!(!Arc::ptr_eq(&m.undo[depth].0.mesh, &m.undo[depth - 1].0.mesh));
        assert!(m.undo());
        // each step puts the model back as it was
        for _ in 0..3 {
            assert!(m.undo());
        }
        assert_eq!(m.mesh().face_count(), 1, "back to the one loose rectangle");
        for _ in 0..3 {
            assert!(m.redo());
        }
        assert_eq!(m.document(), before);
    }

    /// A flat sheet of `n` x `n` square faces 1 apart.
    fn sheet(n: u32) -> Mesh {
        let mut m = Mesh::new();
        for j in 0..=n {
            for i in 0..=n {
                m.add_vertex([i as f64, j as f64, 0.0]);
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

    #[test]
    fn an_edit_inside_a_big_group_keeps_for_undo_only_the_chunks_of_the_geometry_it_changed() {
        let mut m = Model::new();
        let g = m.place_group(&sheet(100), false).unwrap();
        m.open(g).unwrap();
        let whole = KeptMesh::keep(m.mesh(), None).bytes_apart_from(&KeptMesh::keep(&HalfEdgeMesh::default(), None));
        let (start, steps) = (m.document(), m.undo.len());
        let face = |m: &Model, x: f64, y: f64| m.mesh().pick_face([x, y, 10.0], [0.0, 0.0, -1.0]).unwrap().0;
        type Edit<'a> = &'a dyn Fn(&mut Model);
        let edits: [(&str, Edit); 8] = [
            ("paint", &|m| m.paint(&[face(m, 20.5, 20.5)], Some([200, 40, 30].into())).unwrap()),
            ("push/pull", &|m| {
                m.push_pull(face(m, 50.5, 50.5), 1.0).unwrap();
            }),
            ("a line across a face", &|m| {
                m.add_line([70.5, 30.0, 0.0], [70.5, 31.0, 0.0]).unwrap();
            }),
            ("a line into a face", &|m| {
                m.add_line([30.5, 70.0, 0.0], [30.5, 70.5, 0.0]).unwrap();
            }),
            ("a rectangle in a face", &|m| {
                m.add_outline(&[[60.2, 60.2, 0.0], [60.8, 60.2, 0.0], [60.8, 60.6, 0.0], [60.2, 60.6, 0.0]]).unwrap();
            }),
            ("hide", &|m| {
                m.hide(&[face(m, 40.5, 40.5)], &[], &[]).unwrap();
            }),
            ("erase", &|m| m.erase_face(face(m, 80.5, 80.5)).unwrap()),
            ("move a corner", &|m| {
                let v = m.mesh().positions.iter().position(|&p| p == [10.0, 90.0, 0.0]).unwrap() as u32;
                m.transform_vertices(&[v], |p| [p[0], p[1], 0.5]).unwrap();
            }),
        ];
        for (name, edit) in edits {
            edit(&mut m);
            // the next step holds the model after the edit: what it holds apart from the step before is what the edit changed
            m.edit_notes(|n| n.guides.push(crate::scene::Guide::Point([0.0; 3])));
            let k = m.undo.len() - 1;
            let changed = m.undo[k].0.mesh.bytes_apart_from(&m.undo[k - 1].0.mesh);
            assert!(changed * 8 < whole, "{name}: {changed} bytes of {whole} copied");
        }
        assert_eq!(
            (m.mesh().face_count(), m.mesh().lines.len()),
            (10_000 + 4 + 1 + 1 - 1, 1),
            "the push's walls, the line's half, the rectangle, the face erased; the line into a face"
        );
        let end = m.document();
        while m.undo.len() > steps {
            m.undo();
        }
        assert_eq!(m.document(), start);
        while m.redo() {}
        assert_eq!(m.document(), end);
    }

    #[test]
    fn hidden_copies_and_material_as_a_dynamic_component_draws_them() {
        use crate::dynamic::Attribute;
        let a = |n: &str, f: &str| Attribute { name: n.into(), formula: f.into(), label: None };
        let (mut m, i, def) = cube_component();
        let drawn = |m: &Model| {
            let mut mesh = Mesh::new();
            m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut mesh);
            mesh
        };
        // Hidden follows its formula
        m.set_attributes(def, vec![a("Width", "1"), a("Hidden", "=Width>2")]).unwrap();
        assert_eq!(drawn(&m).faces.len(), 6);
        m.set_attributes(def, vec![a("Width", "3"), a("Hidden", "=Width>2")]).unwrap();
        assert_eq!(drawn(&m).faces.len(), 0, "hidden");
        assert_eq!(m.scene.flatten().faces.len(), 0, "and not exported either");
        // Copies: two more, each placed by X with COPY = 1, 2
        m.set_attributes(def, vec![a("Copies", "2"), a("X", "=COPY*1.5")]).unwrap();
        let mesh = drawn(&m);
        assert_eq!(mesh.faces.len(), 18, "the copy and two more");
        let (lo, hi) = mesh.bounds().unwrap();
        assert!(lo[0].abs() < 1e-9 && (hi[0] - 4.0).abs() < 1e-9, "at x = 0, 1.5 and 3: {lo:?} {hi:?}");
        assert_eq!(m.instances()[i].xf.origin()[0], 0.0, "the copy itself is where COPY = 0 puts it");
        // Material paints what is unpainted; a painted face keeps its paint
        m.set_attributes(def, vec![a("Material", "red")]).unwrap();
        let mesh = drawn(&m);
        let red = crate::dynamic::parse_color("red").unwrap();
        assert!((0..mesh.faces.len()).all(|f| mesh.color_of(f).map(|p| p.rgb) == Some(red)));
        m.set_attributes(def, vec![a("Material", "#00ff00"), a("Copies", "=-3")]).unwrap();
        let mesh = drawn(&m);
        assert_eq!(mesh.faces.len(), 6, "fewer than none is none");
        assert_eq!(mesh.color_of(0).map(|p| p.rgb), Some([0, 255, 0]));
        // a formula that goes wrong is refused, and the component stays as it was
        assert!(m.set_attributes(def, vec![a("Hidden", "=Nope")]).is_err());
        assert_eq!(drawn(&m).faces.len(), 6);
    }

    #[test]
    fn a_component_inside_another_reads_its_parent() {
        use crate::dynamic::Attribute;
        let a = |n: &str, f: &str| Attribute { name: n.into(), formula: f.into(), label: None };
        let (mut m, inner_i, inner) = cube_component();
        let outer_i = m.make_group(&[], &[inner_i], true).unwrap();
        let outer = m.instances()[outer_i].def;
        m.set_attributes(outer, vec![a("Width", "3")]).unwrap();
        m.open(outer_i).unwrap();
        m.set_attributes(inner, vec![a("LenX", "=Parent!Width"), a("Copies", "=Parent!Width-2"), a("X", "=COPY*4")]).unwrap();
        assert_eq!(m.attribute_values(0).unwrap()["lenx"].num(), 3.0, "the parent's Width");
        m.close();
        let mut mesh = Mesh::new();
        m.scene.flatten_instance(&m.instances()[outer_i], &Xform::IDENTITY, &mut mesh);
        assert_eq!(mesh.faces.len(), 12, "Width 3: one copy more");
        let (lo, hi) = mesh.bounds().unwrap();
        assert!((hi[0] - lo[0] - 7.0).abs() < 1e-9, "3 m wide, the copy 4 m on: {lo:?} {hi:?}");
        assert_eq!(crate::dynamic::parse_color("12, 200, 7"), Some([12, 200, 7]));
        assert_eq!(crate::dynamic::parse_color("rgb(1,2,3)"), Some([1, 2, 3]));
        assert_eq!(crate::dynamic::parse_color("#abc"), Some([170, 187, 204]));
        assert_eq!(crate::dynamic::parse_color("no colour"), None);
    }

    #[test]
    fn paint_stays_on_its_face_through_edits() {
        let red = Some(crate::Paint::from([200, 40, 30]));
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.paint(&[f], red).unwrap();
        // a line across splits it: both halves red
        m.add_line([1.0, 0.0, 0.0], [1.0, 2.0, 0.0]).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!((0..2).filter(|&i| mesh.color_of(i) == red).count(), 2);
        // pushed up: the top stays red, the new walls are unpainted
        let top = m.push_pull(0, 1.0).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.color_of(top), red);
        assert!((0..mesh.faces.len()).any(|i| mesh.color_of(i).is_none()));
        // undo takes the paint back too
        m.undo();
        m.undo();
        m.undo();
        assert_eq!(m.mesh().to_mesh().color_of(0), None);
    }

    #[test]
    fn follow_me_along_a_line_and_round_a_corner() {
        // a 1 x 1 square standing in the YZ plane at the origin, swept 3 m along +X: a 3 m bar
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        m.follow_me(f, &[[0.0; 3], [3.0, 0.0, 0.0]], false).unwrap();
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 3.0).abs() < 1e-4, "{}", m.mesh().signed_volume());
        // with a right-angle bend: 3 m out, then 2 m along +Y, mitred at the corner
        let mut m = Model::new();
        let f = m.add_rectangle([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        m.follow_me(f, &[[0.0, 0.5, 0.0], [3.0, 0.5, 0.0], [3.0, 2.5, 0.0]], false).unwrap();
        assert!(m.mesh().is_closed());
        assert!((m.mesh().signed_volume() - 5.0).abs() < 1e-3, "{}", m.mesh().signed_volume());
    }

    #[test]
    fn follow_me_round_a_closed_path_makes_a_ring() {
        // a small square profile at the edge of a square path: a square frame with no caps
        let mut m = Model::new();
        let f = m.add_rectangle([0.0, -0.5, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        let path = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]];
        m.follow_me(f, &path, true).unwrap();
        assert!(m.mesh().is_closed());
        assert_eq!(m.mesh().euler_characteristic(), 0, "a ring (a torus)");
        assert!((m.mesh().signed_volume().abs() - 16.0).abs() < 1e-3, "{}", m.mesh().signed_volume());
    }

    /// A 2 x 1 x 1 box at (x, 0, 0), every face of it.
    fn box_at(m: &mut Model, x: f64) -> Vec<usize> {
        let before = m.mesh().face_count();
        let f = m.add_rectangle([x, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        (before..m.mesh().face_count()).collect()
    }

    fn volume(mesh: &Mesh) -> f64 {
        HalfEdgeMesh::from_mesh(mesh).unwrap().signed_volume()
    }

    #[test]
    fn a_group_keeps_its_box_apart_and_moves_whole() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let g = m.make_group(&faces, &[], false).unwrap();
        assert_eq!(m.mesh().face_count(), 0, "the faces went into the group");
        assert_eq!(m.instances().len(), 1);
        assert_eq!(m.instance_world(g).unwrap().origin(), [0.0, 0.0, 0.0]);
        let flat = m.flatten();
        assert!((volume(&flat) - 2.0).abs() < 1e-4);
        m.transform_instances(&[g], &Xform::translation([5.0, 0.0, 0.0])).unwrap();
        let (lo, hi) = m.flatten().bounds().unwrap();
        assert_eq!((lo[0], hi[0]), (5.0, 7.0));
        m.undo();
        m.undo();
        assert_eq!(m.mesh().face_count(), 6, "undo brings the loose box back");
        assert!(m.instances().is_empty());
    }

    #[test]
    fn components_share_an_edit_and_groups_do_not() {
        for component in [true, false] {
            let mut m = Model::new();
            let faces = box_at(&mut m, 0.0);
            let c = m.make_group(&faces, &[], component).unwrap();
            let copy = m.copy_instances(&[c], &Xform::translation([3.0, 0.0, 0.0])).unwrap()[0];
            assert_ne!(c, copy);
            // open the first, pull its top up by 1, close it
            m.open(c).unwrap();
            assert_eq!(m.open_depth(), 1);
            let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
            m.push_pull(top, 1.0).unwrap();
            assert!((m.flatten().bounds().unwrap().1[2] - 2.0).abs() < 1e-5);
            m.close();
            assert_eq!(m.open_depth(), 0);
            let total = volume(&{
                let mut one = Mesh::new();
                for (_, part) in m.parts().0 {
                    one.append(&part);
                }
                one
            });
            let want = if component { 8.0 } else { 6.0 };
            assert!((total - want).abs() < 1e-3, "component {component}: volume {total}");
        }
    }

    #[test]
    fn a_group_inside_a_group_and_explode() {
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let ga = m.make_group(&a, &[], false).unwrap();
        let b = box_at(&mut m, 4.0);
        // the second box and the first group together become one outer group
        let outer = m.make_group(&b, &[ga], false).unwrap();
        assert_eq!(m.instances().len(), 1);
        assert_eq!(m.definition(m.instances()[outer].def).unwrap().ctx.instances.len(), 1);
        assert!((volume(&m.flatten()) - 4.0).abs() < 1e-3);
        // inside the outer group: the inner one is an instance there, the outer's own box is the mesh
        m.open(outer).unwrap();
        assert_eq!(m.mesh().face_count(), 6);
        assert_eq!(m.instances().len(), 1);
        assert_eq!(m.open_names(), vec!["Group#2".to_string()]);
        let (lo, _) = m.mesh().to_mesh().bounds().unwrap();
        assert_eq!(lo[0], 4.0, "the inside is shown where it stands");
        m.close();
        m.explode(outer).unwrap();
        assert_eq!(m.mesh().face_count(), 6, "the outer box is loose again");
        assert_eq!(m.instances().len(), 1, "and the inner group is at the top");
        assert!((volume(&m.flatten()) - 4.0).abs() < 1e-3);
        assert_eq!(m.document().defs.len(), 1, "the exploded definition is gone");
    }

    #[test]
    fn an_edit_inside_a_group_undoes_back_inside() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let g = m.make_group(&faces, &[], false).unwrap();
        m.transform_instances(&[g], &Xform::translation([0.0, 0.0, 2.0])).unwrap();
        m.open(g).unwrap();
        let (lo, _) = m.mesh().to_mesh().bounds().unwrap();
        assert!((lo[2] - 2.0).abs() < 1e-6);
        m.add_rectangle([0.0, 0.0, 2.0], [0.5, 0.0, 0.0], [0.0, -0.5, 0.0]).unwrap();
        m.close();
        m.undo();
        assert_eq!(m.open_depth(), 1, "undo goes back to where the edit was made");
        assert_eq!(m.mesh().face_count(), 6);
        m.close();
        assert!(m.copy_faces(&[], &Xform::IDENTITY).is_ok());
    }

    #[test]
    fn copying_loose_faces_with_move() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.copy_faces(&[f], &Xform::translation([1.0, 0.0, 0.0])).unwrap();
        assert_eq!(m.mesh().face_count(), 2);
        assert_eq!(m.mesh().vertex_count(), 6, "the copy shares the edge it touches");
    }

    #[test]
    fn a_part_takes_the_face_it_is_made_from_and_changes_as_one_step() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.05, 0.0]).unwrap();
        let faces_before = m.mesh().to_mesh().faces.len();
        let mut part_faces = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.1, 0.05, 0.0]] {
            part_faces.add_vertex(p);
        }
        part_faces.add_face(vec![0, 1, 2]);
        let place = Xform::translation([1.0, 2.0, 0.0]);
        let i = m.place_part("Sheet Part", "{part}".into(), &part_faces, &place, Some(f)).unwrap();
        assert_eq!(m.mesh().to_mesh().faces.len(), faces_before - 1, "the face went into the part");
        let inst = m.instances()[i];
        assert_eq!(inst.xf, place);
        let d = m.definition(inst.def).unwrap();
        assert_eq!((d.name.as_str(), d.part.as_deref(), d.component), ("Sheet Part#1", Some("{part}"), true));
        // a new description and faces, then undo brings the old ones back
        let mut bigger = part_faces.clone();
        bigger.positions[1] = [0.2, 0.0, 0.0];
        m.set_part(inst.def, "{part 2}".into(), bigger.clone()).unwrap();
        let now = &m.definition(inst.def).unwrap().ctx.mesh;
        assert_eq!((&now.positions, &now.faces), (&bigger.positions, &bigger.faces));
        m.undo();
        assert_eq!(m.definition(inst.def).unwrap().part.as_deref(), Some("{part}"));
        m.undo();
        assert_eq!(m.mesh().to_mesh().faces.len(), faces_before);
        assert!(m.instances().is_empty());
        // no such definition
        assert!(m.set_part(99, "x".into(), Mesh::new()).is_err());
        // a group becomes a part (and a component)
        let f = m.add_rectangle([2.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]).unwrap();
        let g = m.make_group(&[f], &[], false).unwrap();
        let def = m.instances()[g].def;
        m.set_part(def, "{converted}".into(), part_faces.clone()).unwrap();
        let d = m.definition(def).unwrap();
        assert!(d.component && d.part.as_deref() == Some("{converted}"));
        assert_eq!((&d.ctx.mesh.positions, &d.ctx.mesh.faces), (&part_faces.positions, &part_faces.faces));
    }

    #[test]
    fn the_revision_changes_with_every_change_and_never_comes_back() {
        let (mut m, i, _) = cube_component();
        let mut seen = vec![Model::new().revision()];
        let mut fresh = |m: &Model| {
            assert!(!seen.contains(&m.revision()), "a stamp given out again");
            seen.push(m.revision());
        };
        fresh(&m);
        m.transform_instances(&[i], &Xform::translation([2.0, 0.0, 0.0])).unwrap();
        fresh(&m);
        assert!(m.push_pull(99, 1.0).is_err());
        fresh(&m);
        // undo and redo bring the state back, not the stamp
        m.undo();
        fresh(&m);
        m.redo();
        fresh(&m);
        m.open(i).unwrap();
        fresh(&m);
        m.close();
        fresh(&m);
        // looking leaves it be
        let r = m.revision();
        let _ = (m.parts(), m.document(), m.flatten(), m.outline());
        m.with_part_pieces(|_, _| ());
        assert!(!m.close() && !m.redo());
        assert_eq!(m.revision(), r);
        // a copy keeps it until either changes; another model has its own
        let mut copy = m.clone();
        assert_eq!(copy.revision(), r);
        copy.undo();
        assert_ne!(copy.revision(), r);
        assert_eq!(m.revision(), r);
        fresh(&Model::from_mesh(m.mesh().clone()));
    }

    #[test]
    fn the_parts_revision_stays_while_only_the_top_levels_loose_geometry_changes() {
        let (mut m, i, _) = cube_component();
        let parts = |m: &Model| m.parts_revision();
        let r = parts(&m);
        // drawing on the ground, pulling it up, an edit that fails: no part changes
        let f = m.add_rectangle([3.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        assert!(m.erase_face(99).is_err());
        assert_eq!(parts(&m), r);
        assert_ne!(m.revision(), r);
        // a group moved, an undo, a group opened: they may
        m.transform_instances(&[i], &Xform::translation([0.0, 2.0, 0.0])).unwrap();
        let moved = parts(&m);
        assert_ne!(moved, r);
        m.undo();
        let undone = parts(&m);
        assert!(undone != moved && undone != r);
        m.open(i).unwrap();
        let opened = parts(&m);
        assert!(opened != undone);
        // inside a component every edit counts: its other copies show it
        m.add_rectangle([0.2, 0.2, 1.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]).unwrap();
        assert_ne!(parts(&m), opened);
        assert_eq!(parts(&m), m.revision());
        m.close();
        assert_eq!(parts(&m), m.revision());
    }

    #[test]
    fn the_parts_pieces_add_up_to_the_parts() {
        // a component placed twice, one copy open and changed (the other, outside, shows the change), nested in a group;
        // a mirrored copy; a dynamic component drawing copies of itself
        use crate::dynamic::Attribute;
        let (mut m, i, def) = cube_component();
        m.set_attributes(
            def,
            vec![
                Attribute { name: "Copies".into(), formula: "2".into(), label: None },
                Attribute { name: "X".into(), formula: "=COPY*1.5".into(), label: None },
            ],
        )
        .unwrap();
        let copies = m.copy_instances(&[i], &Xform::from_fn(|p| [-p[0] - 3.0, p[1], p[2]])).unwrap();
        let g = m.make_group(&[], &[i], false).unwrap();
        m.add_rectangle([0.0, -5.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let joined = |pieces: &[Piece]| {
            let mut mesh = Mesh::new();
            for p in pieces {
                mesh.append(&p.placed());
            }
            mesh
        };
        let check = |m: &mut Model| {
            let (inside, outside) = m.parts();
            let (pieces_inside, pieces_outside) =
                m.with_part_pieces(|inside, outside| (inside.iter().map(|(k, ps)| (*k, joined(ps))).collect::<Vec<_>>(), joined(&outside)));
            assert_eq!(pieces_inside, inside);
            assert_eq!(pieces_outside, outside);
            let doc = m.document();
            let (a, b) = doc.part_pieces(m.open_path());
            assert_eq!((a.iter().map(|(k, ps)| (*k, joined(ps))).collect::<Vec<_>>(), joined(&b)), (inside, outside));
        };
        check(&mut m);
        m.open(g).unwrap();
        check(&mut m);
        m.open(0).unwrap();
        check(&mut m);
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        m.push_pull(top, 0.5).unwrap();
        check(&mut m);
        assert!(m.parts().1.faces.len() > 6 * 3, "the copies outside are drawn too");
        m.close_all();
        check(&mut m);
        assert_eq!(copies.len(), 1);
    }

    /// A 2 x 1 x 1 box of loose faces; the number of its top face.
    fn loose_box() -> (Model, usize) {
        let mut m = Model::new();
        box_at(&mut m, 0.0);
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        (m, top)
    }

    #[test]
    fn a_hidden_face_is_not_drawn_picked_or_exported() {
        let (mut m, top) = loose_box();
        let steps = m.undo.len();
        assert_eq!(m.hide(&[top], &[], &[]).unwrap(), 1);
        assert_eq!(m.undo.len(), steps + 1, "one undo step");
        let mesh = m.mesh().to_mesh();
        assert!(mesh.is_hidden(top));
        assert!(mesh.face_triangles()[top].is_empty(), "not drawn");
        assert!(!mesh.face_triangles_with(true)[top].is_empty(), "drawn faded when hidden geometry is shown");
        // a ray straight down onto the top lands on the floor inside instead (faces are two-sided)
        let hit = mesh.pick_face([1.0, 0.5, 5.0], [0.0, 0.0, -1.0]).unwrap().0;
        assert_ne!(hit, top, "not picked");
        let tris = mesh.face_triangles();
        assert_ne!(mesh.pick_triangles(&tris, [1.0, 0.5, 5.0], [0.0, 0.0, -1.0]).unwrap().0, top, "not picked from what is drawn");
        // not exported: five faces, and the scene an export writes has no top
        assert_eq!(m.flatten().faces.len(), 5);
        assert_eq!(m.document().without_hidden().root.mesh.faces.len(), 5);
        assert_eq!(m.document().root.mesh.faces.len(), 6, "a save keeps it");
        assert!(m.undo());
        assert!(!m.mesh().to_mesh().is_hidden(top));
        assert_eq!(m.flatten().faces.len(), 6);
    }

    #[test]
    fn a_hidden_edge_is_not_drawn_or_snapped_to_but_its_faces_stay() {
        let (mut m, _) = loose_box();
        let mesh = m.mesh().to_mesh();
        let all = mesh.visible_edges();
        let (a, b) = all[0];
        m.hide(&[], &[[b, a]], &[]).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.visible_edges().len(), all.len() - 1);
        assert!(!mesh.visible_edges().contains(&(a, b)));
        assert!(mesh.edges_to_draw(true).contains(&(a, b)), "shown with hidden geometry");
        assert_eq!(m.flatten().faces.len(), 6, "the faces are still there");
        // an edge that is not there cannot be hidden, and nothing is recorded
        let steps = m.undo.len();
        assert!(m.hide(&[], &[[0, 0]], &[]).is_err());
        assert_eq!(m.undo.len(), steps);
    }

    #[test]
    fn hide_finds_an_edge_by_its_ends_either_way_round_and_refuses_what_is_no_edge() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_line([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]).unwrap();
        let corner = |m: &Model, p: [f64; 3]| m.mesh().positions.iter().position(|&q| q == p).unwrap() as u32;
        let (a, b, c) = (corner(&m, [0.0; 3]), corner(&m, [1.0, 0.0, 0.0]), corner(&m, [1.0, 1.0, 0.0]));
        let (p, q) = (corner(&m, [3.0, 0.0, 0.0]), corner(&m, [4.0, 0.0, 0.0]));
        // the square's diagonal, and corners that are not there
        let steps = m.undo.len();
        assert!(m.hide(&[], &[[a, b], [a, c]], &[]).is_err());
        assert!(m.hide(&[], &[[999, 1000]], &[]).is_err());
        assert_eq!(m.undo.len(), steps);
        m.hide(&[f], &[[b, a], [q, p]], &[]).unwrap();
        let h = m.mesh();
        assert!(h.hide_flag(f) && h.edge_hide_flag(a, b) && h.edge_hide_flag(p, q) && !h.edge_hide_flag(b, c));
        m.unhide(&[f], &[[a, b]], &[]).unwrap();
        let h = m.mesh();
        assert!(!h.hide_flag(f) && !h.edge_hide_flag(a, b) && h.edge_hide_flag(p, q));
    }

    #[test]
    fn a_hidden_loose_line_is_not_exported() {
        let mut m = Model::new();
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        m.add_line([2.0, 0.0, 0.0], [3.0, 0.0, 0.0]).unwrap();
        let mesh = m.mesh().to_mesh();
        let first = mesh.lines[0];
        m.hide(&[], &[first], &[]).unwrap();
        assert_eq!(m.flatten().lines.len(), 1);
        assert_eq!(m.flatten().positions.len(), 2, "its corners go with it");
        assert_eq!(m.mesh().to_mesh().visible_edges().len(), 1);
    }

    #[test]
    fn a_line_cut_in_two_closes_both_loops_it_completes() {
        // three sides of two squares side by side, open at the top; the top line is cut at (1, 2) into two lines, each
        // closing one square
        let mut m = Model::new();
        for (a, b) in [
            ([0.0, 0.0], [1.0, 0.0]),
            ([1.0, 0.0], [2.0, 0.0]),
            ([0.0, 0.0], [0.0, 2.0]),
            ([2.0, 0.0], [2.0, 2.0]),
            ([1.0, 0.0], [1.0, 2.0]),
        ] {
            m.add_line([a[0], a[1], 0.0], [b[0], b[1], 0.0]).unwrap();
        }
        assert_eq!(m.mesh().face_count(), 0);
        m.add_line([0.0, 2.0, 0.0], [2.0, 2.0, 0.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 2, "both squares closed");
        assert!(m.mesh().to_mesh().lines.is_empty(), "no loose line left");
    }

    #[test]
    fn a_line_across_a_face_leaves_both_halves_on_its_layer_and_hidden_alike() {
        for current_is_another in [false, true] {
            let mut m = Model::new();
            m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
            let l = m.add_layer("A").unwrap();
            let other = m.add_layer("B").unwrap();
            m.assign_layer(&[0], &[], &[], l).unwrap();
            m.hide(&[0], &[], &[]).unwrap();
            if current_is_another {
                m.set_current_layer(other);
            }
            m.add_line([1.0, 0.0, 0.0], [1.0, 2.0, 0.0]).unwrap();
            assert_eq!(m.mesh().face_count(), 2);
            for f in 0..2 {
                assert_eq!(m.mesh().layer_of(f), l as u16, "half {f} (another layer current: {current_is_another})");
                assert!(m.mesh().to_mesh().hide_flag(f), "half {f} is hidden");
            }
        }
    }

    #[test]
    fn merging_when_nothing_merges_keeps_redo() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.undo();
        assert!(m.can_redo());
        assert_eq!(m.merge_coplanar(), Ok(0));
        assert!(m.can_redo(), "nothing merged: the redo step is still there");
        assert!(m.redo());
        assert_eq!(m.mesh().face_count(), 2);
    }

    /// A sheet of 40 x 40 cells 1 apart, as a model: big enough that edits are made on the faces near them.
    fn big_sheet() -> Model {
        let mut mesh = Mesh::new();
        for j in 0..=40u32 {
            for i in 0..=40u32 {
                mesh.add_vertex([i as f64, j as f64, 0.0]);
            }
        }
        let at = |i: u32, j: u32| j * 41 + i;
        for j in 0..40 {
            for i in 0..40 {
                mesh.add_face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        // painted apart, so no two cells merge
        for f in 0..mesh.faces.len() {
            mesh.set_color(f, Some([(f % 200) as u8, (f / 200) as u8, 9].into()));
        }
        Model::from_mesh(HalfEdgeMesh::from_mesh(&mesh).unwrap())
    }

    #[test]
    fn on_a_big_mesh_what_an_edit_on_a_part_made_goes_on_the_current_layer_and_a_merge_joins_what_a_line_cut() {
        let mut m = big_sheet();
        let other = m.add_layer("Other").unwrap();
        assert!(m.set_current_layer(other));
        let floating = m.add_polygon(&[[10.2, 10.2, 2.0], [11.8, 10.2, 2.0], [11.8, 11.8, 2.0], [10.2, 11.8, 2.0]]).unwrap();
        assert_eq!(m.mesh().layer_of(floating), other as u16, "the face drawn is on the current layer");
        assert_eq!(m.mesh().layer_of(0), 0, "the cells stay on Layer0");
        assert!(m.set_current_layer(0));
        let half = m.add_line([11.0, 10.2, 2.0], [11.0, 11.8, 2.0]).unwrap();
        assert!(half.is_some(), "the line cut the face in two");
        let count = m.mesh().face_count();
        assert_eq!(m.merge_coplanar(), Ok(1), "the two halves join again");
        assert_eq!(m.mesh().face_count(), count - 1);
        assert_eq!(m.merge_coplanar(), Ok(0), "then nothing is left to merge");
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), count, "the merge undone");
        // an edge between two cells erased: the cells, in one plane, become one
        let before = m.mesh().face_count();
        let e = [41 * 20 + 20, 41 * 21 + 20];
        assert_eq!(m.erase_all(&[], &[e], &[]), Ok(0));
        assert_eq!(m.mesh().face_count(), before - 1);
        // faces put on a layer take the edges no other face shares; an edge that is not there is refused
        let cells = [0, 1];
        assert_eq!(m.assign_layer(&cells, &[], &[], other), Ok(2));
        assert_eq!(m.mesh().edge_layer(0, 1), other as u16, "an edge of the first cell alone");
        assert_eq!(m.mesh().edge_layer(1, 42), other as u16, "the edge between the two");
        assert_eq!(m.mesh().edge_layer(2, 43), 0, "the edge the second cell shares with the third");
        assert!(m.assign_layer(&[], &[[0, 82]], &[], other).is_err());
    }

    #[test]
    fn undoing_a_layer_delete_keeps_the_current_layer() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        let b = m.add_layer("B").unwrap();
        assert!(m.set_current_layer(b));
        m.delete_layer(a).unwrap();
        assert_eq!(m.current_layer(), 1, "B, renumbered");
        assert!(m.undo());
        assert_eq!(m.current_layer(), b as u16, "still B, numbered as it is again");
        assert!(m.redo());
        assert_eq!(m.current_layer(), 1);
    }

    #[test]
    fn splitting_a_face_that_is_not_there_is_refused() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(m.split_face(99, 0, 2), Err(TopologyError::FaceOutOfRange(99)));
    }

    #[test]
    fn hidden_flags_follow_their_faces_through_edits() {
        let (mut m, top) = loose_box();
        m.hide(&[top], &[], &[]).unwrap();
        // erase a face numbered below the hidden one: the flag moves down with the top
        let bottom = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] < -0.9).unwrap();
        m.erase_face(bottom).unwrap();
        let mesh = m.mesh().to_mesh();
        let hidden: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mesh.is_hidden(f)).collect();
        assert_eq!(hidden.len(), 1);
        assert!(m.mesh().face_normal(hidden[0])[2] > 0.9, "still the top");
        // a face with a line drawn across it splits in two, the halves hidden alike
        let (mut m, top) = loose_box();
        m.hide(&[top], &[], &[]).unwrap();
        let before = m.mesh().face_count();
        let split = m.split_face(top, m.mesh().face_vertices(top)[0], m.mesh().face_vertices(top)[2]).unwrap();
        assert_eq!(m.mesh().face_count(), before + 1);
        let mesh = m.mesh().to_mesh();
        assert!(mesh.is_hidden(top) && mesh.is_hidden(split));
    }

    #[test]
    fn a_hidden_face_does_not_merge_with_a_shown_one() {
        let mut m = Model::new();
        let a = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_rectangle([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.hide(&[a], &[], &[]).unwrap();
        m.merge_coplanar().unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.faces.len(), 2, "kept apart");
        assert_eq!((0..2).filter(|&f| mesh.is_hidden(f)).count(), 1);
    }

    #[test]
    fn a_hidden_group_is_not_drawn_exported_or_used_by_the_solid_tools() {
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0, 2.0, 2.0]), ([1.0, 0.0, 0.0], [2.0, 2.0, 2.0])]);
        assert!((volume(&m.flatten()) - 16.0).abs() < 1e-9);
        let steps = m.undo.len();
        m.hide(&[], &[], &[ids[1]]).unwrap();
        assert_eq!(m.undo.len(), steps + 1, "one undo step");
        assert!((volume(&m.flatten()) - 8.0).abs() < 1e-9, "only the shown box");
        assert!(m.parts().0.iter().find(|(i, _)| *i == ids[1]).is_none_or(|(_, mesh)| mesh.faces.is_empty()), "not drawn");
        assert_eq!(m.document().without_hidden().root.instances.len(), 1);
        assert_eq!(m.document().root.instances.len(), 2, "a save keeps it");
        let err = m.solid_tool(ids[0], ids[1], SolidTool::Union).unwrap_err();
        assert!(err.contains("hidden"), "{err}");
        assert!(m.solid_tool_all(&[ids[0], ids[1]], SolidTool::OuterShell).is_err());
        assert_eq!(m.instances().len(), 2, "nothing changed");
        let (inside, rest) = m.hidden_parts();
        assert!(inside.is_empty() && rest.faces.len() == 6, "shown faded with Hidden Geometry, not as a group a click picks");
        // shown again, the tools take it
        assert!(m.unhide_all());
        assert!(m.solid_tool(ids[0], ids[1], SolidTool::Union).is_ok());
    }

    #[test]
    fn a_hidden_face_inside_a_group_is_still_part_of_its_solid_and_stays_hidden_through_the_solid_tools() {
        // two 2 m cubes overlapping by 1 m along x, the first with its side at x = 0 hidden (and an upright edge of it), the
        // second with its side at x = 3 on a layer that is off: hiding changes what is drawn, not what the solid is (as in
        // SketchUp)
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0, 2.0, 2.0]), ([1.0, 0.0, 0.0], [2.0, 2.0, 2.0])]);
        m.open(ids[0]).unwrap();
        let side = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[0] < -0.9).unwrap();
        let ring = m.mesh().face_vertices(side);
        let at = |v: u32| m.mesh().positions[v as usize];
        let upright = (0..ring.len()).map(|k| [ring[k], ring[(k + 1) % ring.len()]]).find(|&[a, b]| at(a)[2] != at(b)[2]).unwrap();
        m.hide(&[side], &[upright], &[]).unwrap();
        m.close_all();
        let off = m.add_layer("Off").unwrap();
        m.open(ids[1]).unwrap();
        let side = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[0] > 0.9).unwrap();
        m.assign_layer(&[side], &[], &[], off).unwrap();
        m.close_all();
        m.set_layer_visible(off, false).unwrap();
        assert_eq!(m.flatten().faces.len(), 10, "five and five faces exported");
        // the result: one closed 3 x 2 x 2 solid with what is hidden in it, still hidden the way it was
        let check = |m: &Model, g: usize| {
            let mut whole = Mesh::new();
            m.scene.flatten_instance_whole(&m.instances()[g], &Xform::IDENTITY, &mut whole);
            assert_solid(&whole, 12.0);
            let on = |f: usize, x: f64| whole.faces[f].iter().all(|&v| (whole.positions[v as usize][0] - x).abs() < 1e-9);
            let hidden: Vec<usize> = (0..whole.faces.len()).filter(|&f| whole.hide_flag(f)).collect();
            assert!(hidden.len() == 1 && on(hidden[0], 0.0), "the side at x = 0 is still hidden");
            let layered: Vec<usize> = (0..whole.faces.len()).filter(|&f| whole.layer_of(f) == off as u16).collect();
            assert!(layered.len() == 1 && on(layered[0], 3.0), "the side at x = 3 is still on its layer");
            let [a, b] = whole.hidden_edges[0];
            assert!(whole.hidden_edges.len() == 1 && whole.positions[a as usize][0] == 0.0 && whole.positions[b as usize][0] == 0.0);
            assert_eq!(m.flatten().faces.len(), 4, "neither side is drawn or exported");
        };
        let made = m.solid_tool(ids[0], ids[1], SolidTool::Union).unwrap();
        assert_eq!(made.len(), 1);
        check(&m, made[0]);
        // Outer Shell too
        assert!(m.undo());
        let shell = m.solid_tool_all(&[ids[0], ids[1]], SolidTool::OuterShell).unwrap();
        check(&m, shell);
    }

    #[test]
    fn unhide_all_is_one_step_and_nothing_when_nothing_is_hidden() {
        let (mut m, top) = loose_box();
        let steps = m.undo.len();
        assert!(!m.unhide_all());
        assert_eq!(m.undo.len(), steps, "nothing hidden, nothing recorded");
        let (a, b) = m.mesh().to_mesh().visible_edges()[0];
        m.hide(&[top], &[[a, b]], &[]).unwrap();
        assert!(m.has_hidden());
        let steps = m.undo.len();
        assert!(m.unhide_all());
        assert_eq!(m.undo.len(), steps + 1);
        assert!(!m.has_hidden());
        assert_eq!(m.flatten().faces.len(), 6);
        assert!(m.undo());
        assert!(m.has_hidden(), "one undo hides them again");
        // Unhide on a selection
        m.unhide(&[top], &[], &[]).unwrap();
        assert!(!m.mesh().to_mesh().is_hidden(top));
        assert!(m.mesh().to_mesh().edge_hidden(a, b));
    }

    /// The faces of `m` that are hidden, with what is hidden inside each group (the groups' own geometry, by instance).
    fn hidden_counts(m: &Model) -> (usize, Vec<usize>) {
        let doc = m.document();
        let own = |c: &Context| (0..c.mesh.faces.len()).filter(|&f| c.mesh.hide_flag(f)).count();
        (own(&doc.root), doc.root.instances.iter().map(|i| own(&doc.defs[i.def].ctx)).collect())
    }

    #[test]
    fn unhide_all_shows_what_is_hidden_in_the_open_group_or_model_and_not_inside_closed_groups() {
        // as SketchUp's Edit > Unhide > All: it works in the context being edited; what is hidden inside a group is shown again
        // by opening the group and unhiding there
        let (mut m, ids) = box_groups(&[([0.0; 3], [1.0, 1.0, 1.0]), ([3.0, 0.0, 0.0], [1.0, 1.0, 1.0])]);
        m.open(ids[0]).unwrap();
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        m.hide(&[top], &[], &[]).unwrap();
        m.close_all();
        // a hidden face at the top level, a group with a hidden face inside it, and a hidden group
        let f = m.add_rectangle([0.0, 3.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.hide(&[f], &[], &[]).unwrap();
        m.hide(&[], &[], &[ids[1]]).unwrap();
        assert_eq!(hidden_counts(&m), (1, vec![1, 0]));
        let steps = m.undo.len();
        assert!(m.unhide_all());
        assert_eq!(m.undo.len(), steps + 1, "one undo step");
        assert_eq!(hidden_counts(&m), (0, vec![1, 0]), "the face inside the closed group stays hidden");
        assert!(!m.instances()[ids[1]].hidden);
        assert!(!m.has_hidden(), "nothing more to unhide here");
        // opened, the group's own Unhide All shows it
        m.open(ids[0]).unwrap();
        assert!(m.has_hidden());
        assert!(m.unhide_all());
        m.close_all();
        assert_eq!(hidden_counts(&m), (0, vec![0, 0]));
        assert!(m.undo() && m.undo());
        assert_eq!(hidden_counts(&m), (1, vec![1, 0]), "each was one step");
        assert!(m.document().root.instances[ids[1]].hidden);
    }

    #[test]
    fn hidden_geometry_shows_what_is_hidden_inside_a_closed_group_where_it_is() {
        // a 2 x 1 x 1 box group moved to x = 10, its top hidden inside it
        let (mut m, ids) = box_groups(&[([10.0, 0.0, 0.0], [2.0, 1.0, 1.0])]);
        m.open(ids[0]).unwrap();
        let top = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] > 0.9).unwrap();
        let mesh = m.mesh().to_mesh();
        let (a, b) =
            mesh.visible_edges().into_iter().find(|&(a, b)| mesh.positions[a as usize][2] != mesh.positions[b as usize][2]).unwrap();
        m.hide(&[top], &[[a, b]], &[]).unwrap();
        m.close_all();
        let (inside, rest) = m.hidden_parts();
        assert!(rest.positions.is_empty());
        assert_eq!(inside.len(), 1);
        let (g, shown) = &inside[0];
        assert_eq!(*g, ids[0], "a click on it is a click on the group");
        assert_eq!(shown.faces.len(), 1, "the hidden top");
        assert!(shown.faces[0].iter().all(|&v| shown.positions[v as usize][2] == 1.0));
        let (lo, hi) = shown.bounds().unwrap();
        assert!(lo[0] >= 10.0 && hi[0] <= 12.0, "where the group is: {lo:?} {hi:?}");
        assert_eq!(shown.face_triangles()[0].len(), 2, "drawn");
        // the top's edges are drawn by the group's sides; the hidden upright edge is drawn here, faded
        let drawn = shown.visible_edges();
        assert_eq!(drawn.len(), 1);
        let (p, q) = (shown.positions[drawn[0].0 as usize], shown.positions[drawn[0].1 as usize]);
        assert!(p[2] != q[2], "the upright edge");
        // a hidden group is shown whole, with what is hidden inside it
        m.hide(&[], &[], &[ids[0]]).unwrap();
        let (inside, rest) = m.hidden_parts();
        assert!(inside.is_empty() && rest.faces.len() == 6);
        // nothing hidden, nothing shown
        let (mut m, _) = box_groups(&[([0.0; 3], [1.0, 1.0, 1.0])]);
        let (inside, rest) = m.hidden_parts();
        assert!(inside.is_empty() && rest.positions.is_empty());
    }

    /// `mesh` is one valid, closed solid facing outward, of volume `v`.
    fn assert_solid(mesh: &Mesh, v: f64) {
        let report = crate::inspect::inspect(mesh, mesh.tolerance());
        assert!(report.is_solid(), "{}", report.summary());
        assert!(HalfEdgeMesh::from_mesh(mesh).unwrap().is_closed());
        let got = crate::inspect::signed_volume(mesh);
        assert!(got > 0.0 && (got - v).abs() < 1e-9, "volume {got}, want {v}");
    }

    /// The model's bounds, rounded to a nanometre (a mirror across a slanted plane is exact only to rounding).
    fn bounds_of(m: &Model) -> ([f64; 3], [f64; 3]) {
        let (lo, hi) = m.flatten().bounds().unwrap();
        let r = |p: [f64; 3]| p.map(|c| (c * 1e9).round() / 1e9 + 0.0);
        (r(lo), r(hi))
    }

    #[test]
    fn mirroring_loose_faces_flips_a_solid_and_keeps_it_a_solid() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0); // 2 x 1 x 1, volume 2
        let steps = m.undo.len();
        // across the plane x = 0: the box lands at x from -2 to 0
        assert_eq!(m.mirror(&faces, &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap(), 6);
        assert_eq!(m.undo.len(), steps + 1, "one undo step");
        assert_eq!(m.mesh().face_count(), 6);
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [0.0, 1.0, 1.0]));
        assert_solid(&m.flatten(), 2.0);
        // across a slanted plane (x = y, any length of normal): 2 x 1 becomes 1 x 2
        let faces: Vec<usize> = (0..6).collect();
        m.mirror(&faces, &[], &[], [0.0; 3], [3.0, -3.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&m), ([0.0, -2.0, 0.0], [1.0, 0.0, 1.0]));
        assert_solid(&m.flatten(), 2.0);
        // a mirror image of a mirror image is the original
        let faces: Vec<usize> = (0..6).collect();
        m.mirror(&faces, &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        m.mirror(&(0..6).collect::<Vec<_>>(), &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&m), ([0.0, -2.0, 0.0], [1.0, 0.0, 1.0]));
        assert!(m.undo() && m.undo() && m.undo());
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [0.0, 1.0, 1.0]), "undone to the first mirror");
    }

    #[test]
    fn a_mirrored_solid_with_an_uneven_shape_keeps_its_volume_and_turns_outward() {
        // an L, drawn from six corners and pulled up 1 m: 3 m2 x 1 m, volume 3
        let mut model = Model::new();
        let ring: [[f64; 2]; 6] = [[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [1.0, 1.0], [1.0, 2.0], [0.0, 2.0]];
        model.add_polygon(&ring.map(|p| [p[0], p[1], 0.0])).unwrap();
        model.push_pull(0, 1.0).unwrap();
        assert_solid(&model.flatten(), 3.0);
        let n = model.mesh().face_count();
        model.mirror(&(0..n).collect::<Vec<_>>(), &[], &[], [0.0, 0.0, 0.5], [0.0, 0.0, 1.0], false).unwrap();
        // across z = 0.5 it is still where it was (1 m thick), now mirrored in itself; across x = 3 it goes right of the origin
        assert_solid(&model.flatten(), 3.0);
        let n = model.mesh().face_count();
        model.mirror(&(0..n).collect::<Vec<_>>(), &[], &[], [3.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&model), ([4.0, 0.0, 0.0], [6.0, 2.0, 1.0]));
        assert_solid(&model.flatten(), 3.0);
        // the L's long arm was along y at x from 0 to 1, now at x from 5 to 6
        let flat = model.flatten();
        assert!(flat.positions.iter().any(|p| p[0] == 4.0 && p[1] == 1.0) && flat.positions.iter().any(|p| p[0] == 5.0 && p[1] == 2.0));
    }

    #[test]
    fn a_mirror_copy_leaves_the_original() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        // across x = -1 the copy lands at x from -4 to -2, apart from the box
        m.mirror(&faces, &[], &[], [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!(m.mesh().face_count(), 12);
        assert_eq!(bounds_of(&m), ([-4.0, 0.0, 0.0], [2.0, 1.0, 1.0]));
        let flat = m.flatten();
        assert!((crate::inspect::signed_volume(&flat) - 4.0).abs() < 1e-9, "two solids of 2");
        assert!(crate::inspect::inspect(&flat, flat.tolerance()).is_solid());
        // across the box's own face the copy shares that whole face: kept beside it, both still closed solids
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        m.mirror(&faces, &[], &[], [0.0; 3], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!(m.mesh().face_count(), 12);
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [2.0, 1.0, 1.0]));
        assert!((crate::inspect::signed_volume(&m.flatten()) - 4.0).abs() < 1e-9);
        assert!(HalfEdgeMesh::from_mesh(&m.flatten()).is_ok());
    }

    #[test]
    fn mirroring_a_group_or_component_flips_its_transform_and_not_its_faces() {
        let (mut m, ids) = box_groups(&[([0.0; 3], [2.0, 1.0, 1.0])]);
        let g = ids[0];
        m.mirror(&[], &[], &[g], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert!(m.instances()[g].xf.det() < 0.0, "a flip");
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [0.0, 1.0, 1.0]));
        assert_solid(&m.flatten(), 2.0);
        // a group copy has a definition of its own, and is flipped on its own
        m.mirror(&[], &[], &[g], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!((m.instances().len(), m.scene.defs.len()), (2, 2));
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [4.0, 1.0, 1.0]));
        assert!((crate::inspect::signed_volume(&m.flatten()) - 4.0).abs() < 1e-9);
        // a component's copy shares its definition
        let (mut m, _) = box_groups(&[([0.0; 3], [2.0, 1.0, 1.0])]);
        let c = m.make_group(&[], &[0], true).unwrap();
        let defs = m.scene.defs.len();
        m.mirror(&[], &[], &[c], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0], true).unwrap();
        assert_eq!((m.instances().len(), m.scene.defs.len()), (2, defs));
        assert_eq!(bounds_of(&m), ([0.0, -1.0, 0.0], [2.0, 1.0, 1.0]));
        assert!((crate::inspect::signed_volume(&m.flatten()) - 4.0).abs() < 1e-9);
        // exploding a flipped group gives loose faces that still face outward
        m.explode(0).unwrap();
        assert_solid(&m.flatten().extract(&(0..6).collect::<Vec<_>>()).1, 2.0);
    }

    #[test]
    fn a_flipped_dynamic_component_keeps_its_flip_when_its_attributes_recompute() {
        use crate::dynamic::Attribute;
        let a = |n: &str, f: &str| Attribute { name: n.into(), formula: f.into(), label: None };
        let (mut m, i, def) = cube_component();
        let col = |m: &Model, i: usize, c: usize| {
            let x = m.instances()[i].xf.0;
            [x[0][c], x[1][c], x[2][c]].map(|v| (v * 1e9).round() / 1e9 + 0.0)
        };
        // flipped across x = 0: its red axis points the other way
        m.mirror(&[], &[], &[i], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(col(&m, i, 0), [-1.0, 0.0, 0.0]);
        // turned to RotZ = 90 and 2 m long: its red axis along green, still a mirror image
        m.set_attributes(def, vec![a("RotZ", "90"), a("LenX", "2")]).unwrap();
        assert!(m.instances()[i].xf.det() < 0.0, "still flipped");
        assert_eq!(col(&m, i, 0), [0.0, 2.0, 0.0]);
        assert_eq!(col(&m, i, 1), [1.0, 0.0, 0.0]);
        assert_eq!(col(&m, i, 2), [0.0, 0.0, 1.0]);
        // and its Copies come out flipped too, facing outward (LenX left alone: each stays 2 m long)
        m.set_attributes(def, vec![a("RotZ", "90"), a("Copies", "1"), a("X", "=COPY*3")]).unwrap();
        let mut mesh = Mesh::new();
        m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut mesh);
        assert!((crate::inspect::signed_volume(&mesh) - 4.0).abs() < 1e-9, "two boxes of 2 m3 facing outward");
        let mut copy = mesh.clone();
        copy.faces.drain(..6);
        assert!(crate::inspect::signed_volume(&copy) > 0.0);
        // a component that is not flipped turns as before
        let (mut m, i, def) = cube_component();
        m.set_attributes(def, vec![a("RotZ", "90")]).unwrap();
        assert!(m.instances()[i].xf.det() > 0.0);
        assert_eq!(col(&m, i, 0), [0.0, 1.0, 0.0]);
        assert_eq!(col(&m, i, 1), [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_component_standing_on_end_turns_to_rotz_once_however_often_it_recomputes() {
        use crate::dynamic::Attribute;
        let rotz = vec![Attribute { name: "RotZ".into(), formula: "90".into(), label: None }];
        let col = |m: &Model, i: usize, c: usize| {
            let x = m.instances()[i].xf.0;
            [x[0][c], x[1][c], x[2][c]].map(|v| (v * 1e9).round() / 1e9 + 0.0)
        };
        // a quarter turn about green: its red axis points straight down, so it has no heading of its own; then the same
        // flipped across y = 0. Green is turned instead, to where it lies when red points to RotZ.
        let quarter = Xform([[0.0, 0.0, 1.0, 0.0], [0.0, 1.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0]]);
        for (flip, green) in [(false, [-1.0, 0.0, 0.0]), (true, [1.0, 0.0, 0.0])] {
            let (mut m, i, def) = cube_component();
            m.transform_instances(&[i], &quarter).unwrap();
            if flip {
                m.mirror(&[], &[], &[i], [0.0; 3], [0.0, 1.0, 0.0], false).unwrap();
            }
            for _ in 0..4 {
                m.set_attributes(def, rotz.clone()).unwrap();
                let axes = [0, 1, 2].map(|c| col(&m, i, c));
                assert_eq!(axes, [[0.0, 0.0, -1.0], green, [0.0, 1.0, 0.0]], "red still straight down, turned no further");
                assert_eq!(m.instances()[i].xf.det() < 0.0, flip);
            }
        }
    }

    #[test]
    fn a_mirror_inside_an_open_group_works_in_model_directions() {
        let (mut m, ids) = box_groups(&[([10.0, 0.0, 0.0], [2.0, 1.0, 1.0])]);
        m.open(ids[0]).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        // the plane is given in the model: x = 11 is the group's middle
        m.mirror(&all, &[], &[], [11.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&m), ([10.0, 0.0, 0.0], [12.0, 1.0, 1.0]));
        m.mirror(&(0..6).collect::<Vec<_>>(), &[], &[], [12.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&m), ([12.0, 0.0, 0.0], [14.0, 1.0, 1.0]));
        m.close_all();
        assert_solid(&m.flatten(), 2.0);
    }

    #[test]
    fn the_selection_centre_is_the_middle_of_its_box() {
        let (mut m, ids) = box_groups(&[([10.0, 0.0, 0.0], [2.0, 4.0, 6.0])]);
        assert_eq!(m.selection_centre(&[], &[], &[ids[0]]), Some([11.0, 2.0, 3.0]));
        assert_eq!(m.selection_centre(&[], &[], &[]), None);
        assert_eq!(m.selection_centre(&[], &[], &[7]), None, "the group isn't in the model");
        let f = m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(m.selection_centre(&[f], &[], &[]), Some([1.0, 0.5, 0.0]));
        assert_eq!(m.selection_centre(&[f], &[], &[ids[0]]), Some([6.0, 2.0, 3.0]), "the box round both: x 0 to 12");
        // loose lines count with their ends
        m.add_line([0.0, 10.0, 0.0], [4.0, 10.0, 2.0]).unwrap();
        let line = m.mesh().lines[0];
        assert_eq!(m.selection_centre(&[], &[line], &[]), Some([2.0, 10.0, 1.0]));
    }

    /// The loose lines of `m`, each as its two ends (lower first), sorted.
    fn line_ends(m: &Model) -> Vec<[[f64; 3]; 2]> {
        let mesh = m.mesh().to_mesh();
        let mut out: Vec<[[f64; 3]; 2]> = mesh
            .lines
            .iter()
            .map(|&[a, b]| {
                let mut e = [a, b].map(|v| mesh.positions[v as usize].map(|c| c + 0.0));
                e.sort_by(|p, q| p.partial_cmp(q).unwrap());
                e
            })
            .collect();
        out.sort_by(|p, q| p.partial_cmp(q).unwrap());
        out
    }

    #[test]
    fn mirroring_loose_lines_flips_them_and_a_copy_keeps_the_originals() {
        // an L of two lines from the origin, flipped across x = 0; with a face selected too, both go
        let mut m = Model::new();
        m.add_line([0.0; 3], [2.0, 0.0, 0.0]).unwrap();
        m.add_line([0.0; 3], [0.0, 1.0, 0.0]).unwrap();
        let f = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let lines = m.mesh().lines.clone();
        let steps = m.undo.len();
        assert_eq!(m.mirror(&[f], &lines, &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap(), 3);
        assert_eq!(m.undo.len(), steps + 1, "one undo step");
        assert_eq!(line_ends(&m), vec![[[-2.0, 0.0, 0.0], [0.0, 0.0, 0.0]], [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]]);
        assert_eq!(m.mesh().face_count(), 1);
        assert_eq!(bounds_of(&m), ([-6.0, 0.0, 0.0], [0.0, 1.0, 0.0]), "the square at x from -6 to -5");
        // a copy of the line along x, across x = 0, keeps it and adds its mirror image, joined at the origin
        assert!(m.undo());
        let mesh = m.mesh().to_mesh();
        let along_x = *mesh.lines.iter().find(|l| l.iter().any(|&v| mesh.positions[v as usize][0] == 2.0)).unwrap();
        m.mirror(&[], &[along_x], &[], [0.0; 3], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!(
            line_ends(&m),
            vec![[[-2.0, 0.0, 0.0], [0.0, 0.0, 0.0]], [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]], [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]]]
        );
        let mesh = m.mesh().to_mesh();
        let at_origin = mesh.positions.iter().filter(|p| **p == [0.0; 3]).count();
        assert_eq!(at_origin, 1, "the copy shares the corner it touches");
        // a line lying in the plane is its own mirror image: a copy adds no second line on top of it (half a profile copied
        // across its centre line)
        let mut m = Model::new();
        m.add_line([0.0; 3], [0.0, 1.0, 0.0]).unwrap();
        m.add_line([0.0, 1.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        let lines = m.mesh().lines.clone();
        m.mirror(&[], &lines, &[], [0.0; 3], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!(
            line_ends(&m),
            vec![[[-1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]], [[0.0, 1.0, 0.0], [1.0, 1.0, 0.0]]]
        );
        let mesh = m.mesh().to_mesh();
        assert_eq!(crate::inspect::repair(&mesh, mesh.tolerance()).1.removed_lines, 0, "nothing for Repair to take out");
        // a hidden line keeps its Hide flag and its layer through the flip
        let mut m = Model::new();
        m.add_line([1.0, 0.0, 0.0], [2.0, 0.0, 0.0]).unwrap();
        let l = m.add_layer("A").unwrap();
        let line = m.mesh().lines[0];
        m.assign_layer(&[], &[line], &[], l).unwrap();
        m.hide(&[], &[line], &[]).unwrap();
        m.mirror(&[], &[line], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        let mesh = m.mesh().to_mesh();
        let [a, b] = mesh.lines[0];
        assert_eq!(mesh.positions[a as usize][0] + mesh.positions[b as usize][0], -3.0);
        assert!(mesh.edge_hide_flag(a, b));
        assert_eq!(mesh.edge_layer(a, b), l as u16);
    }

    /// DAE-90: a line's colour stays with it through the edits that keep it: a line drawn across it splits it into two of its
    /// colour, Flip takes it along, undo brings back what was, and grouping a face at its end (the vertices numbered anew)
    /// leaves it outside in its colour.
    #[test]
    fn a_line_keeps_its_colour_through_edits() {
        let red = [200, 30, 30];
        let mut mesh = Mesh::new();
        mesh.add_vertex([0.0; 3]);
        mesh.add_vertex([2.0, 0.0, 0.0]);
        mesh.lines.push([0, 1]);
        mesh.set_edge_color(0, 1, Some(red));
        let mut m = Model::from_scene(Scene::from_mesh(mesh)).unwrap();
        // the lines of each colour, by their ends
        let coloured = |m: &Model, c: Option<[u8; 3]>| {
            let mesh = m.mesh().to_mesh();
            let mut out: Vec<[[f64; 3]; 2]> = mesh
                .lines
                .iter()
                .filter(|l| mesh.edge_color(l[0], l[1]) == c)
                .map(|&[a, b]| {
                    let mut e = [a, b].map(|v| mesh.positions[v as usize].map(|x| x + 0.0));
                    e.sort_by(|p, q| p.partial_cmp(q).unwrap());
                    e
                })
                .collect();
            out.sort_by(|p, q| p.partial_cmp(q).unwrap());
            out
        };
        m.add_line([1.0, -1.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        assert_eq!(coloured(&m, Some(red)), [[[0.0; 3], [1.0, 0.0, 0.0]], [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]], "split in two");
        assert_eq!(coloured(&m, None).len(), 2, "the line drawn across, split in two too, has none");
        let mesh = m.mesh().to_mesh();
        let right = *mesh.lines.iter().find(|l| l.iter().any(|&v| mesh.positions[v as usize] == [2.0, 0.0, 0.0])).unwrap();
        m.mirror(&[], &[right], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(coloured(&m, Some(red)), [[[-2.0, 0.0, 0.0], [-1.0, 0.0, 0.0]], [[0.0; 3], [1.0, 0.0, 0.0]]], "flipped");
        assert!(m.undo());
        assert!(m.undo());
        assert_eq!(coloured(&m, Some(red)), [[[0.0; 3], [2.0, 0.0, 0.0]]], "as it was");
        // a square drawn on the line's end, grouped: the line stays outside it with its colour
        let f = m.add_rectangle([2.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.make_group(&[f], &[], false).unwrap();
        assert_eq!(coloured(&m, Some(red)), [[[0.0; 3], [2.0, 0.0, 0.0]]]);
    }

    /// DAE-90: an erased line takes its colour, layer and Hide flag with it: the model keeps none of them for an edge that is
    /// gone, and a line drawn there again has none. A line lying on a face's edge leaves the edge its own.
    #[test]
    fn an_erased_line_takes_its_colour_layer_and_hide_flag_with_it() {
        let mut mesh = Mesh::new();
        mesh.add_vertex([0.0; 3]);
        mesh.add_vertex([2.0, 0.0, 0.0]);
        mesh.lines.push([0, 1]);
        mesh.set_edge_color(0, 1, Some([200, 30, 30]));
        let mut m = Model::from_scene(Scene::from_mesh(mesh)).unwrap();
        let l = m.add_layer("A").unwrap();
        m.assign_layer(&[], &[[0, 1]], &[], l).unwrap();
        m.hide(&[], &[[0, 1]], &[]).unwrap();
        m.erase_line(0).unwrap();
        let kept = m.document().root.mesh;
        assert!(kept.edge_colors.is_empty() && kept.edge_layers.is_empty() && kept.hidden_edges.is_empty(), "{kept:?}");
        m.add_line([0.0; 3], [2.0, 0.0, 0.0]).unwrap();
        let mesh = m.mesh().to_mesh();
        let [a, b] = mesh.lines[0];
        assert_eq!((mesh.edge_color(a, b), mesh.edge_layer(a, b), mesh.edge_hide_flag(a, b)), (None, 0, false));
        // a line lying on a square's edge
        let mut square = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            square.add_vertex(p);
        }
        square.add_face(vec![0, 1, 2, 3]);
        square.lines.push([1, 0]);
        square.set_edge_color(0, 1, Some([0, 0, 255]));
        let mut m = Model::from_scene(Scene::from_mesh(square)).unwrap();
        m.erase_line(0).unwrap();
        let mesh = m.mesh().to_mesh();
        assert!(mesh.lines.is_empty());
        assert_eq!(mesh.edge_color(0, 1), Some([0, 0, 255]), "the square's edge keeps its colour");
    }

    #[test]
    fn a_face_edge_mirrors_with_its_face_and_not_alone() {
        // the square's edges picked with it go with it; picked without it, nothing moves and the square stays as it is
        let mut m = Model::new();
        let f = m.add_rectangle([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let edges: Vec<[u32; 2]> = m.mesh().to_mesh().edges().into_iter().map(|(a, b)| [a, b]).collect();
        m.mirror(&[f], &edges, &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [-1.0, 1.0, 0.0]));
        assert_eq!(m.mesh().to_mesh().lines.len(), 0, "no loose line left behind");
        let edges: Vec<[u32; 2]> = m.mesh().to_mesh().edges().into_iter().map(|(a, b)| [a, b]).collect();
        let steps = m.undo.len();
        assert!(m.mirror(&[], &edges, &[], [0.0; 3], [1.0, 0.0, 0.0], false).is_err(), "nothing that can be flipped alone");
        assert_eq!(m.undo.len(), steps);
        assert_eq!(bounds_of(&m), ([-2.0, 0.0, 0.0], [-1.0, 1.0, 0.0]));
        // an edge that is not there is refused
        assert!(m.mirror(&[0], &[[0, 0]], &[], [0.0; 3], [1.0, 0.0, 0.0], false).is_err());
        assert_eq!(m.undo.len(), steps);
    }

    #[test]
    fn a_bad_mirror_changes_nothing() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let steps = m.undo.len();
        assert!(m.mirror(&faces, &[], &[], [0.0; 3], [0.0; 3], false).is_err(), "no plane");
        assert!(m.mirror(&[], &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).is_err(), "nothing selected");
        assert!(m.mirror(&[99], &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).is_err(), "no such face");
        assert!(m.mirror(&[], &[], &[3], [0.0; 3], [1.0, 0.0, 0.0], false).is_err(), "the group isn't in the model");
        assert_eq!(m.undo.len(), steps);
        assert_eq!(bounds_of(&m), ([0.0; 3], [2.0, 1.0, 1.0]));
    }

    #[test]
    fn layers_are_added_renamed_and_deleted_as_undo_steps() {
        let mut m = Model::new();
        assert_eq!(m.layers().len(), 1);
        assert_eq!(m.layers()[0].name, "Layer0");
        let walls = m.add_layer("  Walls ").unwrap();
        assert_eq!((walls, m.layers()[walls].name.as_str(), m.layers()[walls].visible), (1, "Walls", true));
        assert!(m.add_layer("walls").is_err(), "names are unique, whatever the case");
        assert!(m.add_layer("  ").is_err());
        assert!(m.rename_layer(0, "Base").is_err() && m.delete_layer(0).is_err(), "Layer0 stays as it is");
        let roof = m.add_layer("Roof").unwrap();
        assert!(m.rename_layer(roof, "Walls").is_err());
        m.rename_layer(roof, "Roofs").unwrap();
        assert_eq!(m.layers()[roof].name, "Roofs");
        assert!(m.undo());
        assert_eq!(m.layers()[roof].name, "Roof", "the rename is one step");
        assert!(m.undo() && m.undo());
        assert_eq!(m.layers().len(), 1, "both adds undone");
        assert!(m.redo() && m.redo() && m.redo());
        assert_eq!(m.layers().len(), 3);
        m.delete_layer(walls).unwrap();
        assert_eq!(m.layers().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer0", "Roofs"]);
        assert!(m.undo());
        assert_eq!(m.layers().len(), 3);
    }

    #[test]
    fn what_is_on_a_layer_that_is_off_is_hidden_like_hide_does() {
        let (mut m, top) = loose_box();
        let l = m.add_layer("Lid").unwrap();
        assert_eq!(m.assign_layer(&[top], &[], &[], l).unwrap(), 1);
        assert_eq!(m.mesh().layer_of(top), l as u16);
        assert!(!m.mesh().is_hidden(top), "on, so shown");
        m.set_layer_visible(l, false).unwrap();
        let mesh = m.mesh().to_mesh();
        assert!(mesh.is_hidden(top) && m.mesh().is_hidden(top));
        assert!(!m.has_hidden(), "Unhide All has nothing to do: it is the layer that hides it");
        assert!(mesh.face_triangles()[top].is_empty(), "not drawn or picked");
        assert!(mesh.face_triangles_with(true)[top].is_empty(), "View > Hidden Geometry does not show it");
        let doc = m.document();
        assert!(doc.has_hidden());
        assert_eq!(doc.without_hidden().root.mesh.faces.len(), 5, "left out of an export");
        assert_eq!(doc.flatten().faces.len(), 5);
        assert_eq!(mesh.visible_edges().len(), mesh.all_edges().len(), "every edge is shared with a face that is shown: they stay");
        m.set_layer_visible(l, true).unwrap();
        assert!(!m.mesh().is_hidden(top));
        assert_eq!(m.document().flatten().faces.len(), 6);
        assert!(m.undo());
        assert!(m.mesh().is_hidden(top), "switching a layer is an undo step");
        assert!(m.undo());
        assert!(!m.mesh().is_hidden(top));
        assert_eq!(m.mesh().layer_of(top), l as u16, "the face is still on its layer");
        // Hide and a layer are separate: unhiding shows a hidden face, not one on a layer that is off
        m.hide(&[top], &[], &[]).unwrap();
        m.set_layer_visible(l, false).unwrap();
        m.unhide_all();
        assert!(m.mesh().is_hidden(top), "still off with its layer");
        m.set_layer_visible(l, true).unwrap();
        assert!(!m.mesh().is_hidden(top));
    }

    #[test]
    fn an_edge_or_a_line_on_a_layer_that_is_off_is_not_drawn_or_snapped_to() {
        let mut m = Model::new();
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        m.add_line([0.0, 1.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        let l = m.add_layer("Guides").unwrap();
        let [a, b] = m.mesh().lines[1];
        m.assign_layer(&[], &[[a, b]], &[], l).unwrap();
        assert_eq!(m.mesh().to_mesh().visible_edges().len(), 2);
        m.set_layer_visible(l, false).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.visible_edges().len(), 1);
        assert!(mesh.edge_hidden(a, b) && m.mesh().edge_hidden(a, b));
        assert_eq!(m.document().without_hidden().root.mesh.lines.len(), 1, "left out of an export");
        assert!(m.assign_layer(&[], &[[a, 99]], &[], l).is_err(), "no such edge");
    }

    #[test]
    fn a_group_on_a_layer_that_is_off_is_not_drawn_or_exported() {
        let (mut m, i, _) = cube_component();
        let l = m.add_layer("Furniture").unwrap();
        m.assign_layer(&[], &[], &[i], l).unwrap();
        assert_eq!(m.instances()[i].layer, l as u16);
        assert_eq!(m.flatten().faces.len(), 6);
        m.set_layer_visible(l, false).unwrap();
        assert_eq!(m.flatten().faces.len(), 0);
        assert!(m.parts().0.iter().all(|(_, mesh)| mesh.faces.is_empty()), "not drawn or picked");
        assert!(m.document().without_hidden().root.instances.is_empty());
        let (inside, rest) = m.hidden_parts();
        assert!(inside.is_empty() && rest.faces.is_empty(), "and not shown faded either");
        m.set_layer_visible(l, true).unwrap();
        assert_eq!(m.flatten().faces.len(), 6);
        assert!(m.assign_layer(&[], &[], &[7], l).is_err() && m.assign_layer(&[], &[], &[i], 9).is_err());
    }

    #[test]
    fn deleting_a_layer_moves_what_is_on_it_to_layer0_and_renumbers_the_rest() {
        let (mut m, top) = loose_box();
        let a = m.add_layer("A").unwrap();
        let b = m.add_layer("B").unwrap();
        let bottom = (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[2] < -0.9).unwrap();
        m.assign_layer(&[top], &[], &[], a).unwrap();
        m.assign_layer(&[bottom], &[], &[], b).unwrap();
        m.add_page("P", PageCamera { target: [0.0; 3], distance: 1.0, yaw: 0.0, pitch: 0.0, ortho: false }, "shaded", true).unwrap();
        m.set_layer_visible(b, false).unwrap();
        m.update_page(0, PageCamera { target: [0.0; 3], distance: 1.0, yaw: 0.0, pitch: 0.0, ortho: false }, "shaded", true).unwrap();
        assert_eq!(m.pages()[0].layers_off, [b as u16]);
        assert!(m.set_current_layer(b));
        m.delete_layer(a).unwrap();
        assert_eq!(m.mesh().layer_of(top), 0, "back on Layer0");
        assert_eq!(m.mesh().layer_of(bottom), 1, "B is layer 1 now");
        assert_eq!(m.current_layer(), 1, "the current layer is still B");
        assert_eq!(m.pages()[0].layers_off, [1]);
        assert!(m.mesh().is_hidden(bottom) && !m.mesh().is_hidden(top), "B is still off");
        m.delete_layer(1).unwrap();
        assert_eq!(m.mesh().layer_of(bottom), 0);
        assert!(!m.mesh().is_hidden(bottom), "on Layer0, which is on");
        assert_eq!(m.current_layer(), 0, "the current layer was deleted");
        assert!(m.pages()[0].layers_off.is_empty());
        assert!(m.undo() && m.undo());
        assert_eq!((m.mesh().layer_of(top), m.mesh().layer_of(bottom)), (a as u16, b as u16), "undo puts them back");
    }

    #[test]
    fn new_geometry_lands_on_the_current_layer() {
        let mut m = Model::new();
        let l = m.add_layer("Plan").unwrap();
        let f0 = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(m.mesh().layer_of(f0), 0, "Layer0 is current to begin with");
        assert!(m.set_current_layer(l) && !m.set_current_layer(9));
        let f1 = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!((m.mesh().layer_of(f0), m.mesh().layer_of(f1)), (0, l as u16), "the old face stays");
        let [a, b] = [m.mesh().face_vertices(f1)[0], m.mesh().face_vertices(f1)[1]];
        assert_eq!(m.mesh().edge_layer(a, b), l as u16, "its edges with it");
        m.add_line([9.0, 0.0, 0.0], [9.0, 5.0, 0.0]).unwrap();
        assert_eq!(m.mesh().edge_layers.len(), 5, "four edges and the line");
        let g = m.make_group(&[f1], &[], false).unwrap();
        assert_eq!(m.instances()[g].layer, l as u16, "a group made is on it too");
        m.set_current_layer(0);
        m.set_layer_visible(l, false).unwrap();
        let f2 = m.add_rectangle([0.0, 5.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert!(!m.mesh().is_hidden(f2));
        assert_eq!(m.flatten().faces.len(), 2, "the group is off with its layer; two plain faces are drawn");
    }

    #[test]
    fn an_edit_that_erases_and_adds_faces_puts_the_new_ones_on_the_current_layer_and_no_others() {
        let mut m = Model::new();
        let l = m.add_layer("Plan").unwrap() as u16;
        let base = m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        let drawn = m.mesh().face_id(base);
        m.set_current_layer(l as usize);
        // the face is taken out and its far copy, a base and four walls put in: six faces where there was one, so the
        // old rule (everything past the old count is new) tagged five of the six and missed a new face before the end
        let far = m.push_pull(base, 1.0).unwrap();
        assert_eq!(m.mesh().face_count(), 6);
        for f in 0..6 {
            let want = if m.mesh().face_id(f) == drawn { 0 } else { l };
            assert_eq!(m.mesh().layer_of(f), want, "face {f} (the pushed one is {far})");
        }
        assert_eq!(m.mesh().face_index(drawn), Some(far), "the face that was pushed is the far one");
        // undo puts the face and its layer back
        m.undo();
        assert_eq!(m.mesh().face_count(), 1);
        assert_eq!(m.mesh().face_id(0), drawn);
        assert_eq!(m.mesh().layer_of(0), 0);
    }

    #[test]
    fn faces_of_different_layers_stay_apart_when_coplanar_faces_are_merged() {
        let mut m = Model::new();
        let l = m.add_layer("Other").unwrap();
        let a = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.set_current_layer(l);
        m.add_rectangle([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        assert_eq!(m.mesh().face_count(), 2, "{a}");
        assert_eq!(m.mesh().layer_of(1), l as u16);
        let (merged, _) = crate::merge::merge_coplanar(&m.mesh().to_mesh(), 1e-9);
        assert_eq!(merged.faces.len(), 2);
        assert_eq!((merged.layer_of(0), merged.layer_of(1)), (0, l as u16));
    }

    fn view(yaw: f64) -> PageCamera {
        PageCamera { target: [1.0, 2.0, 3.0], distance: 10.0, yaw, pitch: 0.5, ortho: false }
    }

    #[test]
    fn a_scene_saves_the_camera_the_layers_and_the_style_and_goes_back_to_them() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        let b = m.add_layer("B").unwrap();
        m.set_layer_visible(a, false).unwrap();
        let first = m.add_page("Front", view(0.1), "wireframe", false).unwrap();
        assert!(m.add_page("Front", view(0.2), "shaded", true).is_err(), "names are unique");
        assert!(m.add_page(" ", view(0.2), "shaded", true).is_err());
        m.set_layer_visible(a, true).unwrap();
        m.set_layer_visible(b, false).unwrap();
        let second = m.add_page("Back", view(3.0), "shaded", true).unwrap();
        assert_eq!((first, second), (0, 1));
        assert_eq!(m.pages()[0].layers_off, [a as u16]);
        assert_eq!(m.pages()[1].layers_off, [b as u16]);
        let page = m.show_page(0).unwrap();
        assert_eq!((page.camera, page.style.as_str(), page.back_edges), (view(0.1), "wireframe", false));
        assert_eq!(m.layers().iter().map(|l| l.visible).collect::<Vec<_>>(), [true, false, true]);
        let steps = m.undo.len();
        m.show_page(0).unwrap();
        assert_eq!(m.undo.len(), steps, "already so: nothing recorded");
        assert!(m.show_page(5).is_none());
        // a layer made after the scene was saved is shown when it is visited
        m.add_layer("C").unwrap();
        m.set_layer_visible(3, false).unwrap();
        m.show_page(1).unwrap();
        assert_eq!(m.layers().iter().map(|l| l.visible).collect::<Vec<_>>(), [true, true, false, true]);
        // switching C off now changes nothing, so that step is gone: undo takes back adding C, and the scene's layers stay
        assert!(m.undo());
        assert_eq!(m.layers().iter().map(|l| l.visible).collect::<Vec<_>>(), [true, true, false]);
    }

    /// DAE-46: going to a scene is not an undo step (SketchUp's way, as the camera's moves are not): undo and redo take
    /// back the edits around it and leave the layers as the scene set them. It is a change to save.
    #[test]
    fn going_to_a_scene_is_not_an_undo_step_and_undo_keeps_its_layers() {
        let (mut m, top) = loose_box();
        let a = m.add_layer("A").unwrap();
        m.assign_layer(&[top], &[], &[], a).unwrap();
        m.set_layer_visible(a, false).unwrap();
        m.add_page("Without A", view(0.0), "shaded", true).unwrap();
        m.set_layer_visible(a, true).unwrap();
        let faces = m.mesh().face_count();
        m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let (steps, state) = (m.undo.len(), m.state());
        m.show_page(0).unwrap();
        assert_eq!(m.undo.len(), steps - 2, "no step recorded, and the two that only switched A, which change nothing now, gone");
        assert_ne!(m.state(), state, "the layers changed: a change to save");
        assert!(m.mesh().is_hidden(top) && !m.layers()[a].visible);
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), faces, "the rectangle is taken back");
        assert!(m.mesh().is_hidden(top) && !m.layers()[a].visible, "and A stays off, as the scene left it");
        assert!(m.redo());
        assert_eq!(m.mesh().face_count(), faces + 1);
        assert!(m.mesh().is_hidden(top) && !m.layers()[a].visible);
        // even back past the step that switched it on
        assert!(m.undo() && m.undo());
        assert!(m.mesh().is_hidden(top) && !m.layers()[a].visible);
        assert_eq!(m.document().without_hidden().root.mesh.faces.len(), 5, "what is drawn and exported follows");
    }

    /// DAE-46: going to a scene gives the whole history its layers, each followed through the steps that renamed it (a
    /// layer is not found by its name alone), and drops the steps that only switched layers, before and after: undo and
    /// redo always change something.
    #[test]
    fn going_to_a_scene_follows_a_renamed_layer_back_and_drops_the_steps_that_change_nothing() {
        let mut m = Model::new();
        let old = m.add_layer("Old").unwrap();
        m.set_layer_visible(old, false).unwrap();
        m.add_page("Bare", view(0.0), "shaded", true).unwrap();
        m.set_layer_visible(old, true).unwrap();
        m.set_current_layer(old);
        m.rename_layer(old, "New").unwrap();
        m.show_page(0).unwrap();
        let shown = |m: &Model| m.layers().iter().map(|l| (l.name.clone(), l.visible)).collect::<Vec<_>>();
        assert_eq!(shown(&m), [("Layer0".into(), true), ("New".into(), false)]);
        // the history now: adding Old, adding the scene, renaming it (switching it off and on again change nothing)
        assert_eq!(m.undo.len(), 3);
        assert!(m.undo());
        assert_eq!(shown(&m), [("Layer0".into(), true), ("Old".into(), false)], "the rename undone: still off, as the scene has it");
        assert_eq!(m.current_layer(), old as u16, "and still the current layer");
        assert!(m.undo());
        assert!(m.pages().is_empty() && !m.layers()[old].visible);
        // a step to redo that only switches a layer as the scene does is dropped too
        assert!(m.redo() && m.redo());
        m.set_layer_visible(old, true).unwrap();
        m.add_page("All", view(1.0), "shaded", true).unwrap();
        m.set_layer_visible(old, false).unwrap();
        assert!(m.undo() && m.can_redo());
        m.show_page(0).unwrap();
        assert!(!m.can_redo(), "switching New off again would change nothing now");
        assert!(m.undo(), "undo takes back adding the scene All");
        assert_eq!(m.pages().len(), 1);
        assert_eq!(shown(&m), [("Layer0".into(), true), ("New".into(), false)]);
    }

    /// DAE-46: a group or component on a layer that is off is not opened (nothing in it may be picked), and one that is
    /// open is closed when its layer goes off, by the Layers panel, a scene, or an undo.
    #[test]
    fn a_group_on_a_layer_that_is_off_is_not_opened_and_is_closed_when_its_layer_goes_off() {
        let (mut m, i, _) = cube_component();
        let l = m.add_layer("Furniture").unwrap();
        m.assign_layer(&[], &[], &[i], l).unwrap();
        m.set_layer_visible(l, false).unwrap();
        m.add_page("Bare", view(0.0), "shaded", true).unwrap();
        assert_eq!(m.open(i), Err(TopologyError::LayerOff));
        assert!(m.open_path().is_empty());
        m.set_layer_visible(l, true).unwrap();
        m.open(i).unwrap();
        assert_eq!(m.open_layer(), l as u16, "its inside shows its layer with Colour by Layer");
        m.set_layer_visible(l, false).unwrap();
        assert!(m.open_path().is_empty(), "switched off while open: closed");
        assert_eq!(m.mesh().face_count(), 0, "the loose geometry outside is being edited again");
        assert!(m.undo());
        assert_eq!(m.open_path(), [i], "undo opens it again, its layer on");
        assert!(m.redo());
        assert!(m.open_path().is_empty());
        // an edit inside it, then a scene that switches it off: closed, and undoing that edit does not open it again
        assert!(m.undo());
        m.add_rectangle([0.2, 0.2, 1.0], [0.5, 0.0, 0.0], [0.0, 0.5, 0.0]).unwrap();
        m.show_page(0).unwrap();
        assert!(m.open_path().is_empty());
        assert!(m.undo());
        assert!(m.open_path().is_empty(), "the step was made inside it, but its layer is off now");
        assert_eq!(m.scene.defs[m.instances()[i].def].ctx.mesh.faces.len(), 6, "the edit inside is taken back");
        let mut flat = Mesh::new();
        m.scene.flatten_instance(&m.instances()[i], &Xform::IDENTITY, &mut flat);
        assert!(flat.faces.is_empty(), "nothing of it is drawn or picked");
    }

    /// DAE-46: a layer's colour (View > Colour by Layer) is set as one undo step; a run of colours for one layer with
    /// nothing between is one step.
    #[test]
    fn a_layer_s_colour_is_one_undo_step_and_a_drag_in_the_picker_is_one_too() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        let b = m.add_layer("B").unwrap();
        assert_eq!([0, a, b].map(|i| m.layers()[i].color), [0, 1, 2].map(crate::scene::layer_color), "each a colour of its own");
        let (steps, given) = (m.undo.len(), m.layers()[a].color);
        for k in 0..5 {
            m.set_layer_color(a, [10 * k, 20, 30]).unwrap();
        }
        assert_eq!(m.undo.len(), steps + 1, "one step");
        assert_eq!(m.layers()[a].color, [40, 20, 30]);
        let after = m.state();
        m.set_layer_color(b, [1, 2, 3]).unwrap();
        m.set_layer_color(a, [9, 9, 9]).unwrap();
        assert_eq!(m.undo.len(), steps + 3, "another layer between: steps of their own");
        assert!(m.undo() && m.undo());
        assert_eq!((m.state(), m.layers()[a].color, m.layers()[b].color), (after, [40, 20, 30], crate::scene::layer_color(2)));
        // an undo then a colour for the same layer: a step of its own, so redo is not lost into it
        m.set_layer_color(a, [7, 7, 7]).unwrap();
        assert!(m.undo());
        assert_eq!(m.layers()[a].color, [40, 20, 30]);
        assert!(m.undo());
        assert_eq!(m.layers()[a].color, given);
        assert!(m.set_layer_color(9, [0; 3]).is_err());
        // a layer made after one is deleted takes the colour that is free, not one another layer has
        m.delete_layer(a).unwrap();
        let c = m.add_layer("C").unwrap();
        assert_eq!(m.layers().iter().map(|l| l.color).collect::<Vec<_>>(), [0, 2, 1].map(crate::scene::layer_color));
        assert_eq!(m.layers()[c].name, "C");
    }

    /// DAE-46: a face Push/Pull moves keeps its layer, and so does every face it reshapes; only the faces it makes go on the
    /// current layer.
    #[test]
    fn push_pull_keeps_the_layers_of_the_faces_it_moves_and_reshapes() {
        let (mut m, top) = loose_box();
        let (t, s, n) = (m.add_layer("Top").unwrap(), m.add_layer("Sides").unwrap(), m.add_layer("New").unwrap());
        let sides: Vec<usize> = (0..m.mesh().face_count()).filter(|&f| m.mesh().face_normal(f)[2].abs() < 0.1).collect();
        m.assign_layer(&[top], &[], &[], t).unwrap();
        m.assign_layer(&sides, &[], &[], s).unwrap();
        let before: std::collections::HashMap<crate::FaceId, u16> =
            (0..m.mesh().face_count()).map(|f| (m.mesh().face_id(f), m.mesh().layer_of(f))).collect();
        m.set_current_layer(n);
        let (top, side) = (m.mesh().face_id(top), m.mesh().face_id(sides[0]));
        for (face, d) in [(top, 1.0), (side, 0.5), (top, -0.5)] {
            let f = m.mesh().face_index(face).unwrap();
            m.push_pull(f, d).unwrap();
            let mesh = m.mesh();
            for f in 0..mesh.face_count() {
                let want = before.get(&mesh.face_id(f)).copied().unwrap_or(n as u16);
                assert_eq!(mesh.layer_of(f), want, "face {f} after pushing by {d}");
            }
        }
        assert!(m.mesh().is_closed());
        assert_eq!(m.mesh().euler_characteristic(), 2);
        assert!(m.mesh().signed_volume() > 2.0);
    }

    /// DAE-46: the Solid Tools rebuild the faces: each face of the result is on the layer of the face it came from, one
    /// from a face on Layer0 too (none goes on the current layer), and the result is on the first solid's layer.
    #[test]
    fn the_solid_tools_keep_each_face_on_the_layer_of_the_face_it_came_from() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(a);
        let f = m.add_rectangle([0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(f, 2.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let first = m.make_group(&all, &[], false).unwrap();
        m.set_current_layer(0);
        let f = m.add_rectangle([1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
        m.push_pull(f, 2.0).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let second = m.make_group(&all, &[], false).unwrap();
        m.set_current_layer(c);
        let made = m.solid_tool(first, second, SolidTool::Union).unwrap();
        let mut w = Mesh::new();
        m.scene.flatten_instance(&m.instances()[made[0]], &Xform::IDENTITY, &mut w);
        assert!((HalfEdgeMesh::from_mesh(&w).unwrap().signed_volume() - 12.0).abs() < 1e-9);
        let at_x = |x: f64| (0..w.faces.len()).find(|&f| w.faces[f].iter().all(|&v| (w.positions[v as usize][0] - x).abs() < 1e-9));
        assert_eq!((w.layer_of(at_x(0.0).unwrap()), w.layer_of(at_x(3.0).unwrap())), (a as u16, 0), "the end of each box");
        assert!((0..w.faces.len()).all(|f| w.layer_of(f) != c as u16));
        assert_eq!(m.instances()[made[0]].layer, a as u16, "the group made by A");
    }

    /// DAE-46: as SketchUp's models mostly are, the faces on Layer0 and the groups on layers: what a Solid Tool makes is on
    /// the layer of the solid it is made from (the first; for Subtract and Trim the one cut, for Split each part its
    /// own's), so switching that layer off hides it. The faces in it stay on Layer0.
    #[test]
    fn a_solid_tool_s_result_is_on_the_layer_of_the_group_it_is_made_from() {
        use SolidTool::*;
        // two 2 x 2 x 2 boxes overlapping by half, each a group on the layer given, its faces on Layer0
        let boxes = |layers: [usize; 2]| {
            let mut m = Model::new();
            m.add_layer("A").unwrap();
            m.add_layer("B").unwrap();
            let mut groups = Vec::new();
            for (x, layer) in [0.0, 1.0].into_iter().zip(layers) {
                let f = m.add_rectangle([x, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
                m.push_pull(f, 2.0).unwrap();
                let all: Vec<usize> = (0..m.mesh().face_count()).collect();
                let g = m.make_group(&all, &[], false).unwrap();
                m.assign_layer(&[], &[], &[g], layer).unwrap();
                groups.push(g);
            }
            (m, groups)
        };
        for (tool, layers, want) in [
            (Union, [1, 1], vec![1]),
            (OuterShell, [1, 2], vec![1]),
            (Intersect, [1, 2], vec![1]),
            (Subtract, [2, 1], vec![1]),
            (Trim, [2, 1], vec![1]),
            (Split, [1, 2], vec![1, 2, 1]),
        ] {
            let (mut m, g) = boxes(layers);
            let made = m.solid_tool(g[0], g[1], tool).unwrap();
            assert_eq!(made.iter().map(|&i| m.instances()[i].layer).collect::<Vec<_>>(), want, "{tool:?}");
            for &i in &made {
                let mesh = &m.scene.defs[m.instances()[i].def].ctx.mesh;
                assert!((0..mesh.faces.len()).all(|f| mesh.layer_of(f) == 0), "{tool:?}");
            }
        }
        // a Union of two groups on A is gone with A
        let (mut m, g) = boxes([1, 1]);
        m.solid_tool(g[0], g[1], Union).unwrap();
        m.set_layer_visible(1, false).unwrap();
        assert!(m.document().without_hidden().root.instances.is_empty());
        // Outer Shell over several: the first one's layer
        let (mut m, g) = boxes([1, 2]);
        let made = m.solid_tool_all(&[g[1], g[0]], SolidTool::OuterShell).unwrap();
        assert_eq!(m.instances()[made].layer, 2);
    }

    /// DAE-46: Follow Me, Offset outward and Add Detail make faces from a face: what they make is on its layer, edges too;
    /// from a face on Layer0, on the current layer, as anything drawn is.
    #[test]
    fn follow_me_offset_and_add_detail_keep_the_layer_of_the_face_they_start_from() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(a);
        let f = m.add_rectangle([0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        m.set_current_layer(c);
        m.follow_me(f, &[[0.0; 3], [3.0, 0.0, 0.0]], false).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.faces.len(), 6);
        assert!((0..mesh.faces.len()).all(|f| mesh.layer_of(f) == a as u16), "walls and caps on the profile's layer");
        assert!(mesh.all_edges().iter().all(|&(x, y)| mesh.edge_layer(x, y) == a as u16), "and their edges");
        // a profile on Layer0 makes its faces on the current layer
        let mut m = Model::new();
        let c = m.add_layer("C").unwrap();
        let f = m.add_rectangle([0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        m.set_current_layer(c);
        m.follow_me(f, &[[0.0; 3], [3.0, 0.0, 0.0]], false).unwrap();
        assert!((0..m.mesh().face_count()).all(|f| m.mesh().layer_of(f) == c as u16));
        // Offset outward: the ring is on the face's layer
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        m.set_current_layer(a);
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let inner = m.mesh().face_id(f);
        m.set_current_layer(0);
        let ring = m.offset_outward(f, &[[-1.0, -1.0, 0.0], [2.0, -1.0, 0.0], [2.0, 2.0, 0.0], [-1.0, 2.0, 0.0]]).unwrap();
        let outer = m.mesh().face_vertices(ring);
        assert_eq!((m.mesh().layer_of(ring), m.mesh().edge_layer(outer[0], outer[1])), (a as u16, a as u16));
        // Add Detail: the triangles stay on the face's layer
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        let f = m.mesh().face_index(inner).unwrap();
        m.add_detail(&[f]).unwrap();
        let mesh = m.mesh();
        assert_eq!(mesh.face_count(), 5, "the ring and four triangles");
        assert!((0..mesh.face_count()).all(|f| mesh.layer_of(f) == a as u16));
    }

    #[test]
    fn a_scene_is_updated_renamed_and_deleted_as_undo_steps() {
        let mut m = Model::new();
        let a = m.add_layer("A").unwrap();
        m.add_page("One", view(0.0), "shaded", true).unwrap();
        m.add_page("Two", view(1.0), "shaded", true).unwrap();
        m.set_layer_visible(a, false).unwrap();
        m.update_page(0, view(2.0), "monochrome", false).unwrap();
        let p = &m.pages()[0];
        assert_eq!((p.camera, p.style.as_str(), p.back_edges, p.layers_off.clone()), (view(2.0), "monochrome", false, vec![a as u16]));
        assert!(m.update_page(7, view(0.0), "shaded", true).is_err());
        assert!(m.rename_page(0, "Two").is_err());
        m.rename_page(0, "Plan").unwrap();
        assert_eq!(m.pages()[0].name, "Plan");
        m.delete_page(1).unwrap();
        assert_eq!(m.pages().len(), 1);
        assert!(m.delete_page(1).is_err() && m.rename_page(1, "x").is_err());
        assert!(m.undo());
        assert_eq!(m.pages().len(), 2, "the delete is undone");
        assert!(m.undo());
        assert_eq!(m.pages()[0].name, "One", "and the rename");
        assert!(m.undo());
        assert_eq!(m.pages()[0].camera, view(0.0), "and the update");
    }

    #[test]
    fn chamfer_and_fillet_are_one_undo_step_and_a_refusal_changes_nothing() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let mesh = m.mesh().to_mesh();
        let at = |p: [f64; 3]| mesh.positions.iter().position(|&q| q == p).unwrap() as u32;
        let e = [at([1.0, 0.0, 0.0]), at([1.0, 0.0, 1.0])];
        let (faces, revision) = (m.mesh().face_count(), m.revision());
        let err = m.chamfer(&[e], 2.0).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert_eq!((m.mesh().face_count(), m.revision()), (faces, revision));
        m.chamfer(&[e], 0.2).unwrap();
        assert!((m.mesh().signed_volume() - 0.98).abs() < 1e-12);
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), faces);
        assert!((m.mesh().signed_volume() - 1.0).abs() < 1e-12);
        m.fillet(&[e], 0.2, 8).unwrap();
        assert_eq!(m.mesh().face_count(), faces + 8);
        assert!(m.mesh().is_closed());
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), faces);
        // a painted block rounded at a corner: the strips and the corner's ball are painted too, and it is one step
        let red = crate::Paint::from([200, 40, 40]);
        m.paint(&(0..faces).collect::<Vec<_>>(), Some(red)).unwrap();
        let corner = [at([0.0, 0.0, 1.0]), at([1.0, 0.0, 1.0]), at([1.0, 0.0, 0.0]), at([1.0, 1.0, 1.0])];
        let three = [[corner[1], corner[0]], [corner[1], corner[2]], [corner[1], corner[3]]];
        m.fillet(&three, 0.2, 4).unwrap();
        let rounded = m.mesh().to_mesh();
        assert_eq!(rounded.faces.len(), faces + 3 * 4 + 4 * 4);
        assert!(crate::inspect::inspect(&rounded, 1e-9).is_solid());
        assert!((0..rounded.faces.len()).all(|f| rounded.color_of(f) == Some(red)));
        assert!(m.undo());
        assert_eq!(m.mesh().face_count(), faces);
        // two of them meet in a mitre
        m.chamfer(&three[..2], 0.2).unwrap();
        assert!((m.mesh().signed_volume() - (1.0 - (0.04 - 0.008 / 3.0))).abs() < 1e-12);
    }

    /// DAE-50: a loose line cut in two, by a line drawn across it or from its middle, is the same line in two pieces: both
    /// keep its layer, Layer0 too (their ends' identities are new, the middle being a new corner), and only the line drawn
    /// goes on the current layer.
    #[test]
    fn a_loose_line_cut_in_two_keeps_its_layer_and_only_the_line_drawn_takes_the_current_one() {
        for (on_a, from) in [(true, -1.0), (false, -1.0), (false, 0.0)] {
            let mut m = Model::new();
            let a = m.add_layer("A").unwrap() as u16;
            let c = m.add_layer("C").unwrap() as u16;
            let layer = if on_a { a } else { 0 };
            m.set_current_layer(layer as usize);
            m.add_line([0.0; 3], [2.0, 0.0, 0.0]).unwrap();
            m.set_current_layer(c as usize);
            m.add_line([1.0, from, 0.0], [1.0, 1.0, 0.0]).unwrap();
            let mesh = m.mesh().to_mesh();
            assert_eq!(mesh.lines.len(), if from < 0.0 { 4 } else { 3 }, "two halves of each line cut");
            for &[x, y] in &mesh.lines {
                let along = mesh.positions[x as usize][1] == 0.0 && mesh.positions[y as usize][1] == 0.0;
                let ends = [mesh.positions[x as usize], mesh.positions[y as usize]];
                assert_eq!(mesh.edge_layer(x, y), if along { layer } else { c }, "{ends:?} (the line on layer {layer}, drawn from {from})");
            }
        }
    }

    /// DAE-50: a line erased and drawn again between the same two corners is a new line and goes on the current layer: also
    /// after a group was opened and closed, which leaves the top level's copy as it was then in the scene, and inside a group
    /// opened again, whose definition holds the line as it was when it was opened.
    #[test]
    fn a_line_drawn_again_where_one_was_erased_is_new_after_a_group_was_opened_and_closed() {
        let (mut m, g) = box_groups(&[([0.0; 3], [1.0; 3])]);
        let c = m.add_layer("C").unwrap();
        m.add_line([0.0, 5.0, 0.0], [2.0, 5.0, 0.0]).unwrap();
        m.open(g[0]).unwrap();
        m.add_line([0.0, 0.0, 1.0], [0.0, 1.0, 2.0]).unwrap();
        m.close();
        m.erase_line(0).unwrap();
        m.set_current_layer(c);
        m.add_line([0.0, 5.0, 0.0], [2.0, 5.0, 0.0]).unwrap();
        let [x, y] = m.mesh().lines[0];
        assert_eq!(m.mesh().to_mesh().edge_layer(x, y), c as u16, "at the top level");
        m.set_current_layer(0);
        m.open(g[0]).unwrap();
        m.erase_line(0).unwrap();
        m.set_current_layer(c);
        m.add_line([0.0, 0.0, 1.0], [0.0, 1.0, 2.0]).unwrap();
        let [x, y] = m.mesh().lines[0];
        assert_eq!(m.mesh().to_mesh().edge_layer(x, y), c as u16, "inside the group");
    }

    /// DAE-50 (found by DAE-46): Split removes two groups and adds three; the parts are found by their identities, not by
    /// counting, so with another layer current each stays on its solid's layer.
    #[test]
    fn split_keeps_each_part_on_its_solid_s_layer_whatever_layer_is_current() {
        let (mut m, g) = box_groups(&[([0.0; 3], [2.0, 2.0, 2.0]), ([1.0, 0.0, 0.0], [2.0, 2.0, 2.0])]);
        let a = m.add_layer("A").unwrap();
        let b = m.add_layer("B").unwrap();
        let c = m.add_layer("C").unwrap();
        m.assign_layer(&[], &[], &[g[0]], a).unwrap();
        m.assign_layer(&[], &[], &[g[1]], b).unwrap();
        m.set_current_layer(c);
        let made = m.solid_tool(g[0], g[1], SolidTool::Split).unwrap();
        let layers: Vec<u16> = made.iter().map(|&i| m.instances()[i].layer).collect();
        assert_eq!(layers, vec![a as u16, b as u16, a as u16], "the shared part on the first solid's layer");
    }

    /// DAE-50: a group made from groups is new and goes on the current layer; the groups in it are not new, and keep theirs
    /// (the count went down, so counting missed the new one).
    #[test]
    fn a_group_made_from_groups_goes_on_the_current_layer_and_the_groups_in_it_keep_theirs() {
        let (mut m, g) = box_groups(&[([0.0; 3], [1.0; 3]), ([2.0, 0.0, 0.0], [1.0; 3]), ([4.0, 0.0, 0.0], [1.0; 3])]);
        let ids: Vec<InstanceId> = g.iter().map(|&i| m.instances()[i].id).collect();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        let outer = m.make_group(&[], &[g[0], g[1]], false).unwrap();
        assert_eq!(m.instances().len(), 2);
        assert_eq!(m.instances()[outer].layer, c as u16, "the new group");
        let rest = m.instances().iter().position(|i| i.id == ids[2]).expect("the third group is the same one");
        assert_eq!(m.instances()[rest].layer, 0);
        let inner = &m.definition(m.instances()[outer].def).unwrap().ctx.instances;
        assert_eq!(inner.iter().map(|i| (i.id, i.layer)).collect::<Vec<_>>(), vec![(ids[0], 0), (ids[1], 0)], "the two inside it");
    }

    /// DAE-50: a copy is a new thing: a copy of a group on a layer keeps that layer, a copy of one on Layer0 goes on the
    /// current layer as anything made does, and the originals stay as they were.
    #[test]
    fn a_copied_group_is_new_and_keeps_its_layer_unless_it_is_on_layer0() {
        let (mut m, g) = box_groups(&[([0.0; 3], [1.0; 3]), ([2.0, 0.0, 0.0], [1.0; 3])]);
        let a = m.add_layer("A").unwrap();
        let c = m.add_layer("C").unwrap();
        m.assign_layer(&[], &[], &[g[0]], a).unwrap();
        m.set_current_layer(c);
        let ids: Vec<InstanceId> = m.instances().iter().map(|i| i.id).collect();
        let made = m.copy_instances(&g, &Xform::translation([0.0, 5.0, 0.0])).unwrap();
        assert_eq!(made.iter().map(|&i| m.instances()[i].layer).collect::<Vec<_>>(), vec![a as u16, c as u16]);
        assert!(made.iter().all(|&i| !ids.contains(&m.instances()[i].id)), "copies have identities of their own");
        assert_eq!(m.instances()[..2].iter().map(|i| (i.id, i.layer)).collect::<Vec<_>>(), vec![(ids[0], a as u16), (ids[1], 0)]);
    }

    /// DAE-50: Explode takes the faces, lines and groups out of the group as they are: they keep their identities (found
    /// again after the edit) and their layers (none is new, so none goes on the current layer).
    #[test]
    fn explode_keeps_the_identities_and_layers_of_what_comes_out() {
        let mut m = Model::new();
        let inner = box_at(&mut m, 0.0);
        let gi = m.make_group(&inner, &[], false).unwrap();
        let faces = box_at(&mut m, 4.0);
        m.add_line([4.0, 3.0, 0.0], [6.0, 3.0, 0.0]).unwrap();
        let outer = m.make_group(&faces, &[gi], false).unwrap();
        let def = m.definition(m.instances()[outer].def).unwrap().clone();
        let mut face_ids = def.ctx.mesh.face_ids.clone();
        face_ids.sort_unstable();
        let inner_id = def.ctx.instances[0].id;
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        m.explode(outer).unwrap();
        let mut now = m.mesh().face_ids().to_vec();
        now.sort_unstable();
        assert_eq!(now, face_ids, "the same faces");
        let mesh = m.mesh().to_mesh();
        assert!((0..mesh.faces.len()).all(|f| mesh.layer_of(f) == 0), "none went on the current layer");
        assert!(mesh.all_edges().iter().all(|&(a, b)| mesh.edge_layer(a, b) == 0), "nor an edge or the line");
        assert_eq!(m.instances().iter().map(|i| (i.id, i.layer)).collect::<Vec<_>>(), vec![(inner_id, 0)], "the group inside");
    }

    /// DAE-50: two copies of one component exploded: the first copy's faces keep the definition's identities, the second's
    /// get new ones (an identity names one face). Both are brought out as they are: neither goes on the current layer.
    #[test]
    fn exploding_two_copies_of_a_component_gives_the_second_new_identities_and_both_keep_their_layer() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let g = m.make_group(&faces, &[], true).unwrap();
        m.copy_instances(&[g], &Xform::translation([5.0, 0.0, 0.0])).unwrap();
        let mut ids = m.definition(m.instances()[0].def).unwrap().ctx.mesh.face_ids.clone();
        ids.sort_unstable();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        m.explode(0).unwrap();
        m.explode(0).unwrap();
        let mut now = m.mesh().face_ids().to_vec();
        now.sort_unstable();
        now.dedup();
        assert_eq!(now.len(), 12, "twelve faces, each its own");
        assert_eq!(ids.iter().filter(|id| now.contains(id)).count(), 6, "the first copy's are the definition's");
        let mesh = m.mesh().to_mesh();
        assert!((0..12).all(|f| mesh.layer_of(f) == 0), "on Layer0, as in the component");
        assert!(mesh.all_edges().iter().all(|&(a, b)| mesh.edge_layer(a, b) == 0));
    }

    /// DAE-50: Explode makes nothing new, also where what comes out welds onto what is there: a line whose end lands on a
    /// corner here ends at that corner (other ends, so its ends' identities are not its own any more) and stays on its layer.
    #[test]
    fn a_line_explode_welds_onto_a_corner_here_keeps_its_layer() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let g = m.make_group(&faces, &[], false).unwrap();
        m.open(g).unwrap();
        m.add_line([2.0, 0.0, 0.0], [3.0, 0.0, 0.0]).unwrap();
        m.close();
        m.add_line([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]).unwrap();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        m.explode(g).unwrap();
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.lines.len(), 2);
        let corner = mesh.positions.iter().filter(|p| **p == [3.0, 0.0, 0.0]).count();
        assert_eq!(corner, 1, "the two lines meet at one corner");
        assert!(mesh.lines.iter().all(|&[a, b]| mesh.edge_layer(a, b) == 0), "the lines stay on Layer0");
        assert!((0..mesh.faces.len()).all(|f| mesh.layer_of(f) == 0), "and so do the faces");
    }

    /// DAE-50: Mirror in place flips the same faces (they keep their identities); a mirror copy is new faces beside them.
    #[test]
    fn a_mirror_keeps_the_faces_identities_and_a_mirror_copy_gives_new_ones() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let mut ids = m.mesh().face_ids().to_vec();
        ids.sort_unstable();
        m.mirror(&faces, &[], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        let mut now = m.mesh().face_ids().to_vec();
        now.sort_unstable();
        assert_eq!(now, ids, "the same six faces, flipped");
        let all: Vec<usize> = (0..6).collect();
        m.mirror(&all, &[], &[], [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], true).unwrap();
        let mut now = m.mesh().face_ids().to_vec();
        now.sort_unstable();
        now.dedup();
        assert_eq!(now.len(), 12);
        assert_eq!(ids.iter().filter(|id| now.contains(id)).count(), 6, "the originals are still themselves");
    }

    /// DAE-50: a line flipped in place away from a line it shares a corner with: the corner is split in two, and the flipped
    /// one keeps its identity, so the flipped line is still itself (found again) and stays on its layer, Layer0 too; the
    /// line left behind stays where it was, on its layer.
    #[test]
    fn a_line_mirrored_away_from_a_line_it_shares_a_corner_with_keeps_its_identity_and_layer() {
        let mut m = Model::new();
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        let c = m.add_layer("C").unwrap();
        m.set_current_layer(c);
        let mesh = m.mesh().to_mesh();
        let up = |mesh: &Mesh, x: f64| {
            mesh.lines.iter().copied().find(|&[a, b]| mesh.positions[a as usize][0] == x && mesh.positions[b as usize][0] == x)
        };
        let seg = up(&mesh, 1.0).expect("the line up");
        let id = m.mesh().edge_id(seg);
        m.mirror(&[], &[seg], &[], [2.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        let mesh = m.mesh().to_mesh();
        let flipped = up(&mesh, 3.0).expect("flipped across x = 2");
        assert_eq!(m.mesh().edge_indices(&[id]), vec![Some([flipped[0].min(flipped[1]), flipped[0].max(flipped[1])])], "the same line");
        assert_eq!(mesh.lines.len(), 2);
        assert!(mesh.lines.iter().all(|&[a, b]| mesh.edge_layer(a, b) == 0), "both on Layer0");
        let along = mesh.lines.iter().find(|&&l| l != flipped).unwrap().map(|v| mesh.positions[v as usize]);
        assert_eq!(along, [[0.0; 3], [1.0, 0.0, 0.0]], "the line left behind");
    }

    /// DAE-98: a line flipped in place onto a corner already there is welded to it, and the corner keeps its own identity, so
    /// the line is known by other ends afterwards: the model says which, so a selection follows it, through undo and redo
    /// too, and only right after the change.
    #[test]
    fn a_line_mirrored_onto_a_corner_already_there_is_followed_to_its_new_ends_through_undo_and_redo() {
        let mut m = Model::new();
        m.add_line([3.0, 0.0, 0.0], [4.0, 0.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]).unwrap();
        // the line up at `x`, by its ends' numbers (lower first)
        let up = |m: &Model, x: f64| {
            let p = |v: u32| m.mesh().positions[v as usize];
            m.mesh().lines.iter().find(|&&[a, b]| p(a)[0] == x && p(b)[0] == x).map(|&[a, b]| [a.min(b), a.max(b)])
        };
        // the edges `ids` name that are there, as a selection finds them
        let found = |m: &Model, ids: &[[VertexId; 2]]| m.mesh().edge_indices(ids).into_iter().flatten().collect::<Vec<_>>();
        let line = up(&m, 1.0).expect("the line up");
        let id = m.mesh().edge_id(line);
        m.mirror(&[], &[line], &[], [2.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        let flipped = up(&m, 3.0).expect("flipped across x = 2");
        let mesh = m.mesh().to_mesh();
        assert_eq!(mesh.positions.iter().filter(|p| **p == [3.0, 0.0, 0.0]).count(), 1, "welded to the corner there");
        assert!(found(&m, &[id]).is_empty(), "known by other ends");
        let now = m.edges_after(&[id]);
        assert_eq!(found(&m, &now), vec![flipped], "followed there");
        // undo and redo, each followed from what is found before it (the selection, taken again)
        assert!(m.undo());
        assert_eq!(found(&m, &m.edges_after(&now)), vec![line], "undone: known by its old ends again");
        assert!(m.redo());
        assert_eq!(found(&m, &m.edges_after(&[id])), vec![flipped], "redone");
        // only right after the change: the next one renames nothing
        m.add_line([0.0, 5.0, 0.0], [1.0, 5.0, 0.0]).unwrap();
        assert_eq!(m.edges_after(&[id]), vec![id]);
    }

    /// DAE-98: where Mirror in place flips a corner away from what stays, the corner is split in two and the one left behind
    /// is new, so an edge of what stays that ends there (a square's edge, picked with the line flipped; a face's edge is not
    /// flipped alone) is known by other ends too, and followed the same way.
    #[test]
    fn an_edge_left_behind_at_a_corner_a_mirror_splits_is_followed_to_its_new_ends_through_undo_and_redo() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_line([1.0, 0.0, 0.0], [1.0, -1.0, 0.0]).unwrap();
        let line = m.mesh().lines[0];
        // the square's edge along y = 0
        let bottom = |m: &Model| {
            let p = |v: u32| m.mesh().positions[v as usize];
            m.mesh().to_mesh().edges().into_iter().find(|&(a, b)| p(a)[1] == 0.0 && p(b)[1] == 0.0).map(|(a, b)| [a, b])
        };
        let found = |m: &Model, ids: &[[VertexId; 2]]| m.mesh().edge_indices(ids).into_iter().flatten().collect::<Vec<_>>();
        let edge = bottom(&m).expect("the square's bottom edge");
        let ids = [m.mesh().edge_id(line), m.mesh().edge_id(edge)];
        assert_eq!(m.mirror(&[], &[line, edge], &[], [3.0, 0.0, 0.0], [1.0, 0.0, 0.0], false), Ok(1), "the line alone");
        let mesh = m.mesh().to_mesh();
        let flipped = mesh.lines[0];
        assert_eq!(flipped.map(|v| mesh.positions[v as usize][0]), [5.0, 5.0], "flipped across x = 3");
        let flipped = [flipped[0].min(flipped[1]), flipped[0].max(flipped[1])];
        let left = bottom(&m).expect("the square's edge stays");
        assert_eq!(found(&m, &ids), vec![flipped], "the line flipped keeps its ends' identities, the edge left is known by others");
        let now = m.edges_after(&ids);
        assert_eq!(found(&m, &now), vec![flipped, left], "both followed");
        assert!(m.undo());
        assert_eq!(found(&m, &m.edges_after(&now)), vec![[line[0].min(line[1]), line[0].max(line[1])], edge], "undone");
        assert!(m.redo());
        assert_eq!(found(&m, &m.edges_after(&ids)), vec![flipped, left], "redone");
    }

    /// DAE-98: a square flipped in place against another, its edge welded onto the other's: the edge picked with it is followed
    /// onto the one they share (known by the other's ends), and undone, that one is both edges again.
    #[test]
    fn an_edge_welded_onto_an_edge_already_there_is_followed_and_is_both_again_when_undone() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.add_rectangle([2.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let found = |m: &Model, ids: &[[VertexId; 2]]| m.mesh().edge_indices(ids).into_iter().flatten().collect::<Vec<_>>();
        // the edge along y at `x`
        let at = |m: &Model, x: f64| {
            let p = |v: u32| m.mesh().positions[v as usize];
            m.mesh().to_mesh().edges().into_iter().find(|&(a, b)| p(a)[0] == x && p(b)[0] == x).map(|(a, b)| [a, b])
        };
        let left = (0..2).find(|&f| m.mesh().face_vertices(f).iter().all(|&v| m.mesh().positions[v as usize][0] < 1.5)).unwrap();
        let (edge, other) = (at(&m, 0.0).unwrap(), at(&m, 2.0).unwrap());
        let ids = [m.mesh().edge_id(edge), m.mesh().edge_id(other)];
        m.mirror(&[left], &[edge], &[], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0], false).unwrap();
        let shared = at(&m, 2.0).unwrap();
        assert!(at(&m, 0.0).is_none() && m.mesh().face_count() == 2, "the flipped square lies against the other");
        assert!(found(&m, &ids[..1]).is_empty(), "known by the other's ends");
        assert_eq!(found(&m, &m.edges_after(&ids[..1])), vec![shared], "followed onto the edge they share");
        assert!(m.undo());
        assert_eq!(found(&m, &m.edges_after(&ids[1..])), vec![edge, other], "undone: both edges");
    }

    /// DAE-98: a box's side pushed onto another box lands on its side back to back, and its corners are welded onto the
    /// corners there, which keep their identities: an edge of the side pushed is followed onto the edge the boxes share now,
    /// and undone, that one is both edges again.
    #[test]
    fn an_edge_a_push_welds_onto_corners_already_there_is_followed_through_undo_and_redo() {
        let mut m = Model::new();
        for x in [0.0, 2.0] {
            let f = m.add_rectangle([x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
        }
        let found = |m: &Model, ids: &[[VertexId; 2]]| m.mesh().edge_indices(ids).into_iter().flatten().collect::<Vec<_>>();
        // the edge along y on top at `x` (the bottoms are merged after the push)
        let at = |m: &Model, x: f64| {
            let p = |v: u32| m.mesh().positions[v as usize];
            let along = |v: u32| p(v)[0] == x && p(v)[2] == 1.0;
            m.mesh().to_mesh().edges().into_iter().find(|&(a, b)| along(a) && along(b)).map(|(a, b)| [a, b])
        };
        let (edge, other) = (at(&m, 1.0).unwrap(), at(&m, 2.0).unwrap());
        let ids = [m.mesh().edge_id(edge), m.mesh().edge_id(other)];
        let side =
            (0..m.mesh().face_count()).find(|&f| m.mesh().face_vertices(f).iter().all(|&v| m.mesh().positions[v as usize][0] == 1.0));
        m.push_pull(side.expect("the first box's side facing the other"), 1.0).unwrap();
        assert!((m.mesh().signed_volume() - 3.0).abs() < 1e-9 && m.mesh().euler_characteristic() == 2, "one solid");
        let shared = at(&m, 2.0).expect("the edge the boxes share");
        assert!(at(&m, 1.0).is_none() && found(&m, &ids[..1]).is_empty(), "known by the other box's corners");
        let now = m.edges_after(&ids[..1]);
        assert_eq!(found(&m, &now), vec![shared], "followed there");
        assert!(m.undo());
        assert_eq!(found(&m, &m.edges_after(&now)), vec![edge, other], "undone: both edges");
        assert!(m.redo());
        assert_eq!(found(&m, &m.edges_after(&ids[..1])), vec![shared], "redone");
    }

    /// A box's side pushed onto another box, as above, in a group of over a thousand faces, where the push is made on the faces
    /// near it ([`push_near`]): its welds are by identity, the same there, so the edge is followed through undo and redo as in
    /// a small model.
    #[test]
    fn an_edge_a_push_on_a_part_welds_onto_corners_already_there_is_followed_through_undo_and_redo() {
        let mut m = Model::new();
        let g = m.place_group(&sheet(40), false).unwrap();
        m.open(g).unwrap();
        // two boxes floating over the sheet
        for x in [0.0, 2.0] {
            let f = m.add_rectangle([x, 0.0, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
            m.push_pull(f, 1.0).unwrap();
        }
        assert!(m.mesh().face_count() > 1600);
        let found = |m: &Model, ids: &[[VertexId; 2]]| m.mesh().edge_indices(ids).into_iter().flatten().collect::<Vec<_>>();
        // the edge along y on top at `x`
        let at = |m: &Model, x: f64| {
            let p = |v: u32| m.mesh().positions[v as usize];
            let along = |v: u32| p(v)[0] == x && p(v)[2] == 4.0;
            m.mesh().to_mesh().edges().into_iter().find(|&(a, b)| along(a) && along(b)).map(|(a, b)| [a, b])
        };
        let (edge, other) = (at(&m, 1.0).unwrap(), at(&m, 2.0).unwrap());
        let ids = [m.mesh().edge_id(edge), m.mesh().edge_id(other)];
        let side = (0..m.mesh().face_count())
            .find(|&f| m.mesh().face_vertices(f).iter().all(|&v| m.mesh().positions[v as usize][0] == 1.0))
            .expect("the first box's side facing the other");
        let on_part = push_near(&mut m.mesh().clone(), side, 1.0);
        assert_eq!(on_part.map(|(_, welded, _)| welded.len()), Some(4), "made on a part, the side's corners welded");
        m.push_pull(side, 1.0).unwrap();
        let shared = at(&m, 2.0).expect("the edge the boxes share");
        assert!(at(&m, 1.0).is_none() && found(&m, &ids[..1]).is_empty(), "known by the other box's corners");
        let now = m.edges_after(&ids[..1]);
        assert_eq!(found(&m, &now), vec![shared], "followed there");
        assert!(m.undo());
        assert_eq!(found(&m, &m.edges_after(&now)), vec![edge, other], "undone: both edges");
        assert!(m.redo());
        assert_eq!(found(&m, &m.edges_after(&ids[..1])), vec![shared], "redone");
        // only right after the change: the next edit, a line on the sheet made on a part too, renames nothing
        m.add_line([30.5, 30.0, 0.0], [30.5, 31.0, 0.0]).unwrap();
        assert_eq!(m.edges_after(&ids[..1]), ids[..1].to_vec());
    }

    /// DAE-50: Move with Ctrl copies faces: the copies are new faces, the originals keep their identities.
    #[test]
    fn copied_faces_are_new_and_the_originals_keep_their_identities() {
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        let ids = m.mesh().face_ids().to_vec();
        let (made, _) = m.copy_all(&faces, &[], &[Xform::translation([3.0, 0.0, 0.0])]).unwrap();
        assert_eq!(made.len(), 6);
        for (f, id) in ids.iter().enumerate() {
            assert_eq!(m.mesh().face_index(*id), Some(f), "face {f} is still itself");
        }
        assert!(made.iter().all(|&f| !ids.contains(&m.mesh().face_id(f))), "the copies are new");
    }

    /// DAE-50: an edge (a loose line here) is known by its ends' identities, which stay with the vertices while their numbers
    /// change: a push that drops unused vertices renumbers the rest, and the line is found again, after undo and redo too.
    #[test]
    fn a_line_is_found_again_by_its_ends_identities_after_its_vertices_are_renumbered() {
        let mut m = Model::new();
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        m.add_line([0.0, 5.0, 0.0], [1.0, 5.0, 0.0]).unwrap();
        m.erase_line(0).unwrap();
        let line = m.mesh().lines[0];
        let id = m.mesh().edge_id(line);
        assert!(id.iter().all(|&v| v != 0));
        let f = m.add_rectangle([3.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let now = m.mesh().lines[0];
        assert_ne!(now, line, "the unused corners were dropped, so the line's corners have other numbers now");
        assert_eq!(m.mesh().edge_indices(&[id]), vec![Some([now[0].min(now[1]), now[0].max(now[1])])]);
        assert!(m.undo());
        assert_eq!(m.mesh().edge_indices(&[id]), vec![Some([line[0].min(line[1]), line[0].max(line[1])])]);
        assert!(m.redo());
        assert_eq!(m.mesh().edge_indices(&[id]), vec![Some([now[0].min(now[1]), now[0].max(now[1])])]);
        // an edge that is gone is not found, even though both its corners are still there
        let faces: Vec<usize> = (0..m.mesh().face_count()).collect();
        let corners = m.mesh().face_vertices(faces[0]);
        let edge = m.mesh().edge_id([corners[0], corners[2]]);
        assert_eq!(m.mesh().edge_indices(&[edge]), vec![None], "two corners across a face are no edge");
        m.erase_all(&[], &[now], &[]).unwrap();
        assert_eq!(m.mesh().edge_indices(&[id]), vec![None]);
    }

    /// DAE-50: once a scene is a model, every face and every vertex of every definition has an identity, and so has every
    /// group placed; a Solid Tool's result gets them too.
    #[test]
    fn every_face_vertex_and_group_of_a_model_has_an_identity() {
        let mut def = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            def.add_vertex(p);
        }
        def.add_face(vec![0, 1, 2]);
        let mut s = Scene::default();
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: def, instances: Vec::new() },
        });
        for x in [0.0, 2.0] {
            s.root.instances.push(Instance { def: 0, xf: Xform::translation([x, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        }
        let m = Model::from_scene(s).unwrap();
        let mesh = &m.definition(0).unwrap().ctx.mesh;
        assert!(mesh.face_id(0) != 0 && (0..3).all(|v| mesh.vertex_id(v) != 0));
        let ids: Vec<InstanceId> = m.instances().iter().map(|i| i.id).collect();
        assert!(ids[0] != 0 && ids[1] != 0 && ids[0] != ids[1]);
        let (mut m, g) = box_groups(&[([0.0; 3], [2.0; 3]), ([1.0, 0.0, 0.0], [2.0; 3])]);
        let made = m.solid_tool(g[0], g[1], SolidTool::Union).unwrap();
        let mesh = &m.definition(m.instances()[made[0]].def).unwrap().ctx.mesh;
        let mut ids = mesh.face_ids.clone();
        ids.retain(|&id| id != 0);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), mesh.faces.len(), "each face of the union its own");
    }

    /// DAE-50 with DAE-90: a coloured loose line brought out of a group by Explode, then flipped in place by Mirror away from
    /// the line it shares a corner with, is the same line all along: its colour goes with it, and so do its ends' identities
    /// (it is found again, as the selection finds it). A mirror copy is a new line of the same colour, and the line it was
    /// copied from is still itself.
    #[test]
    fn a_coloured_line_keeps_its_colour_and_identity_through_explode_and_mirror() {
        let red = [200, 30, 30];
        let mut inside = Mesh::new();
        for p in [[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]] {
            inside.add_vertex(p);
        }
        inside.lines = vec![[0, 1], [1, 2]];
        inside.set_edge_color(0, 1, Some(red));
        let mut s = Scene::default();
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: inside, instances: Vec::new() },
        });
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([2.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        let mut m = Model::from_scene(s).unwrap();
        let d = &m.definition(0).unwrap().ctx.mesh;
        let id = [d.vertex_id(0).min(d.vertex_id(1)), d.vertex_id(0).max(d.vertex_id(1))];
        // the line with those ends' identities: its ends along x, and its colour
        let line = |m: &Model| {
            let [a, b] = m.mesh().edge_indices(&[id])[0].expect("the same line");
            let mesh = m.mesh().to_mesh();
            let mut ends = [a, b].map(|v| mesh.positions[v as usize]);
            ends.sort_by(|p, q| p[0].total_cmp(&q[0]));
            (ends, mesh.edge_color(a, b))
        };
        m.explode(0).unwrap();
        assert_eq!(line(&m), ([[2.0, 0.0, 0.0], [3.0, 0.0, 0.0]], Some(red)), "brought out");
        assert_eq!(m.mesh().to_mesh().edge_colors.len(), 1, "the other line has no colour");
        let picked = m.mesh().edge_indices(&[id])[0].unwrap();
        m.mirror(&[], &[picked], &[], [0.0; 3], [1.0, 0.0, 0.0], false).unwrap();
        assert_eq!(line(&m), ([[-3.0, 0.0, 0.0], [-2.0, 0.0, 0.0]], Some(red)), "flipped in place");
        let mesh = m.mesh().to_mesh();
        assert_eq!((mesh.lines.len(), mesh.edge_colors.len()), (2, 1), "the other line stays behind with no colour");
        let picked = m.mesh().edge_indices(&[id])[0].unwrap();
        m.mirror(&[], &[picked], &[], [0.0; 3], [1.0, 0.0, 0.0], true).unwrap();
        assert_eq!(line(&m), ([[-3.0, 0.0, 0.0], [-2.0, 0.0, 0.0]], Some(red)), "the line copied is still itself");
        let mesh = m.mesh().to_mesh();
        let copy = *mesh.lines.iter().find(|l| l.iter().any(|&v| mesh.positions[v as usize] == [2.0, 0.0, 0.0])).expect("the copy");
        assert_eq!(mesh.edge_color(copy[0], copy[1]), Some(red), "the copy has its colour");
        assert_ne!(m.mesh().edge_id(copy), id, "and is a new line");
    }

    /// DAE-50 with DAE-90: a coloured line cut in two, by a line drawn across it or from its middle with another layer current,
    /// is the same line in two pieces: both keep its colour and its layer (Layer0 too), and only the line drawn, which has no
    /// colour, goes on the current layer.
    #[test]
    fn a_coloured_line_cut_in_two_keeps_its_colour_and_its_layer_on_both_halves() {
        let red = [200, 30, 30];
        for (on_a, from) in [(true, -1.0), (false, -1.0), (true, 0.0)] {
            let mut mesh = Mesh::new();
            mesh.add_vertex([0.0; 3]);
            mesh.add_vertex([2.0, 0.0, 0.0]);
            mesh.lines.push([0, 1]);
            mesh.set_edge_color(0, 1, Some(red));
            let mut m = Model::from_scene(Scene::from_mesh(mesh)).unwrap();
            let a = m.add_layer("A").unwrap();
            let c = m.add_layer("C").unwrap();
            if on_a {
                m.assign_layer(&[], &[[0, 1]], &[], a).unwrap();
            }
            let layer = if on_a { a as u16 } else { 0 };
            m.set_current_layer(c);
            m.add_line([1.0, from, 0.0], [1.0, 1.0, 0.0]).unwrap();
            let mesh = m.mesh().to_mesh();
            assert_eq!(mesh.lines.len(), if from < 0.0 { 4 } else { 3 }, "two halves of each line cut");
            for &[x, y] in &mesh.lines {
                let ends = [x, y].map(|v| mesh.positions[v as usize]);
                let want = if ends.iter().all(|p| p[1] == 0.0) { (Some(red), layer) } else { (None, c as u16) };
                assert_eq!((mesh.edge_color(x, y), mesh.edge_layer(x, y)), want, "{ends:?} (drawn from {from})");
            }
        }
    }

    /// DAE-50 with DAE-15: the strips a fillet makes and the ball closing the corner where three of them meet are new faces,
    /// and the corners it adds new corners: the fillet gives none of them an identity that is there already (the model then
    /// gives each one of its own). The faces rounded keep theirs, each facing as it did, and the box's corners theirs: the
    /// four no rounded edge reaches where they were, the others moved along their edges or (the one rounded) onto the ball.
    #[test]
    fn a_fillet_s_new_faces_and_corners_get_identities_of_their_own() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        m.push_pull(f, 1.0).unwrap();
        let mesh = m.mesh().to_mesh();
        let at = |p: [f64; 3]| mesh.positions.iter().position(|&q| q == p).unwrap() as u32;
        let c = at([1.0, 0.0, 1.0]);
        let edges = [[c, at([0.0, 0.0, 1.0])], [c, at([1.0, 0.0, 0.0])], [c, at([1.0, 1.0, 1.0])]];
        // what the fillet itself gives back, before the model numbers what is new
        let out = crate::fillet::round_edges(&mesh, &edges, 0.2, crate::fillet::Round::Fillet { segments: 4 }).unwrap();
        let once = |ids: Vec<u64>| {
            let mut given: Vec<u64> = ids.into_iter().filter(|&id| id != 0).collect();
            let n = given.len();
            given.sort_unstable();
            given.dedup();
            given.len() == n
        };
        assert!((0..mesh.faces.len()).all(|f| out.face_id(f) == mesh.face_id(f)), "the faces rounded keep theirs");
        assert!(once((0..out.faces.len()).map(|f| out.face_id(f)).collect()), "no new face takes one of theirs");
        assert!((0..mesh.positions.len() as u32).all(|v| out.vertex_id(v) == mesh.vertex_id(v)), "the box's corners keep theirs");
        assert!(once((0..out.positions.len() as u32).map(|v| out.vertex_id(v)).collect()), "no new corner takes one of theirs");
        // in the model
        let facing: Vec<(crate::FaceId, [f64; 3])> = (0..6).map(|f| (m.mesh().face_id(f), m.mesh().face_normal(f))).collect();
        m.fillet(&edges, 0.2, 4).unwrap();
        let h = m.mesh();
        assert_eq!(h.face_count(), 6 + 3 * 4 + 4 * 4);
        for (id, n) in facing {
            let f = h.face_index(id).expect("each face rounded is still there");
            assert!((0..3).all(|i| (h.face_normal(f)[i] - n[i]).abs() < 1e-9), "face {id} faces as it did");
        }
        let now = h.to_mesh();
        for v in 0..mesh.positions.len() as u32 {
            let id = mesh.vertex_id(v);
            let w = (0..now.positions.len()).find(|&w| now.vertex_id(w as u32) == id).expect("each corner of the box is still there");
            if !edges.iter().any(|e| e.contains(&v)) {
                assert_eq!(now.positions[w], mesh.positions[v as usize], "corner {id} stays where it was");
            }
        }
    }

    /// DAE-96: the Paint Bucket on a group paints the group, not its faces: what has no colour of its own inside it shows
    /// the paint, a face painted keeps its own, and a selection of faces and groups is painted as one undo step.
    #[test]
    fn painting_a_group_shows_on_its_unpainted_faces_and_undoes_in_one_step() {
        let (red, blue, green) = (Paint::from([255, 0, 0]), Paint::from([0, 0, 255]), Paint::from([0, 255, 0]));
        let mut m = Model::new();
        let faces = box_at(&mut m, 0.0);
        m.paint(&faces[..1], Some(blue)).unwrap();
        let g = m.make_group(&faces, &[], true).unwrap();
        let loose = box_at(&mut m, 5.0);
        let colours = |m: &Model| {
            let mut flat = Mesh::new();
            m.scene.flatten_instance(&m.instances()[g], &Xform::IDENTITY, &mut flat);
            let mut c: Vec<Option<Paint>> = (0..flat.faces.len()).map(|f| flat.color_of(f)).collect();
            c.sort_by_key(|p| p.map(|p| p.rgb));
            c
        };
        assert_eq!(colours(&m), [None, None, None, None, None, Some(blue)]);
        let state = m.state();
        m.paint_all(&loose[..1], &[g], Some(red)).unwrap();
        assert_eq!(m.instances()[g].paint, Some(red));
        assert_eq!(colours(&m), [Some(blue), Some(red), Some(red), Some(red), Some(red), Some(red)], "the blue face keeps its own");
        assert!(m.definition(m.instances()[g].def).unwrap().ctx.mesh.colors.iter().filter(|c| c.is_some()).count() == 1);
        assert_eq!(m.mesh().to_mesh().color_of(loose[0]), Some(red), "the face picked with it");
        assert!(m.undo());
        assert_eq!((m.state(), m.instances()[g].paint, m.mesh().to_mesh().color_of(loose[0])), (state, None, None), "one step");
        assert!(m.redo());
        assert_eq!(m.instances()[g].paint, Some(red));
        // a copy keeps its paint, and Make Unique keeps it on the copy made unique; painting one copy leaves the other
        let copy = m.copy_instances(&[g], &Xform::translation([0.0, 5.0, 0.0])).unwrap()[0];
        assert_eq!(m.instances()[copy].paint, Some(red));
        m.paint_all(&[], &[copy], Some(green)).unwrap();
        assert_eq!((m.instances()[g].paint, m.instances()[copy].paint), (Some(red), Some(green)));
        assert_eq!(m.instances()[g].def, m.instances()[copy].def, "still one component");
        m.make_unique(copy).unwrap();
        assert_eq!(m.instances()[copy].paint, Some(green));
        // the default material takes it off again
        m.paint_all(&[], &[g], None).unwrap();
        assert_eq!(colours(&m)[..5], [None; 5]);
        // a paint that fails part way (a group that is not there) changes nothing, the face and group before it included
        let before = m.state();
        assert!(m.paint_all(&loose[..1], &[g, 9], Some(green)).is_err());
        let after = (m.state(), m.mesh().to_mesh().color_of(loose[0]), m.instances()[g].paint);
        assert_eq!(after, (before, Some(red), None), "a failed paint changes nothing");
    }

    /// DAE-96: inside a painted group, what has no colour of its own shows the paint of the nearest group around it that has
    /// one; a group with paint of its own inside it shows its own. The open group's own faces show its paint too.
    #[test]
    fn the_nearest_painted_group_around_paints_what_has_no_colour() {
        let (red, blue) = (Paint::from([255, 0, 0]), Paint::from([0, 0, 255]));
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let inner = m.make_group(&a, &[], false).unwrap();
        let b = box_at(&mut m, 4.0);
        let outer = m.make_group(&b, &[inner], false).unwrap();
        m.open(outer).unwrap();
        m.add_line([4.0, 3.0, 0.0], [6.0, 3.0, 0.0]).unwrap();
        m.close();
        m.paint_all(&[], &[outer], Some(red)).unwrap();
        let flat = m.flatten();
        assert!((0..flat.faces.len()).all(|f| flat.color_of(f) == Some(red)), "both boxes show the outer group's paint");
        assert_eq!(flat.edge_color(flat.lines[0][0], flat.lines[0][1]), Some([255, 0, 0]), "and the loose line");
        m.open(outer).unwrap();
        assert_eq!(m.open_paint(), Some(red));
        m.paint_all(&[], &[0], Some(blue)).unwrap();
        m.close();
        let flat = m.flatten();
        let count = |p: Paint| (0..flat.faces.len()).filter(|&f| flat.color_of(f) == Some(p)).count();
        assert_eq!((count(red), count(blue)), (6, 6), "the inner box shows its own group's paint");
        assert_eq!(m.open_paint(), None);
    }

    /// DAE-96: Explode bakes the group's paint into what showed it, as SketchUp does: its faces and loose lines with no colour
    /// of their own, and the groups in it with no paint; what had its own keeps it.
    #[test]
    fn explode_bakes_a_group_s_paint_into_what_showed_it() {
        let (red, blue, green) = (Paint::from([255, 0, 0]), Paint::from([0, 0, 255]), Paint::from([0, 255, 0]));
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let plain = m.make_group(&a, &[], false).unwrap();
        let b = box_at(&mut m, 8.0);
        let own = m.make_group(&b, &[], false).unwrap();
        m.paint_all(&[], &[own], Some(green)).unwrap();
        let c = box_at(&mut m, 4.0);
        m.paint(&c[..1], Some(blue)).unwrap();
        let outer = m.make_group(&c, &[plain, own], false).unwrap();
        m.open(outer).unwrap();
        m.add_line([4.0, 3.0, 0.0], [6.0, 3.0, 0.0]).unwrap();
        m.close();
        m.paint_all(&[], &[outer], Some(red)).unwrap();
        let before = m.flatten();
        m.explode(outer).unwrap();
        let mesh = m.mesh().to_mesh();
        let mut colours: Vec<Option<Paint>> = (0..mesh.faces.len()).map(|f| mesh.color_of(f)).collect();
        colours.sort_by_key(|p| p.map(|p| p.rgb));
        assert_eq!(colours, [Some(blue), Some(red), Some(red), Some(red), Some(red), Some(red)]);
        assert_eq!(mesh.edge_color(mesh.lines[0][0], mesh.lines[0][1]), Some([255, 0, 0]), "the loose line");
        assert_eq!(mesh.edge_colors.len(), 1, "only the line: face edges keep the edge colour");
        let mut paints: Vec<Option<Paint>> = m.instances().iter().map(|i| i.paint).collect();
        paints.sort_by_key(|p| p.map(|p| p.rgb));
        assert_eq!(paints, [Some(green), Some(red)], "the group with no paint takes it, the green one keeps its own");
        let after = m.flatten();
        let tally = |f: &Mesh| {
            let mut c: Vec<[u8; 3]> = (0..f.faces.len()).filter_map(|i| f.color_of(i).map(|p| p.rgb)).collect();
            c.sort_unstable();
            c
        };
        assert_eq!(tally(&after), tally(&before), "it looks as it did");
    }

    /// DAE-96: Explode bakes what a Dynamic Component showed: its Material, which comes before the copy's own paint, on what
    /// has no colour of its own and on the groups in it with no paint; with no paint, the Material all the same.
    #[test]
    fn explode_bakes_a_dynamic_component_s_material_before_its_paint() {
        use crate::dynamic::Attribute;
        let (red, green) = (Paint::from([255, 0, 0]), Paint::from([0, 255, 0]));
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let inner = m.make_group(&a, &[], false).unwrap();
        let b = box_at(&mut m, 4.0);
        let outer = m.make_group(&b, &[inner], true).unwrap();
        let def = m.instances()[outer].def;
        m.set_attributes(def, vec![Attribute { name: "Material".into(), formula: "#00ff00".into(), label: None }]).unwrap();
        let shown = |m: &Model| {
            let flat = m.flatten();
            (0..flat.faces.len()).map(|f| flat.color_of(f)).collect::<Vec<_>>()
        };
        for paint in [Some(red), None] {
            m.paint_all(&[], &[outer], paint).unwrap();
            assert_eq!(shown(&m), [Some(green); 12], "the Material shows, not the paint");
            m.explode(outer).unwrap();
            assert_eq!(shown(&m), [Some(green); 12], "and still shows after Explode");
            let paints: Vec<Option<Paint>> = m.instances().iter().map(|i| i.paint).collect();
            assert_eq!(paints, [Some(green)], "the group inside takes it too");
            assert!(m.undo());
        }
    }

    /// DAE-103: Entity Info's colour picker paints a group as one undo step; colours picked for the same group one after
    /// another with nothing between (a drag in the picker) are one step, and another group between, or a group inside the
    /// one opened, gets steps of its own.
    #[test]
    fn entity_info_paints_a_group_in_one_undo_step_and_a_drag_in_the_picker_is_one_too() {
        let (red, blue, dark) = (Paint::from([255, 0, 0]), Paint::from([0, 0, 255]), Paint::from([4, 0, 0]));
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let inner = m.make_group(&a, &[], false).unwrap();
        let outer = m.make_group(&[], &[inner], false).unwrap();
        let b = box_at(&mut m, 4.0);
        let other = m.make_group(&b, &[], false).unwrap();
        let paints = |m: &Model| [outer, other].map(|i| m.instances()[i].paint);
        let (steps, start) = (m.undo.len(), m.state());
        m.set_instance_color(outer, red.rgb).unwrap();
        let flat = m.flatten();
        assert_eq!((0..flat.faces.len()).filter(|&f| flat.color_of(f) == Some(red)).count(), 6, "the box inside shows it");
        for k in 0..5 {
            m.set_instance_color(outer, [k, 0, 0]).unwrap();
        }
        assert_eq!(m.undo.len(), steps + 1, "one step");
        assert_eq!(paints(&m), [Some(dark), None]);
        m.set_instance_color(outer, dark.rgb).unwrap();
        assert_eq!(m.undo.len(), steps + 1, "the paint it has: no step");
        m.set_instance_color(other, blue.rgb).unwrap();
        m.set_instance_color(outer, red.rgb).unwrap();
        assert_eq!(m.undo.len(), steps + 3, "another group between: steps of their own");
        assert_eq!(paints(&m), [Some(red), Some(blue)]);
        assert!(m.undo());
        assert_eq!(paints(&m), [Some(dark), Some(blue)]);
        // an undo then a colour for the same group: a step of its own, so redo is not lost into it
        m.set_instance_color(outer, red.rgb).unwrap();
        assert!(m.undo());
        assert_eq!(paints(&m), [Some(dark), Some(blue)]);
        assert!(m.undo() && m.undo());
        assert_eq!((m.state(), paints(&m)), (start, [None, None]));
        // the group inside the one opened: a step of its own, though nothing was done between
        m.set_instance_color(outer, red.rgb).unwrap();
        m.open(outer).unwrap();
        m.set_instance_color(0, blue.rgb).unwrap();
        m.close();
        assert_eq!(m.undo.len(), steps + 2);
        let flat = m.flatten();
        assert_eq!((0..flat.faces.len()).filter(|&f| flat.color_of(f) == Some(blue)).count(), 6, "the nearer paint shows");
        assert!(m.undo());
        assert_eq!((m.open_depth(), m.instances()[0].paint), (1, None), "undone, and open as it was then");
        m.close();
        assert_eq!(paints(&m), [Some(red), None]);
        // a group that is not there: refused, and nothing changes
        let before = (m.state(), m.undo.len());
        assert!(m.set_instance_color(9, red.rgb).is_err());
        assert!(m.set_instance_paint(9, Some(red)).is_err());
        assert_eq!((m.state(), m.undo.len()), before);
    }

    /// DAE-103: Clear and a texture picked in Entity Info are steps of their own, straight after a colour picked for the
    /// same group too, and a colour picked after them does not join them: each undo takes back one of them.
    #[test]
    fn clearing_or_texturing_a_group_after_a_picked_colour_is_a_step_of_its_own() {
        let (red, green, blue) = (Paint::from([255, 0, 0]), Paint::from([0, 255, 0]), Paint::from([0, 0, 255]));
        let mut m = Model::new();
        let a = box_at(&mut m, 0.0);
        let g = m.make_group(&a, &[], false).unwrap();
        let texture = |m: &mut Model, name: &str| {
            let t = m.add_texture(Texture { name: name.into(), path: format!("{name}.png"), size: [1.0, 1.0] });
            Paint { rgb: [120, 90, 60], texture: Some(t as u16) }
        };
        let (brick, wood) = (texture(&mut m, "brick"), texture(&mut m, "wood"));
        let steps = m.undo.len();
        m.set_instance_color(g, red.rgb).unwrap();
        m.set_instance_paint(g, None).unwrap();
        m.set_instance_color(g, blue.rgb).unwrap();
        m.set_instance_paint(g, Some(brick)).unwrap();
        m.set_instance_paint(g, Some(wood)).unwrap();
        m.set_instance_paint(g, Some(wood)).unwrap();
        m.set_instance_color(g, green.rgb).unwrap();
        assert_eq!(m.undo.len(), steps + 6, "each a step of its own; the paint it has again: none");
        for (k, was) in [Some(wood), Some(brick), Some(blue), None, Some(red), None].into_iter().enumerate() {
            assert!(m.undo());
            assert_eq!(m.instances()[g].paint, was, "undo {k}");
        }
        assert_eq!(m.undo.len(), steps);
    }
}
