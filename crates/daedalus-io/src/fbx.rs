//! Autodesk FBX, behind the `fbx` cargo feature (the pure-Rust `fbxcel` crate, MIT or Apache-2.0, reads the binary form).
//!
//! Reads FBX of version 7.x, binary or its text form (our own reader, `ascii`, makes the same tree of it): every `Geometry`
//! of type `Mesh` under `Objects`, its `Vertices` and `PolygonVertexIndex` (a polygon's last index is stored negated, `!i`),
//! as polygons. Each `Model` the geometry is connected to places a copy (one with none is placed as it is), through the
//! model's parents and the transform the FBX SDK's documentation gives,
//! `parent * T * Roff * Rp * Rpre * R * Rpost^-1 * Rp^-1 * Soff * Sp * S * Sp^-1`, then the model's geometric offset
//! (`GeometricTranslation`, `GeometricRotation`, `GeometricScaling`, not passed to its children). `R` turns in the model's
//! `RotationOrder`, pre- and post-rotation in X, Y, Z order; with `RotationActive` off the rotation order and pre- and
//! post-rotation are not used, as the SDK says. A property an object does not set comes from its type's template in
//! `Definitions`. A face takes the `DiffuseColor` (or the older `Diffuse`; the template's when the material sets neither) of
//! the material its polygon names (`LayerElementMaterial`, by polygon or all the same; the model's materials in the order they
//! are connected to it). The `UnitScaleFactor` of the global settings
//! (centimetres in one FBX unit by default) scales it to metres. The file's own axes (`UpAxis`, `FrontAxis` and `CoordAxis`,
//! each with its sign) are read as a [`Basis`] that turns its coordinates to Z-up; [`Fbx`]'s importer leaves the points as
//! the file has them, [`read`] gives both. What is not read (animation, skins, blend shapes, textures, other geometry such as
//! NURBS) is named in [`Read::skipped`].

mod ascii;

use crate::formats::count;
use crate::{IoError, MeshImporter};
use daedalus_core::scene::{Xform, MAX_PLACED_COPIES, MAX_PLACED_VERTICES};
use daedalus_core::{Mesh, Paint};
use fbxcel::low::v7400::AttributeValue;
use fbxcel::tree::{
    any::AnyTree,
    v7400::{NodeHandle, Tree},
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Cursor;

pub struct Fbx;

/// Three unit vectors, the rows of a turn (and a mirror, for a file whose axes are left-handed): a point `p` of the file is
/// `[p.r0, p.r1, p.r2]` in Z-up (x right, y away, z up), each a dot product with a row.
pub type Basis = [[f64; 3]; 3];

/// What [`read`] makes of an FBX file.
pub struct Read {
    /// Every mesh put in place, in metres, in the file's own axes.
    pub mesh: Mesh,
    /// What turns the file's axes to Z-up, when it names its up axis (see [`turned`]).
    pub basis: Option<Basis>,
    /// What is in the file but not in the model, with how many ("12 animation curves (...)"); empty when all was read.
    pub skipped: Vec<String>,
    /// What was passed over on the way.
    pub notes: Vec<String>,
}

/// How deep models nest in their parents (a model that is its own parent would never end).
const MAX_DEPTH: usize = 256;

/// A single number, whatever type the file stores it as.
fn number(a: &AttributeValue) -> Option<f64> {
    match a {
        AttributeValue::Bool(b) => Some(f64::from(u8::from(*b))),
        AttributeValue::I16(v) => Some(f64::from(*v)),
        AttributeValue::I32(v) => Some(f64::from(*v)),
        AttributeValue::I64(v) => Some(*v as f64),
        AttributeValue::F32(v) => Some(f64::from(*v)),
        AttributeValue::F64(v) => Some(*v),
        _ => None,
    }
}

/// An object's id or one end of a connection.
fn id(a: Option<&AttributeValue>) -> Option<i64> {
    match a? {
        AttributeValue::I64(v) => Some(*v),
        AttributeValue::I32(v) => Some(i64::from(*v)),
        _ => None,
    }
}

fn text(a: Option<&AttributeValue>) -> Option<&str> {
    a?.get_string()
}

/// A node's first attribute as numbers: an array of any type of number.
fn floats(node: NodeHandle<'_>) -> Option<Cow<'_, [f64]>> {
    Some(match node.attributes().first()? {
        AttributeValue::ArrF64(v) => Cow::Borrowed(v.as_slice()),
        AttributeValue::ArrF32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        AttributeValue::ArrI32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        AttributeValue::ArrI64(v) => v.iter().map(|&x| x as f64).collect(),
        _ => return None,
    })
}

/// A node's first attribute as whole numbers of 32 bits (the text form keeps them in 64).
fn ints(node: NodeHandle<'_>) -> Option<Cow<'_, [i32]>> {
    match node.attributes().first()? {
        AttributeValue::ArrI32(v) => Some(Cow::Borrowed(v.as_slice())),
        AttributeValue::ArrI64(v) => v.iter().map(|&x| i32::try_from(x).ok()).collect::<Option<Vec<_>>>().map(Cow::Owned),
        _ => None,
    }
}

/// An object's properties: its own `Properties70`, then, for what it does not set, the template its type has in `Definitions`.
#[derive(Clone, Copy)]
struct Props<'a> {
    own: Option<NodeHandle<'a>>,
    template: Option<NodeHandle<'a>>,
}

impl<'a> Props<'a> {
    fn of(object: NodeHandle<'a>, template: Option<NodeHandle<'a>>) -> Props<'a> {
        Props { own: object.first_child_by_name("Properties70"), template }
    }

    /// The `P` line named `name`.
    fn line(&self, name: &str) -> Option<&'a [AttributeValue]> {
        let find = |props: NodeHandle<'a>| props.children_by_name("P").find(|p| text(p.attributes().first()) == Some(name));
        self.own.and_then(find).or_else(|| self.template.and_then(find)).map(|p| p.attributes())
    }

    /// A number (the fifth attribute; integers and switches too).
    fn number(&self, name: &str) -> Option<f64> {
        number(self.line(name)?.get(4)?)
    }

    /// A vector or colour (the fifth to seventh attributes).
    fn vector(&self, name: &str) -> Option<[f64; 3]> {
        let a = self.line(name)?;
        Some([number(a.get(4)?)?, number(a.get(5)?)?, number(a.get(6)?)?])
    }
}

/// The `Properties70` of the template `Definitions` gives objects of type `kind` ("Model", "Material").
fn template<'a>(root: NodeHandle<'a>, kind: &str) -> Option<NodeHandle<'a>> {
    root.first_child_by_name("Definitions")?
        .children_by_name("ObjectType")
        .find(|t| text(t.attributes().first()) == Some(kind))?
        .first_child_by_name("PropertyTemplate")?
        .first_child_by_name("Properties70")
}

/// The signed unit vector along FBX axis `axis` (0 X, 1 Y, 2 Z), pointing the way `sign` says (negative or positive).
fn axis(axis: f64, sign: f64) -> Option<[f64; 3]> {
    let i = [0.0, 1.0, 2.0].iter().position(|a| *a == axis)?;
    let mut v = [0.0; 3];
    v[i] = if sign < 0.0 { -1.0 } else { 1.0 };
    Some(v)
}

fn along_one_line(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(&b).any(|(a, b)| a * b != 0.0)
}

/// What the global settings say about the axes: x is `CoordAxis` (right), z is `UpAxis`, and y points away from the viewer,
/// against `FrontAxis` (a model's front faces the viewer, as it faces -Y in Daedalus). A file that names no front axis, or
/// one along up or right (named in `notes`), gets the front that makes its axes right-handed; left-handed axes give a basis
/// that mirrors. None when the file names no up axis, or names up and right along one line.
fn basis_of(settings: Props, notes: &mut Vec<String>) -> Option<Basis> {
    let up = axis(settings.number("UpAxis")?, settings.number("UpAxisSign").unwrap_or(1.0))?;
    let right = axis(settings.number("CoordAxis").unwrap_or(0.0), settings.number("CoordAxisSign").unwrap_or(1.0))?;
    if along_one_line(up, right) {
        return None;
    }
    let front = settings.number("FrontAxis").and_then(|f| axis(f, settings.number("FrontAxisSign").unwrap_or(1.0)));
    let away = match front {
        Some(f) if !along_one_line(f, up) && !along_one_line(f, right) => f.map(|c| -c),
        _ => {
            if front.is_some() {
                notes.push(
                    "the file's front axis lies along its up or right axis, so the front that makes its axes right-handed is used".into(),
                );
            }
            [up[1] * right[2] - up[2] * right[1], up[2] * right[0] - up[0] * right[2], up[0] * right[1] - up[1] * right[0]]
        }
    };
    Some([right, away, up])
}

/// `mesh` (as [`read`] gives it) in Z-up: every point through `basis`, the faces turned round when the file's axes are
/// left-handed, so they still face out.
pub fn turned(mesh: &Mesh, basis: &Basis) -> Mesh {
    let [x, y, z] = *basis;
    mesh.transformed(&Xform([[x[0], x[1], x[2], 0.0], [y[0], y[1], y[2], 0.0], [z[0], z[1], z[2], 0.0]]))
}

/// The turn about one axis (0 X, 1 Y, 2 Z) by `deg` degrees, anticlockwise looking down the axis.
fn about(axis: usize, deg: f64) -> Xform {
    let (s, c) = deg.to_radians().sin_cos();
    let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut m = Xform::IDENTITY.0;
    m[i][i] = c;
    m[i][j] = -s;
    m[j][i] = s;
    m[j][j] = c;
    Xform(m)
}

/// Euler angles in degrees, turned in FBX's `RotationOrder` `order` (0 XYZ, 1 XZY, 2 YZX, 3 YXZ, 4 ZXY, 5 ZYX), the axis
/// named first turning first: XYZ is Rz * Ry * Rx.
fn euler(deg: [f64; 3], order: f64) -> Xform {
    let axes = match order as i64 {
        1 => [0, 2, 1],
        2 => [1, 2, 0],
        3 => [1, 0, 2],
        4 => [2, 0, 1],
        5 => [2, 1, 0],
        _ => [0, 1, 2],
    };
    axes.iter().fold(Xform::IDENTITY, |m, &a| about(a, deg[a]).after(&m))
}

fn scaling(s: [f64; 3]) -> Xform {
    Xform([[s[0], 0.0, 0.0, 0.0], [0.0, s[1], 0.0, 0.0], [0.0, 0.0, s[2], 0.0]])
}

/// The transforms in the order written, as one: the last does its work first.
fn chain(parts: &[Xform]) -> Xform {
    parts.iter().fold(Xform::IDENTITY, |m, t| m.after(t))
}

/// The lengths of a transform's three axes, and whether they stay at right angles to each other.
fn stretch(xf: &Xform) -> ([f64; 3], bool) {
    let m = &xf.0;
    let col = |c: usize| [m[0][c], m[1][c], m[2][c]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let lens = [0, 1, 2].map(|c| dot(col(c), col(c)).sqrt());
    let square = [(0, 1), (0, 2), (1, 2)].iter().all(|&(a, b)| dot(col(a), col(b)).abs() <= 1e-9 * lens[a] * lens[b]);
    (lens, square)
}

/// What the file holds that is not read as it says, counted while reading.
#[derive(Default)]
struct Tally {
    /// Models turning in spheric XYZ order, read as Euler XYZ.
    spheric: HashSet<i64>,
    /// Models that take their parent's scale in another way (FBX's `InheritType` RrSs or Rrs) where that changes their place.
    inherit: HashSet<i64>,
}

/// The objects of a file and how they are connected.
struct Objects<'a> {
    models: HashMap<i64, NodeHandle<'a>>,
    model_template: Option<NodeHandle<'a>>,
    /// Each model's parent model.
    parents: HashMap<i64, i64>,
    /// Each model's materials, in the order they are connected to it (a polygon's material number counts in it).
    materials: HashMap<i64, Vec<i64>>,
    /// Each material's colour.
    paints: HashMap<i64, Option<Paint>>,
    /// Each model's place in the model and its world transform, worked out once.
    worlds: HashMap<i64, Xform>,
    tally: Tally,
}

impl<'a> Objects<'a> {
    fn props(&self, model: i64) -> Option<Props<'a>> {
        Some(Props::of(*self.models.get(&model)?, self.model_template))
    }

    /// A model's own transform, as the FBX SDK documents it: `T * Roff * Rp * Rpre * R * Rpost^-1 * Rp^-1 * Soff * Sp * S *
    /// Sp^-1`.
    fn local(&mut self, model: i64) -> Xform {
        let Some(p) = self.props(model) else { return Xform::IDENTITY };
        let v = |name: &str, default: [f64; 3]| p.vector(name).unwrap_or(default);
        let zero = [0.0; 3];
        let active = p.number("RotationActive").is_some_and(|a| a != 0.0);
        let order = if active { p.number("RotationOrder").unwrap_or(0.0) } else { 0.0 };
        if order == 6.0 {
            self.tally.spheric.insert(model);
        }
        let (pre, post) = if active { (v("PreRotation", zero), v("PostRotation", zero)) } else { (zero, zero) };
        let (rp, sp) = (v("RotationPivot", zero), v("ScalingPivot", zero));
        let back = |p: [f64; 3]| Xform::translation(p.map(|c| -c));
        chain(&[
            Xform::translation(v("Lcl Translation", zero)),
            Xform::translation(v("RotationOffset", zero)),
            Xform::translation(rp),
            euler(pre, 0.0),
            euler(v("Lcl Rotation", zero), order),
            // the inverse of the post-rotation: its turns undone in the opposite order
            euler(post.map(|c| -c), 5.0),
            back(rp),
            Xform::translation(v("ScalingOffset", zero)),
            Xform::translation(sp),
            scaling(v("Lcl Scaling", [1.0; 3])),
            back(sp),
        ])
    }

    /// Where a model's geometry goes in its own coordinates: its geometric offset, which its children do not take.
    fn geometric(&self, model: i64) -> Xform {
        let Some(p) = self.props(model) else { return Xform::IDENTITY };
        chain(&[
            Xform::translation(p.vector("GeometricTranslation").unwrap_or([0.0; 3])),
            euler(p.vector("GeometricRotation").unwrap_or([0.0; 3]), 0.0),
            scaling(p.vector("GeometricScaling").unwrap_or([1.0; 3])),
        ])
    }

    /// A model's transform in the file's world, through its parents.
    fn world(&mut self, model: i64) -> Result<Xform, IoError> {
        if let Some(w) = self.worlds.get(&model) {
            return Ok(*w);
        }
        // the line of parents up to the top, or to the first whose world is known
        let (mut line, mut at, mut above) = (vec![model], model, None);
        while let Some(&parent) = self.parents.get(&at) {
            if let Some(w) = self.worlds.get(&parent) {
                above = Some(*w);
                break;
            }
            if line.len() > MAX_DEPTH {
                return Err(IoError::Parse("FBX models nest too deep (a model inside itself?)".into()));
            }
            line.push(parent);
            at = parent;
        }
        for &m in line.iter().rev() {
            let local = self.local(m);
            let w = match above {
                Some(parent) => {
                    self.check_inherit(m, &parent);
                    parent.after(&local)
                }
                None => local,
            };
            self.worlds.insert(m, w);
            above = Some(w);
        }
        Ok(above.unwrap_or(Xform::IDENTITY))
    }

    /// Counts a model that takes its parent's scale another way than as part of the parent's transform (`InheritType` 0,
    /// RrSs: not sheared by it; 2, Rrs: not scaled by it), when the parent's transform makes that a difference.
    fn check_inherit(&mut self, model: i64, parent: &Xform) {
        let Some(kind) = self.props(model).and_then(|p| p.number("InheritType")) else { return };
        let (lens, square) = stretch(parent);
        let even = lens.iter().all(|l| (l - lens[0]).abs() <= 1e-9 * lens[0].max(1.0));
        let differs = match kind as i64 {
            0 => !(even && square),
            2 => !(square && lens.iter().all(|l| (l - 1.0).abs() <= 1e-9)),
            _ => false,
        };
        if differs {
            self.tally.inherit.insert(model);
        }
    }
}

/// One mesh geometry as the file has it: its points, its polygons of three corners or more, each with its place in the
/// file's list of polygons, and the material each polygon names.
struct Geo<'a> {
    positions: Vec<[f64; 3]>,
    faces: Vec<(Vec<u32>, usize)>,
    /// Material numbers: one for all polygons (true), or one for each.
    materials: Option<(bool, Cow<'a, [i32]>)>,
}

fn geometry(node: NodeHandle<'_>) -> Result<Option<Geo<'_>>, IoError> {
    let vertices = node.first_child_by_name("Vertices").and_then(floats);
    let indices = node.first_child_by_name("PolygonVertexIndex").and_then(ints);
    let (Some(vertices), Some(indices)) = (vertices, indices) else { return Ok(None) };
    let positions: Vec<[f64; 3]> = vertices.as_chunks::<3>().0.to_vec();
    let mut faces = Vec::new();
    let mut polygon: Vec<u32> = Vec::new();
    let mut at = 0;
    for &raw in indices.iter() {
        // the last corner of a polygon is written as its complement
        let (i, last) = if raw < 0 { (!raw, true) } else { (raw, false) };
        if i < 0 || i as usize >= positions.len() {
            return Err(IoError::Parse(format!("FBX polygon index {i} out of range")));
        }
        polygon.push(i as u32);
        if last {
            if polygon.len() >= 3 {
                faces.push((std::mem::take(&mut polygon), at));
            } else {
                polygon.clear();
            }
            at += 1;
        }
    }
    let materials = node.first_child_by_name("LayerElementMaterial").and_then(|layer| {
        let mapping = layer.first_child_by_name("MappingInformationType").and_then(|m| text(m.attributes().first()));
        let all_same = match mapping {
            Some("AllSame") => true,
            Some("ByPolygon") => false,
            _ => return None,
        };
        Some((all_same, layer.first_child_by_name("Materials").and_then(ints)?))
    });
    Ok(Some(Geo { positions, faces, materials }))
}

impl MeshImporter for Fbx {
    fn extensions(&self) -> &'static [&'static str] {
        &["fbx"]
    }

    /// The meshes in place, in metres, in the file's own axes.
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        read(bytes).map(|r| r.mesh)
    }
}

/// The file's tree: the binary form through fbxcel, the text form through our own reader.
fn tree(bytes: &[u8]) -> Result<Tree, IoError> {
    if !bytes.starts_with(b"Kaydara FBX Binary") {
        return ascii::parse(bytes);
    }
    match AnyTree::from_seekable_reader(Cursor::new(bytes)) {
        Ok(AnyTree::V7400(_, tree, _)) => Ok(tree),
        Ok(_) => Err(IoError::Unsupported("FBX before version 7".into())),
        Err(e) => Err(IoError::Parse(format!("FBX: {e}"))),
    }
}

/// Reads an FBX file (see the module's notes): its meshes put in place, in metres and in its own axes, the basis that turns
/// those to Z-up, and what was not read.
pub fn read(bytes: &[u8]) -> Result<Read, IoError> {
    let tree = tree(bytes)?;
    let root = tree.root();
    let mut notes = Vec::new();
    let settings = root.first_child_by_name("GlobalSettings").map(|g| Props::of(g, template(root, "GlobalSettings")));
    let basis = settings.and_then(|s| basis_of(s, &mut notes));
    // one FBX unit is `UnitScaleFactor` centimetres
    let unit = settings.and_then(|p| p.number("UnitScaleFactor")).filter(|f| *f > 0.0 && f.is_finite()).unwrap_or(1.0) * 0.01;
    let Some(objects) = root.first_child_by_name("Objects") else {
        return Err(IoError::Parse("FBX has no objects".into()));
    };

    let by_id = |name: &str| -> HashMap<i64, NodeHandle> {
        objects.children_by_name(name).filter_map(|n| Some((id(n.attributes().first())?, n))).collect()
    };
    let kind = |n: &NodeHandle| text(n.attributes().get(2)).unwrap_or("").to_string();
    let (models, materials) = (by_id("Model"), by_id("Material"));
    // a layered texture stands where a texture would
    let textures: HashSet<i64> = by_id("Texture").into_keys().chain(by_id("LayeredTexture").into_keys()).collect();
    let geometries: Vec<(i64, NodeHandle)> =
        objects.children_by_name("Geometry").filter_map(|n| Some((id(n.attributes().first())?, n))).collect();
    let geometry_ids: HashSet<i64> = geometries.iter().map(|(g, _)| *g).collect();

    // connections: "OO" object to object (child, parent), "OP" object to a property of another
    let mut parents = HashMap::new();
    let mut placed_by: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut model_materials: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut textured = HashSet::new();
    // textures on a material's other properties (NormalMap, SpecularColor...), and the names of those properties
    let (mut other_textures, mut other_properties) = (HashSet::new(), BTreeSet::new());
    for c in root.first_child_by_name("Connections").iter().flat_map(|c| c.children_by_name("C")) {
        let a = c.attributes();
        let (Some(child), Some(parent)) = (id(a.get(1)), id(a.get(2))) else { continue };
        match text(a.first()) {
            Some("OO") if models.contains_key(&parent) => {
                if models.contains_key(&child) {
                    parents.entry(child).or_insert(parent);
                } else if geometry_ids.contains(&child) {
                    placed_by.entry(child).or_default().push(parent);
                } else if materials.contains_key(&child) {
                    model_materials.entry(parent).or_default().push(child);
                }
            }
            Some("OP") if textures.contains(&child) && materials.contains_key(&parent) => match text(a.get(3)) {
                Some("DiffuseColor") => {
                    textured.insert(parent);
                }
                property => {
                    other_textures.insert((child, parent));
                    other_properties.insert(property.unwrap_or("unnamed"));
                }
            },
            _ => {}
        }
    }
    let material_template = template(root, "Material");
    let paints = materials
        .iter()
        .map(|(&m, &node)| {
            // the material's own colour, in either name, before its template's
            let rgb = [Props::of(node, None), Props { own: material_template, template: None }]
                .iter()
                .find_map(|p| p.vector("DiffuseColor").or_else(|| p.vector("Diffuse")));
            let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            (m, rgb.map(|v| Paint::from(v.map(c))))
        })
        .collect();
    let mut objs = Objects {
        models,
        model_template: template(root, "Model"),
        parents,
        materials: model_materials,
        paints,
        worlds: HashMap::new(),
        tally: Tally::default(),
    };

    let unit_scale = scaling([unit; 3]);
    let mut mesh = Mesh::new();
    let mut copies = 0usize;
    let mut other_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (gid, node) in &geometries {
        let k = kind(node);
        if k != "Mesh" {
            // a blend shape's target is named with its blend shape
            if k != "Shape" {
                *other_kinds.entry(k).or_default() += 1;
            }
            continue;
        }
        let Some(geo) = geometry(*node)? else { continue };
        let placements: Vec<(Xform, Option<i64>)> = match placed_by.get(gid) {
            Some(models) => {
                let mut out = Vec::new();
                for &m in models {
                    out.push((unit_scale.after(&objs.world(m)?.after(&objs.geometric(m))), Some(m)));
                }
                out
            }
            None => vec![(unit_scale, None)],
        };
        for (xf, model) in placements {
            copies += 1;
            if copies > MAX_PLACED_COPIES || mesh.positions.len().saturating_add(geo.positions.len()) > MAX_PLACED_VERTICES {
                return Err(IoError::Parse(format!(
                    "the model places more than {MAX_PLACED_COPIES} copies or {MAX_PLACED_VERTICES} vertices in all"
                )));
            }
            let base = mesh.positions.len() as u32;
            for p in &geo.positions {
                mesh.add_vertex(xf.apply(*p));
            }
            let own = model.and_then(|m| objs.materials.get(&m));
            let mirrored = xf.det() < 0.0;
            for (face, at) in &geo.faces {
                let mut idx: Vec<u32> = face.iter().map(|i| base + i).collect();
                if mirrored {
                    idx.reverse();
                }
                let f = mesh.faces.len();
                mesh.add_face(idx);
                let number = geo.materials.as_ref().and_then(|(all_same, list)| list.get(if *all_same { 0 } else { *at }).copied());
                let material = number.and_then(|n| own?.get(usize::try_from(n).ok()?));
                let paint = material.and_then(|m| objs.paints.get(m).copied().flatten());
                if paint.is_some() {
                    mesh.set_color(f, paint);
                }
            }
        }
    }
    if mesh.faces.is_empty() {
        return Err(IoError::Parse("FBX contains no polygon mesh".into()));
    }

    let mut skipped = Vec::new();
    let deformers = |k: &str| objects.children_by_name("Deformer").filter(|d| kind(d) == k).count();
    let curves = objects.children_by_name("AnimationCurve").count();
    let mut say = |n: usize, line: String| {
        if n > 0 {
            skipped.push(line);
        }
    };
    say(curves, format!("{} (the model is read as it stands)", count(curves, "animation curve", "animation curves")));
    let n = deformers("Skin");
    say(n, format!("{} (joints and weights; the mesh is read in the pose it was bound in)", count(n, "skin", "skins")));
    let n = deformers("BlendShape");
    say(n, format!("{} (targets; the base mesh is read)", count(n, "blend shape", "blend shapes")));
    let n = textured.len();
    say(n, format!("{} (faces show the material's diffuse colour)", count(n, "material's image texture", "materials' image textures")));
    let n = other_textures.len();
    let names = other_properties.into_iter().collect::<Vec<_>>().join(", ");
    say(n, format!("{} other than diffuse ({names})", count(n, "material texture", "material textures")));
    for (k, n) in other_kinds {
        say(n, count(n, &format!("geometry of type {k}"), &format!("geometries of type {k}")));
    }
    let n = objs.tally.spheric.len();
    if n > 0 {
        notes.push(format!("{} in spheric XYZ order, read as Euler XYZ", count(n, "model turns", "models turn")));
    }
    let n = objs.tally.inherit.len();
    if n > 0 {
        notes.push(format!(
            "{} a scaled parent's scale in a way Daedalus does not follow (FBX's RrSs or Rrs), read as if it took it whole",
            count(n, "model takes", "models take")
        ));
    }
    Ok(Read { mesh, basis, skipped, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fbxcel::{low::FbxVersion, tree::v7400::NodeId, tree_v7400, writer::v7400::binary::Writer};

    fn binary(tree: &Tree) -> Vec<u8> {
        let mut w = Writer::new(Cursor::new(Vec::new()), FbxVersion::V7_4).unwrap();
        w.write_tree(tree).unwrap();
        w.finalize_and_flush(&Default::default()).unwrap().into_inner()
    }

    fn with_unit(factor: f64) -> Tree {
        // a unit square of two triangles (0,1,2 and 0,2,3) and a quad (4..7), 1 FBX unit across
        tree_v7400! {
            GlobalSettings: {
                Properties70: {
                    P: ["UnitScaleFactor", "double", "Number", "", factor] {}
                }
            }
            Objects: {
                Geometry: [1i64, "Square::Geometry", "Mesh"] {
                    Vertices: [vec![0.0f64, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 2.0, 0.0,
                                    0.0, 0.0, 5.0, 1.0, 0.0, 5.0, 1.0, 2.0, 5.0, 0.0, 2.0, 5.0]] {}
                    PolygonVertexIndex: [vec![0i32, 1, -3, 0, 2, -4, 4, 5, 6, -8]] {}
                }
            }
        }
    }

    fn bounds(m: &Mesh) -> ([f64; 3], [f64; 3]) {
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for p in &m.positions {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        (lo, hi)
    }

    fn close(a: [f64; 3], b: [f64; 3]) {
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-9), "{a:?} != {b:?}");
    }

    #[test]
    fn reads_polygons_and_bounds_in_metres() {
        let m = Fbx.import(&binary(&with_unit(1.0))).unwrap();
        // two triangles and a quad (which is two triangles when drawn)
        assert_eq!(m.faces, vec![vec![0, 1, 2], vec![0, 2, 3], vec![4, 5, 6, 7]]);
        assert_eq!(m.polygons().0.iter().map(|f| f.len() - 2).sum::<usize>(), 4);
        // a unit of 1 is a centimetre
        let (lo, hi) = bounds(&m);
        assert_eq!(lo, [0.0, 0.0, 0.0]);
        for (h, want) in hi.iter().zip([0.01, 0.02, 0.05]) {
            assert!((h - want).abs() < 1e-12, "{hi:?}");
        }
    }

    #[test]
    fn unit_scale_factor_100_is_metres() {
        let m = Fbx.import(&binary(&with_unit(100.0))).unwrap();
        assert_eq!(bounds(&m).1, [1.0, 2.0, 5.0]);
    }

    /// One triangle with the point (1, 2, 5), in metres (unit factor 100), and the axes the global settings name.
    fn with_axes(up: i32, up_sign: i32) -> Tree {
        tree_v7400! {
            GlobalSettings: {
                Properties70: {
                    P: ["UpAxis", "int", "Integer", "", up] {}
                    P: ["UpAxisSign", "int", "Integer", "", up_sign] {}
                    P: ["CoordAxis", "int", "Integer", "", 0i32] {}
                    P: ["CoordAxisSign", "int", "Integer", "", 1i32] {}
                    P: ["UnitScaleFactor", "double", "Number", "", 100.0f64] {}
                }
            }
            Objects: {
                Geometry: [1i64, "T::Geometry", "Mesh"] {
                    Vertices: [vec![1.0f64, 2.0, 5.0, 2.0, 2.0, 5.0, 1.0, 3.0, 5.0]] {}
                    PolygonVertexIndex: [vec![0i32, 1, -3]] {}
                }
            }
        }
    }

    /// The file opened as the viewer opens it, with `up` chosen.
    fn opened(bytes: &[u8], up: crate::UpAxis) -> crate::Opened {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("daedalus-fbx-up-{}-{n}.fbx", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let opened = crate::open_scene_read(&path, up).unwrap();
        std::fs::remove_file(&path).unwrap();
        opened
    }

    fn first_point(tree: &Tree, up: crate::UpAxis) -> [f64; 3] {
        opened(&binary(tree), up).scene.root.mesh.positions[0]
    }

    #[test]
    fn the_files_own_up_axis_turns_it_to_z_up() {
        // Y up (the usual): (x, y, z) -> (x, -z, y)
        let y = with_axes(1, 1);
        assert_eq!(Fbx.import(&binary(&y)).unwrap().positions[0], [1.0, 2.0, 5.0], "the importer leaves the points alone");
        assert_eq!(read(&binary(&y)).unwrap().basis, Some([[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]]));
        assert_eq!(first_point(&y, crate::UpAxis::File), [1.0, -5.0, 2.0]);
        // Z up stays; -Y up: (x, y, z) -> (x, z, -y)
        assert_eq!(first_point(&with_axes(2, 1), crate::UpAxis::File), [1.0, 2.0, 5.0]);
        assert_eq!(first_point(&with_axes(1, -1), crate::UpAxis::File), [1.0, 5.0, -2.0]);
    }

    #[test]
    fn the_persons_choice_overrides_the_files_axis() {
        let y = with_axes(1, 1);
        assert_eq!(first_point(&y, crate::UpAxis::Z), [1.0, 2.0, 5.0]);
        assert_eq!(first_point(&y, crate::UpAxis::Y), [1.0, -5.0, 2.0]);
        // a Z-up file turned by the person's Y choice
        assert_eq!(first_point(&with_axes(2, 1), crate::UpAxis::Y), [1.0, -5.0, 2.0]);
    }

    #[test]
    fn a_file_that_names_no_up_axis_is_read_as_z_up() {
        let none = with_unit(100.0);
        assert_eq!(read(&binary(&none)).unwrap().basis, None);
        assert_eq!(first_point(&none, crate::UpAxis::File), [0.0, 0.0, 0.0]);
        // up and right along one line (a broken file) names nothing
        let bad = tree_v7400! {
            GlobalSettings: { Properties70: { P: ["UpAxis", "int", "Integer", "", 0i32] {} } }
            Objects: { Geometry: [1i64, "G", "Mesh"] {
                Vertices: [vec![0.0f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]] {}
                PolygonVertexIndex: [vec![0i32, 1, -3]] {}
            } }
        };
        assert_eq!(read(&binary(&bad)).unwrap().basis, None);
    }

    /// An FBX file being built: global settings (an FBX unit is a metre), objects and connections.
    struct File {
        tree: Tree,
        settings: NodeId,
        objects: NodeId,
        connections: NodeId,
        definitions: Option<NodeId>,
    }

    type Props<'a> = &'a [(&'a str, &'a [f64])];

    impl File {
        /// One FBX unit is a metre.
        fn new() -> File {
            File::in_units(100.0)
        }

        /// One FBX unit is `factor` centimetres.
        fn in_units(factor: f64) -> File {
            let mut tree = Tree::default();
            let root = tree.root().node_id();
            let global = tree.append_new(root, "GlobalSettings");
            let settings = tree.append_new(global, "Properties70");
            let objects = tree.append_new(root, "Objects");
            let connections = tree.append_new(root, "Connections");
            let mut f = File { tree, settings, objects, connections, definitions: None };
            f.p(settings, "UnitScaleFactor", &[factor]);
            f
        }

        /// A `P` line: its name, words for its type, then its values.
        fn p(&mut self, props: NodeId, name: &str, values: &[f64]) {
            let p = self.tree.append_new(props, "P");
            for a in [name, "", "", "A"] {
                self.tree.append_attribute(p, a);
            }
            for &v in values {
                self.tree.append_attribute(p, v);
            }
        }

        fn props(&mut self, node: NodeId, props: Props) {
            let p70 = self.tree.append_new(node, "Properties70");
            for (name, values) in props {
                self.p(p70, name, values);
            }
        }

        fn setting(&mut self, name: &str, value: f64) {
            self.p(self.settings, name, &[value]);
        }

        /// An object under `Objects`: (id, name, kind) and its properties.
        fn object(&mut self, node: &str, id: i64, kind: &str, props: Props) -> NodeId {
            let n = self.tree.append_new(self.objects, node);
            self.tree.append_attribute(n, id);
            self.tree.append_attribute(n, format!("{node}{id}"));
            self.tree.append_attribute(n, kind);
            if !props.is_empty() {
                self.props(n, props);
            }
            n
        }

        fn geometry(&mut self, id: i64, vertices: Vec<f64>, indices: Vec<i32>) -> NodeId {
            let g = self.object("Geometry", id, "Mesh", &[]);
            let v = self.tree.append_new(g, "Vertices");
            self.tree.append_attribute(v, vertices);
            let i = self.tree.append_new(g, "PolygonVertexIndex");
            self.tree.append_attribute(i, indices);
            g
        }

        /// The triangle (0, 0, 0), (1, 0, 0), (0, 1, 0).
        fn triangle(&mut self, id: i64) -> NodeId {
            self.geometry(id, vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], vec![0, 1, -3])
        }

        fn model(&mut self, id: i64, props: Props) {
            self.object("Model", id, "Mesh", props);
        }

        /// A `LayerElementMaterial` of `mapping` with the material numbers `materials`.
        fn layer(&mut self, geometry: NodeId, mapping: &str, materials: Vec<i32>) {
            let layer = self.tree.append_new(geometry, "LayerElementMaterial");
            self.tree.append_attribute(layer, 0i32);
            let m = self.tree.append_new(layer, "MappingInformationType");
            self.tree.append_attribute(m, mapping);
            let r = self.tree.append_new(layer, "ReferenceInformationType");
            self.tree.append_attribute(r, "IndexToDirect");
            let n = self.tree.append_new(layer, "Materials");
            self.tree.append_attribute(n, materials);
        }

        /// The template `Definitions` gives objects of type `kind`.
        fn template(&mut self, kind: &str, props: Props) {
            let root = self.tree.root().node_id();
            let defs = *self.definitions.get_or_insert_with(|| self.tree.append_new(root, "Definitions"));
            let t = self.tree.append_new(defs, "ObjectType");
            self.tree.append_attribute(t, kind);
            let pt = self.tree.append_new(t, "PropertyTemplate");
            self.tree.append_attribute(pt, "FbxNode");
            self.props(pt, props);
        }

        fn connect(&mut self, child: i64, parent: i64) {
            let c = self.tree.append_new(self.connections, "C");
            self.tree.append_attribute(c, "OO");
            self.tree.append_attribute(c, child);
            self.tree.append_attribute(c, parent);
        }

        /// Connects `child` to the property `property` of `parent` (a texture to a material's colour, say).
        fn connect_property(&mut self, child: i64, parent: i64, property: &str) {
            let c = self.tree.append_new(self.connections, "C");
            self.tree.append_attribute(c, "OP");
            self.tree.append_attribute(c, child);
            self.tree.append_attribute(c, parent);
            self.tree.append_attribute(c, property);
        }

        fn read(&self) -> Read {
            read(&binary(&self.tree)).unwrap()
        }

        fn points(&self) -> Vec<[f64; 3]> {
            self.read().mesh.positions
        }
    }

    #[test]
    fn a_models_transform_places_its_geometry() {
        let placed = |unit: f64| {
            let mut f = File::in_units(unit);
            f.triangle(1);
            f.model(10, &[("Lcl Translation", &[10.0, 0.0, 0.0]), ("Lcl Rotation", &[0.0, 0.0, 90.0]), ("Lcl Scaling", &[2.0, 2.0, 2.0])]);
            f.connect(10, 0);
            f.connect(1, 10);
            f.points()
        };
        // scaled by 2, turned a quarter about Z, moved 10 along X
        let p = placed(100.0);
        close(p[0], [10.0, 0.0, 0.0]);
        close(p[1], [10.0, 2.0, 0.0]);
        close(p[2], [8.0, 0.0, 0.0]);
        // in centimetres the move is scaled to metres with the points
        close(placed(1.0)[1], [0.1, 0.02, 0.0]);
    }

    #[test]
    fn parent_models_carry_their_children_and_each_model_places_a_copy() {
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Translation", &[0.0, 0.0, 5.0]), ("Lcl Scaling", &[2.0, 2.0, 2.0])]);
        f.model(11, &[("Lcl Translation", &[1.0, 0.0, 0.0])]);
        f.connect(11, 10);
        f.connect(1, 11);
        f.connect(1, 10);
        let r = f.read();
        assert_eq!(r.mesh.faces, vec![vec![0, 1, 2], vec![3, 4, 5]]);
        // through the child, then the parent: moved 1, scaled 2, lifted 5
        close(r.mesh.positions[0], [2.0, 0.0, 5.0]);
        close(r.mesh.positions[1], [4.0, 0.0, 5.0]);
        close(r.mesh.positions[2], [2.0, 2.0, 5.0]);
        // the parent's own copy
        close(r.mesh.positions[4], [2.0, 0.0, 5.0]);
        close(r.mesh.positions[5], [0.0, 2.0, 5.0]);
        assert!(r.skipped.is_empty() && r.notes.is_empty());
    }

    #[test]
    fn rotation_order_and_pre_and_post_rotation_count_while_rotation_is_active() {
        let turned = |active: f64, props: Props| {
            let mut f = File::new();
            f.triangle(1);
            let active = [active];
            let mut all = props.to_vec();
            all.push(("RotationActive", &active));
            f.model(10, &all);
            f.connect(1, 10);
            f.points()
        };
        // 90 about X and about Y: X first (XYZ) puts (1, 0, 0) on -Z; Z first (ZYX) on +Y
        let order: Props = &[("Lcl Rotation", &[90.0, 90.0, 0.0]), ("RotationOrder", &[5.0])];
        close(turned(1.0, order)[1], [0.0, 1.0, 0.0]);
        close(turned(0.0, order)[1], [0.0, 0.0, -1.0]);
        // pre-rotation turns after the rotation, the post-rotation's inverse before it: Rz(90) Rx(90) Rz(-90)
        let pre_post: Props =
            &[("Lcl Rotation", &[90.0, 0.0, 0.0]), ("PreRotation", &[0.0, 0.0, 90.0]), ("PostRotation", &[0.0, 0.0, 90.0])];
        let p = turned(1.0, pre_post);
        close(p[1], [0.0, 0.0, -1.0]);
        close(p[2], [0.0, 1.0, 0.0]);
        // with rotation not active, only the rotation itself
        let p = turned(0.0, pre_post);
        close(p[1], [1.0, 0.0, 0.0]);
        close(p[2], [0.0, 0.0, 1.0]);
        // pre- and post-rotation turn in X, Y, Z order whatever the rotation order: 90 about X and about Y put (1, 0, 0) on
        // -Z (on +Y in the rotation's Z, Y, X order), and the post-rotation's inverse puts it on +Y (on +Z)
        close(turned(1.0, &[("PreRotation", &[90.0, 90.0, 0.0]), ("RotationOrder", &[5.0])])[1], [0.0, 0.0, -1.0]);
        close(turned(1.0, &[("PostRotation", &[90.0, 90.0, 0.0]), ("RotationOrder", &[5.0])])[1], [0.0, 1.0, 0.0]);
        // spheric XYZ turns as XYZ, and is named
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Rotation", &[90.0, 90.0, 0.0]), ("RotationOrder", &[6.0]), ("RotationActive", &[1.0])]);
        f.connect(1, 10);
        let r = f.read();
        close(r.mesh.positions[1], [0.0, 0.0, -1.0]);
        assert_eq!(r.notes, ["1 model turns in spheric XYZ order, read as Euler XYZ"]);
    }

    #[test]
    fn a_property_a_model_does_not_set_comes_from_its_template() {
        let mut f = File::new();
        f.template("Model", &[("RotationActive", &[1.0]), ("Lcl Scaling", &[3.0, 3.0, 3.0])]);
        f.triangle(1);
        f.model(10, &[("Lcl Rotation", &[90.0, 90.0, 0.0]), ("RotationOrder", &[5.0])]);
        f.connect(1, 10);
        close(f.points()[1], [0.0, 3.0, 0.0]);
    }

    #[test]
    fn pivots_and_offsets_place_as_the_sdk_documents() {
        // scaled 3 about (0, 1, 0), moved 1 up by the scaling offset, turned a quarter about (1, 0, 0), moved 7 up by the
        // rotation offset
        let mut f = File::new();
        f.triangle(1);
        f.model(
            10,
            &[
                ("RotationOffset", &[0.0, 0.0, 7.0]),
                ("RotationPivot", &[1.0, 0.0, 0.0]),
                ("Lcl Rotation", &[0.0, 0.0, 90.0]),
                ("ScalingOffset", &[0.0, 0.0, 1.0]),
                ("ScalingPivot", &[0.0, 1.0, 0.0]),
                ("Lcl Scaling", &[3.0, 3.0, 3.0]),
            ],
        );
        f.connect(1, 10);
        let p = f.points();
        close(p[0], [3.0, -1.0, 8.0]);
        close(p[1], [3.0, 2.0, 8.0]);
        close(p[2], [0.0, -1.0, 8.0]);
    }

    #[test]
    fn the_geometric_offset_moves_only_its_models_own_geometry() {
        let mut f = File::new();
        f.triangle(1);
        f.triangle(2);
        f.model(
            10,
            &[("GeometricTranslation", &[0.0, 0.0, 3.0]), ("GeometricRotation", &[0.0, 0.0, 90.0]), ("GeometricScaling", &[2.0, 2.0, 2.0])],
        );
        f.model(11, &[("Lcl Translation", &[5.0, 0.0, 0.0])]);
        f.connect(11, 10);
        f.connect(1, 10);
        f.connect(2, 11);
        let p = f.points();
        close(p[1], [0.0, 2.0, 3.0]);
        // the child is moved by its parent's transform only
        close(p[3], [5.0, 0.0, 0.0]);
        close(p[4], [6.0, 0.0, 0.0]);
    }

    #[test]
    fn a_mirroring_model_turns_its_faces_round() {
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Scaling", &[-1.0, 1.0, 1.0])]);
        f.connect(1, 10);
        let r = f.read();
        assert_eq!(r.mesh.faces, vec![vec![2, 1, 0]]);
        close(r.mesh.positions[1], [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn models_that_hold_each_other_are_refused() {
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[]);
        f.model(11, &[]);
        f.connect(10, 11);
        f.connect(11, 10);
        f.connect(1, 10);
        let Err(IoError::Parse(e)) = read(&binary(&f.tree)) else { panic!("refused") };
        assert!(e.contains("nest too deep"), "{e}");
    }

    #[test]
    fn a_model_that_takes_a_scaled_parents_scale_another_way_is_named() {
        let named = |parent_scale: [f64; 3], inherit: f64| {
            let mut f = File::new();
            f.triangle(1);
            f.model(10, &[("Lcl Scaling", &parent_scale)]);
            f.model(11, &[("Lcl Rotation", &[0.0, 0.0, 45.0]), ("InheritType", &[inherit])]);
            f.connect(11, 10);
            f.connect(1, 11);
            f.read().notes
        };
        let note =
            ["1 model takes a scaled parent's scale in a way Daedalus does not follow (FBX's RrSs or Rrs), read as if it took it whole"];
        // RrSs differs under a parent scaled unevenly, Rrs under any scale; RSrs is the usual way
        assert_eq!(named([2.0, 1.0, 1.0], 0.0), note);
        assert!(named([2.0, 2.0, 2.0], 0.0).is_empty());
        assert_eq!(named([2.0, 2.0, 2.0], 2.0), note);
        assert!(named([1.0, 1.0, 1.0], 2.0).is_empty());
        assert!(named([2.0, 1.0, 1.0], 1.0).is_empty());
    }

    /// Two triangles (one polygon of two corners between them, which is passed over but counted) on model 10, with a red and a
    /// green material connected to it in that order.
    fn painted(mapping: &str, materials: Vec<i32>) -> File {
        let mut f = File::new();
        let g = f.geometry(1, vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], vec![0, -2, 0, 1, -3, 0, 2, -2]);
        f.layer(g, mapping, materials);
        f.model(10, &[]);
        f.object("Material", 20, "", &[("DiffuseColor", &[1.0, 0.0, 0.0])]);
        f.object("Material", 21, "", &[("Diffuse", &[0.0, 1.0, 0.0])]);
        f.connect(1, 10);
        f.connect(20, 10);
        f.connect(21, 10);
        f
    }

    #[test]
    fn faces_take_the_diffuse_colour_of_the_material_their_polygon_names() {
        let (red, green) = (Some(Paint::from([255, 0, 0])), Some(Paint::from([0, 255, 0])));
        let colours = |f: &File| {
            let m = f.read().mesh;
            (0..m.faces.len()).map(|i| m.color_of(i)).collect::<Vec<_>>()
        };
        // by polygon, the polygon of two corners counted: the faces are polygons 1 and 2
        assert_eq!(colours(&painted("ByPolygon", vec![0, 1, 0])), [green, red]);
        assert_eq!(colours(&painted("AllSame", vec![1])), [green, green]);
        // a number past the model's materials, or a mapping materials do not use, paints nothing
        assert_eq!(colours(&painted("AllSame", vec![5])), [None, None]);
        assert_eq!(colours(&painted("ByEdge", vec![0, 0, 0])), [None, None]);
        // a material that names no colour takes its template's; one that names its own, in either name, keeps it
        let blue = Some(Paint::from([0, 0, 255]));
        let mut f = painted("AllSame", vec![2]);
        f.object("Material", 22, "", &[]);
        f.connect(22, 10);
        f.template("Material", &[("DiffuseColor", &[0.0, 0.0, 1.0])]);
        assert_eq!(colours(&f), [blue; 2]);
        let mut f = painted("AllSame", vec![1]);
        f.template("Material", &[("DiffuseColor", &[0.0, 0.0, 1.0])]);
        assert_eq!(colours(&f), [green; 2]);
    }

    #[test]
    fn a_diffuse_texture_is_named_and_the_material_colour_kept() {
        let mut f = painted("AllSame", vec![0]);
        f.object("Texture", 30, "", &[]);
        f.connect_property(30, 20, "DiffuseColor");
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 0])));
        assert_eq!(r.skipped, ["1 material's image texture (faces show the material's diffuse colour)"]);
    }

    #[test]
    fn a_texture_on_another_material_property_is_named() {
        // a normal map, and a layered texture on the specular colour, beside a diffuse texture
        let mut f = painted("AllSame", vec![0]);
        f.object("Texture", 30, "", &[]);
        f.object("Texture", 31, "", &[]);
        f.object("LayeredTexture", 32, "", &[]);
        f.connect_property(30, 20, "DiffuseColor");
        f.connect_property(31, 20, "NormalMap");
        f.connect_property(32, 21, "SpecularColor");
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 0])));
        assert_eq!(
            r.skipped,
            [
                "1 material's image texture (faces show the material's diffuse colour)",
                "2 material textures other than diffuse (NormalMap, SpecularColor)"
            ]
        );
    }

    #[test]
    fn animation_skins_blend_shapes_and_other_geometry_are_named() {
        let mut f = File::new();
        f.triangle(1);
        for id in [50, 51] {
            f.object("AnimationCurve", id, "", &[]);
        }
        f.object("Deformer", 60, "Skin", &[]);
        f.object("Deformer", 61, "Cluster", &[]);
        f.object("Deformer", 62, "BlendShape", &[]);
        f.object("Geometry", 70, "Shape", &[]);
        f.object("Geometry", 71, "NurbsSurface", &[]);
        f.object("Geometry", 72, "NurbsSurface", &[]);
        assert_eq!(
            f.read().skipped,
            [
                "2 animation curves (the model is read as it stands)",
                "1 skin (joints and weights; the mesh is read in the pose it was bound in)",
                "1 blend shape (targets; the base mesh is read)",
                "2 geometries of type NurbsSurface",
            ]
        );
    }

    /// A Y-up file whose front axis is `front` (with its sign), right along +X; one triangle with the point (1, 2, 5).
    fn fronted(front: f64, sign: f64) -> Vec<u8> {
        let mut f = File::new();
        for (name, v) in [("UpAxis", 1.0), ("UpAxisSign", 1.0), ("FrontAxis", front), ("FrontAxisSign", sign), ("CoordAxis", 0.0)] {
            f.setting(name, v);
        }
        f.geometry(1, vec![1.0, 2.0, 5.0, 2.0, 2.0, 5.0, 1.0, 3.0, 5.0], vec![0, 1, -3]);
        binary(&f.tree)
    }

    #[test]
    fn the_front_axis_says_which_way_the_file_faces() {
        // +Z to the front, as a right-handed Y-up file has it: (x, y, z) -> (x, -z, y), the faces as they are
        let o = opened(&fronted(2.0, 1.0), crate::UpAxis::File);
        assert_eq!(o.scene.root.mesh.positions[0], [1.0, -5.0, 2.0]);
        assert_eq!(o.scene.root.mesh.faces, vec![vec![0, 1, 2]]);
        // -Z to the front: left-handed axes, mirrored on the way to Daedalus's, so the faces are turned round
        let o = opened(&fronted(2.0, -1.0), crate::UpAxis::File);
        assert_eq!(o.scene.root.mesh.positions[0], [1.0, 5.0, 2.0]);
        assert_eq!(o.scene.root.mesh.faces, vec![vec![2, 1, 0]]);
        assert!(o.notes.is_empty());
        // a front axis along up is no front: the right-handed one is used, and that is said
        let o = opened(&fronted(1.0, 1.0), crate::UpAxis::File);
        assert_eq!(o.scene.root.mesh.positions[0], [1.0, -5.0, 2.0]);
        assert_eq!(
            o.notes,
            ["the file's front axis lies along its up or right axis, so the front that makes its axes right-handed is used"]
        );
    }

    /// The text form of a square of one polygon on a model lifted 2.5, its material red, with what else such files hold: a
    /// header, comments, bare words, a value carried over to the next line.
    const TEXT: &str = r#"; FBX 7.4.0 project file
; a comment line
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
	FBXVersion: 7400
	Creator: "a test"
}
GlobalSettings:  {
	Version: 1000
	Properties70:  {
		P: "UnitScaleFactor", "double", "Number", "",100
	}
}
Objects:  {
	Geometry: 1, "Geometry::Square", "Mesh" {
		Vertices: *12 {
			a: 0,0,0,1,0,0,
			1,1.5,0,0,1.5,0
		}
		PolygonVertexIndex: *4 {
			a: 0,1,2,-4
		}
		LayerElementMaterial: 0 {
			MappingInformationType: "AllSame"
			ReferenceInformationType: "IndexToDirect"
			Materials: *1 {
				a: 0
			}
		}
	}
	Model: 10, "Model::Square", "Mesh" {
		Version: 232
		Properties70:  {
			P: "Lcl Translation", "Lcl Translation", "", "A",0,0,2.5
		}
		Shading: T
		Culling: "CullingOff"
	}
	Material: 20, "Material::Red", "" {
		Properties70:  {
			P: "DiffuseColor", "Color", "", "A",1,0,0
		}
	}
	Video: 40, "Video::Image", "Clip" {
		Content: ,
		"aGVsbG8="
	}
}
Connections:  {
	;Model::Square, Model::RootNode
	C: "OO",10,0
	;Geometry::Square, Model::Square
	C: "OO",1,10
	C: "OO",20,10
}
"#;

    #[test]
    fn the_text_form_is_read_as_the_binary_form_is() {
        let r = read(TEXT.as_bytes()).unwrap();
        assert_eq!(r.mesh.faces, vec![vec![0, 1, 2, 3]]);
        for (p, want) in r.mesh.positions.iter().zip([[0.0, 0.0, 2.5], [1.0, 0.0, 2.5], [1.0, 1.5, 2.5], [0.0, 1.5, 2.5]]) {
            close(*p, want);
        }
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 0])));
        assert!(r.skipped.is_empty() && r.notes.is_empty());
        // and so through its ending
        let path = std::env::temp_dir().join(format!("daedalus-fbx-text-{}.fbx", std::process::id()));
        std::fs::write(&path, TEXT).unwrap();
        let m = crate::import_mesh(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(m.faces.len(), 1);
    }

    #[test]
    fn text_before_version_7_and_damaged_text_are_refused() {
        let old = "; FBX 6.1.0 project file\nFBXHeaderExtension:  {\n\tFBXVersion: 6100\n}\n";
        assert!(matches!(read(old.as_bytes()), Err(IoError::Unsupported(e)) if e.contains("before version 7")));
        // refused for its version before its body, which lays values out in a way version 7 does not (a line that
        // carries on the one before it with a comma)
        let body = "Objects:  {\n\tModel: \"Model::Cube\", \"Mesh\" {\n\t\tVertices: 0,0,0,1,0,0\n\t\t,1,1,0\n\t}\n}\n";
        let old = format!("; FBX 6.1.0 project file\nFBXHeaderExtension:  {{\n\tFBXVersion: 6100\n}}\n{body}");
        assert!(matches!(read(old.as_bytes()), Err(IoError::Unsupported(e)) if e.contains("before version 7")));
        let Err(IoError::Parse(e)) = read(old.replace("6100", "7400").as_bytes()) else { panic!("refused") };
        assert!(e.contains("line 8: a value where a node's name belongs"), "{e}");
        let damaged: [(&[u8], &str); 7] = [
            (b"Objects:  {\n\tGeometry: 1, \"G\", \"Mesh\" {\n", "line 3: a '{' is not closed"),
            (b"Objects:  {\n}\n}\n", "line 3: a '}' closes nothing"),
            (b"Objects:  {\n}\n\"stray\"\n", "line 3: a value where a node's name belongs"),
            (b"Objects:  {\n\tModel: 1, \"M\n", "a string is not closed"),
            (b"Objects:  {\n\tVertices: *3 {\n\t\ta: 1,\"x\",2\n\t}\n}\n", "line 3: an array holds something other than numbers"),
            // an image, say, named .fbx
            (b"\x89PNG\r\n", "belongs to no value or name"),
            (b"; FBX 7.4.0 project file\n", "no objects"),
        ];
        for (bad, says) in damaged {
            let Err(IoError::Parse(e)) = read(bad) else { panic!("{bad:?} is refused") };
            assert!(e.contains(says), "{bad:?}: {e}");
        }
    }

    #[test]
    fn a_file_with_no_mesh_is_refused() {
        let empty = tree_v7400! { Objects: {} };
        assert!(Fbx.import(&binary(&empty)).is_err());
    }

    #[test]
    fn a_polygon_index_out_of_range_is_refused() {
        let bad = tree_v7400! {
            Objects: { Geometry: [1i64, "G", "Mesh"] {
                Vertices: [vec![0.0f64, 0.0, 0.0]] {}
                PolygonVertexIndex: [vec![0i32, 1, -4]] {}
            } }
        };
        assert!(Fbx.import(&binary(&bad)).is_err());
    }

    #[test]
    fn opens_by_its_ending() {
        let path = std::env::temp_dir().join(format!("daedalus-fbx-{}.fbx", std::process::id()));
        std::fs::write(&path, binary(&with_unit(100.0))).unwrap();
        let m = crate::import_mesh(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(m.faces.len(), 3);
    }
}
