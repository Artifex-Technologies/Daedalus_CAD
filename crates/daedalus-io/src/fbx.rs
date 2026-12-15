//! Autodesk FBX, behind the `fbx` cargo feature (the pure-Rust `fbxcel` crate, MIT or Apache-2.0, reads the binary form).
//!
//! Reads FBX of version 7.x, binary or its text form (our own reader, `ascii`, makes the same tree of it): every `Geometry`
//! of type `Mesh` under `Objects`, its `Vertices` and `PolygonVertexIndex` (a polygon's last index is stored negated,
//! `!i`), as polygons. Each `Model` the geometry is connected to places a copy (one with none is placed as it is), through
//! the model's parents and its own transform as the FBX SDK's documentation gives it, `T * Roff * Rp * Rpre * R * Rpost^-1
//! * Rp^-1 * Soff * Sp * S * Sp^-1`, then the model's geometric offset (`GeometricTranslation`, `GeometricRotation`,
//! `GeometricScaling`, not passed to its children). `R` turns in the model's `RotationOrder`, pre- and post-rotation in X,
//! Y, Z order; with `RotationActive` off the rotation order and pre- and post-rotation are not used, as the SDK says. A
//! model takes its parent's place by its `InheritType`, as the SDK's documentation computes the global transform from the
//! parent's, taken apart into its turn `Rparent` (every turn down its line of parents) and the shear and scale `Sparent`
//! left after it: with `Rl` the model's own turn (`Rpre * R * Rpost^-1`), RSrs (1) is `Rparent * Sparent * Rl * S` (a
//! turned child of an unevenly scaled parent shears), RrSs (0, the default) `Rparent * Rl * Sparent * S` (it does not), and
//! Rrs (2) `Rparent * Rl * Sparent * Sown^-1 * S` (`Sown` the parent's own scale, left out); the model's translation and
//! pivots are placed by the parent's whole transform. The SDK takes `Rparent` from the parent's whole transform
//! (`FbxAMatrix::GetR`), which is the same turn while `Sparent` is a scale along the axes, none of it negative; for a
//! sheared or negatively scaled parent (mirrored, or turned half round by two negative scales) its documentation does
//! not say what that gives, so a model taking such a parent's place by RrSs or Rrs is named in [`Read::notes`]. A
//! property an object does not set comes from its type's template in `Definitions`. A face takes the
//! `DiffuseColor` (or the older `Diffuse`; the template's when the material sets neither) of the material its polygon names
//! (`LayerElementMaterial`, by polygon or all the same; the model's materials in the order they are connected to it), or
//! the average colour of the image of the material's diffuse texture: the one its `Video` holds (an image embedded in the
//! file; a TGA known by the file name on its video or texture), else the file its `RelativeFilename` names in the file's
//! folder or a folder inside it (the images [`image_io`] reads: PNG, JPEG, TIFF, BMP, TGA, DDS, PSD; each image decoded
//! once, however many textures show it; only the materials a model shows are read, and only their textures named). The
//! `UnitScaleFactor` of the global settings (centimetres in one FBX unit by default) scales it to metres. The file's own
//! axes (`UpAxis`, `FrontAxis` and `CoordAxis`, each with its sign) are read as a [`Basis`] that turns its coordinates to
//! Z-up; [`Fbx`]'s importer leaves the points as the file has them, [`read`] gives both. What is not read (animation,
//! skins, blend shapes, the textures themselves, layered textures and textures on other properties, other geometry such as
//! NURBS) is named in [`Read::skipped`].

mod ascii;

use crate::formats::count;
use crate::{image_io, IoError, MeshImporter};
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
use std::path::{Path, PathBuf};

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

/// A turn undone: its rows made its columns.
fn transposed(turn: &Xform) -> Xform {
    let m = &turn.0;
    Xform([0, 1, 2].map(|r| [m[0][r], m[1][r], m[2][r], 0.0]))
}

/// What the file holds that is not read as it says, counted while reading.
#[derive(Default)]
struct Tally {
    /// Models turning in spheric XYZ order, read as Euler XYZ.
    spheric: HashSet<i64>,
    /// Models whose `InheritType` is none of FBX's three, read as its default (RrSs).
    inherit: HashSet<i64>,
    /// Models that take a sheared or negatively scaled parent's scale by RrSs or Rrs (see [`Objects::inherit`]).
    sheared: HashSet<i64>,
}

/// A model's own transform, and the parts of it that its `InheritType` takes apart.
struct Local {
    /// `T * Roff * Rp * Rpre * R * Rpost^-1 * Rp^-1 * Soff * Sp * S * Sp^-1`.
    whole: Xform,
    /// `Rpre * R * Rpost^-1`.
    turn: Xform,
    /// `S`, its `Lcl Scaling`.
    scale: [f64; 3],
}

/// A model's place in the file's world, kept taken apart as its children's `InheritType` needs it: the whole transform, the
/// turn in it (every turn down the line of parents, in order), and the shear and scale left after that turn, of which the
/// model's own scale is the last part.
#[derive(Clone, Copy)]
struct Place {
    whole: Xform,
    turn: Xform,
    /// The shear and scale the model takes from its parents, before its own scale.
    taken: Xform,
    scale: [f64; 3],
}

impl Place {
    /// The shear and scale after the turn: what the model takes from its parents, then its own scale.
    fn rest(&self) -> Xform {
        self.taken.after(&scaling(self.scale))
    }
}

/// Whether a shear and scale is a scale along the axes alone, with no part of it negative: neither a shear nor a negative
/// scale (a mirror, or with two parts negative a half turn).
fn along_the_axes(m: &Xform) -> bool {
    let m = &m.0;
    let tiny = m.iter().flat_map(|row| &row[..3]).fold(0.0f64, |a, v| a.max(v.abs())) * 1e-9;
    (0..3).all(|r| m[r][r] >= -tiny && (0..3).all(|c| c == r || m[r][c].abs() <= tiny))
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
    /// Each model's place in the file's world, worked out once.
    worlds: HashMap<i64, Place>,
    tally: Tally,
}

impl<'a> Objects<'a> {
    fn props(&self, model: i64) -> Option<Props<'a>> {
        Some(Props::of(*self.models.get(&model)?, self.model_template))
    }

    /// A model's own transform, as the FBX SDK documents it: `T * Roff * Rp * Rpre * R * Rpost^-1 * Rp^-1 * Soff * Sp * S *
    /// Sp^-1`.
    fn local(&mut self, model: i64) -> Local {
        let Some(p) = self.props(model) else { return Local { whole: Xform::IDENTITY, turn: Xform::IDENTITY, scale: [1.0; 3] } };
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
        // the inverse of the post-rotation: its turns undone in the opposite order
        let turn = chain(&[euler(pre, 0.0), euler(v("Lcl Rotation", zero), order), euler(post.map(|c| -c), 5.0)]);
        let scale = v("Lcl Scaling", [1.0; 3]);
        let whole = chain(&[
            Xform::translation(v("Lcl Translation", zero)),
            Xform::translation(v("RotationOffset", zero)),
            Xform::translation(rp),
            turn,
            back(rp),
            Xform::translation(v("ScalingOffset", zero)),
            Xform::translation(sp),
            scaling(scale),
            back(sp),
        ]);
        Local { whole, turn, scale }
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
            return Ok(w.whole);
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
            let place = match above {
                Some(parent) => self.inherit(m, &parent, &local),
                None => Place { whole: local.whole, turn: local.turn, taken: Xform::IDENTITY, scale: local.scale },
            };
            self.worlds.insert(m, place);
            above = Some(place);
        }
        Ok(above.map_or(Xform::IDENTITY, |p| p.whole))
    }

    /// A model's place under its parent's, as the FBX SDK's documentation computes it for the model's `InheritType`: the
    /// parent's turn, then the model's own turn and scale, with the parent's shear and scale (from the parent's place taken
    /// apart) where the type puts them. The model's translation and pivots are placed by the parent's whole transform.
    ///
    /// The SDK finds the parent's turn in the parent's whole place (`FbxAMatrix::GetR`); here it is the turns down the line of
    /// parents. The two are the same when what is left after that turn is a scale along the axes, none of it negative; for a
    /// sheared or negatively scaled parent the SDK's documentation does not say what `GetR` gives, so a model that takes
    /// such a parent's turn apart from its scale (RrSs, Rrs; RSrs takes the parent's place whole) is counted, to be named.
    fn inherit(&mut self, model: i64, parent: &Place, local: &Local) -> Place {
        // a model or template that does not say takes the SDK's default, RrSs
        let kind = self.props(model).and_then(|p| p.number("InheritType")).unwrap_or(0.0);
        if kind != 1.0 && !along_the_axes(&parent.rest()) {
            self.tally.sheared.insert(model);
        }
        let taken = if kind == 1.0 {
            // RSrs: the parent's shear and scale before the model's turn, so a turned child of an unevenly scaled parent
            // shears
            transposed(&local.turn).after(&parent.rest()).after(&local.turn)
        } else if kind == 2.0 {
            // Rrs: all of it but the parent's own scale
            parent.taken
        } else {
            if kind != 0.0 {
                self.tally.inherit.insert(model);
            }
            // RrSs: the parent's shear and scale after the model's turn, so it does not shear
            parent.rest()
        };
        let turn = parent.turn.after(&local.turn);
        let at = Xform::translation(parent.whole.apply(local.whole.origin()));
        Place { whole: chain(&[at, turn, taken, scaling(local.scale)]), turn, taken, scale: local.scale }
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

    /// The meshes in place, in metres, in the file's own axes; only images embedded in the file are read (there is no folder
    /// to find the others in).
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        read(bytes, None).map(|r| r.mesh)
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

/// The image file a video or texture names: its `RelativeFilename`, or else its full name (a video's `Filename`, a texture's
/// `FileName`).
fn file_name(node: NodeHandle<'_>) -> Option<&str> {
    ["RelativeFilename", "Filename", "FileName"]
        .into_iter()
        .find_map(|field| text(node.first_child_by_name(field)?.attributes().first()).filter(|t| !t.trim().is_empty()))
}

/// The average colours of the texture images read so far, so an image that several textures show is decoded once: one
/// embedded in the file by the video that holds it, a file by its path.
struct Images<'f> {
    /// The FBX file's folder, where the images it does not hold are looked for (None: only embedded ones are read).
    folder: Option<&'f Path>,
    embedded: HashMap<i64, Option<Paint>>,
    files: HashMap<PathBuf, Option<Paint>>,
}

impl<'f> Images<'f> {
    fn new(folder: Option<&'f Path>) -> Self {
        Images { folder, embedded: HashMap::new(), files: HashMap::new() }
    }

    /// The colour a texture's image averages to: the image its video (with its id) holds, a file embedded in the FBX, or
    /// else the file its relative name gives in the FBX file's folder or a folder inside it.
    fn colour(&mut self, texture: NodeHandle, video: Option<(i64, NodeHandle)>) -> Option<Paint> {
        let embedded = video.and_then(|(v, node)| {
            *self.embedded.entry(v).or_insert_with(|| {
                // the name of the file it was, on the video or else the texture, says what a TGA is
                let name = [node, texture].into_iter().find_map(file_name);
                image_io::average_colour(node.first_child_by_name("Content")?.attributes().first()?.get_binary()?, name.map(Path::new))
            })
        });
        embedded.or_else(|| {
            let folder = self.folder?;
            let name = [Some(texture), video.map(|(_, node)| node)]
                .into_iter()
                .flatten()
                .find_map(|n| text(n.first_child_by_name("RelativeFilename")?.attributes().first()).filter(|t| !t.trim().is_empty()))?;
            let path = image_io::texture_path(folder, name)?;
            *self.files.entry(path).or_insert_with_key(|path| image_io::texture_file_colour(folder, path))
        })
    }
}

/// Reads an FBX file (see the module's notes): its meshes put in place, in metres and in its own axes, the basis that turns
/// those to Z-up, and what was not read. Texture images the file does not hold are looked for in `folder` (the file's own)
/// and the folders inside it.
pub fn read(bytes: &[u8], folder: Option<&Path>) -> Result<Read, IoError> {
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
    let (textures, layered, videos) = (by_id("Texture"), by_id("LayeredTexture"), by_id("Video"));
    let geometries: Vec<(i64, NodeHandle)> =
        objects.children_by_name("Geometry").filter_map(|n| Some((id(n.attributes().first())?, n))).collect();
    let geometry_ids: HashSet<i64> = geometries.iter().map(|(g, _)| *g).collect();

    // connections: "OO" object to object (child, parent), "OP" object to a property of another
    let mut parents = HashMap::new();
    let mut placed_by: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut model_materials: HashMap<i64, Vec<i64>> = HashMap::new();
    // each material's diffuse texture, and each texture's video (which holds its image or names its file)
    let (mut diffuse, mut video_of) = (HashMap::new(), HashMap::new());
    // textures on a material's other properties (NormalMap, SpecularColor...), with the property's name
    let mut other_textures = HashSet::new();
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
            Some("OO") if videos.contains_key(&child) && textures.contains_key(&parent) => {
                video_of.entry(parent).or_insert(child);
            }
            // a layered texture stands where a texture would
            Some("OP") if (textures.contains_key(&child) || layered.contains_key(&child)) && materials.contains_key(&parent) => {
                match text(a.get(3)) {
                    Some("DiffuseColor") => {
                        diffuse.entry(parent).or_insert(child);
                    }
                    property => {
                        other_textures.insert((child, parent, property.unwrap_or("unnamed")));
                    }
                }
            }
            _ => {}
        }
    }
    let material_template = template(root, "Material");
    // only the materials a model shows are read and their textures named
    let shown: HashSet<i64> = model_materials.values().flatten().copied().collect();
    other_textures.retain(|(_, m, _)| shown.contains(m));
    // the materials whose diffuse texture's image gave a colour, gave none, or is layered
    let mut images = Images::new(folder);
    let (mut averaged, mut unread, mut layers) = (0, 0, 0);
    let mut paints = HashMap::new();
    for (&m, &node) in materials.iter().filter(|(m, _)| shown.contains(m)) {
        // the material's own colour, in either name, before its template's
        let rgb = [Props::of(node, None), Props { own: material_template, template: None }]
            .iter()
            .find_map(|p| p.vector("DiffuseColor").or_else(|| p.vector("Diffuse")));
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let own = rgb.map(|v| Paint::from(v.map(c)));
        let paint = match diffuse.get(&m).map(|t| (*t, textures.get(t))) {
            None => own,
            // a layered texture's layers are not read
            Some((_, None)) => {
                layers += 1;
                own
            }
            Some((t, Some(&texture))) => {
                let video = video_of.get(&t).and_then(|v| Some((*v, *videos.get(v)?)));
                let image = images.colour(texture, video);
                if image.is_some() {
                    averaged += 1;
                } else {
                    unread += 1;
                }
                image.or(own)
            }
        };
        paints.insert(m, paint);
    }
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
    let image_textures = |n: usize| count(n, "material's image texture", "materials' image textures");
    say(averaged, format!("{} (faces show each image's average colour)", image_textures(averaged)));
    say(
        unread,
        format!(
            "{} neither embedded nor found beside the file, or not readable (faces show the material's diffuse colour)",
            image_textures(unread)
        ),
    );
    say(
        layers,
        format!(
            "{} (faces show the material's diffuse colour)",
            count(layers, "material's layered texture", "materials' layered textures")
        ),
    );
    let n = other_textures.iter().map(|(t, m, _)| (t, m)).collect::<HashSet<_>>().len();
    let names = other_textures.iter().map(|(_, _, p)| *p).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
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
        notes.push(format!("{} an InheritType other than FBX's three, read as its default (RrSs)", count(n, "model names", "models name")));
    }
    let n = objs.tally.sheared.len();
    if n > 0 {
        notes.push(format!(
            "{} the scale of a sheared or negatively scaled parent by RrSs or Rrs, which take the parent's turn apart from its scale; \
             how the FBX SDK does that for such a parent is not documented, so the place may differ in Autodesk's programs",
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
        assert_eq!(read(&binary(&y), None).unwrap().basis, Some([[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]]));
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
        assert_eq!(read(&binary(&none), None).unwrap().basis, None);
        assert_eq!(first_point(&none, crate::UpAxis::File), [0.0, 0.0, 0.0]);
        // up and right along one line (a broken file) names nothing
        let bad = tree_v7400! {
            GlobalSettings: { Properties70: { P: ["UpAxis", "int", "Integer", "", 0i32] {} } }
            Objects: { Geometry: [1i64, "G", "Mesh"] {
                Vertices: [vec![0.0f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]] {}
                PolygonVertexIndex: [vec![0i32, 1, -3]] {}
            } }
        };
        assert_eq!(read(&binary(&bad), None).unwrap().basis, None);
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

        /// A texture on the diffuse colour of material `material`.
        fn texture(&mut self, id: i64, material: i64) -> NodeId {
            let t = self.object("Texture", id, "", &[]);
            self.connect_property(id, material, "DiffuseColor");
            t
        }

        /// A video of the texture `texture` (which holds its image or names its file).
        fn video(&mut self, id: i64, texture: i64) -> NodeId {
            let v = self.object("Video", id, "Clip", &[]);
            self.connect(id, texture);
            v
        }

        /// A node `name` under `node` with the one value `value`.
        fn value(&mut self, node: NodeId, name: &str, value: impl Into<AttributeValue>) {
            let n = self.tree.append_new(node, name);
            self.tree.append_attribute(n, value);
        }

        /// The file read with no folder to look for texture images in.
        fn read(&self) -> Read {
            read(&binary(&self.tree), None).unwrap()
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
        let Err(IoError::Parse(e)) = read(&binary(&f.tree), None) else { panic!("refused") };
        assert!(e.contains("nest too deep"), "{e}");
    }

    /// The triangle on model 11, moved 1 along X and turned 45 about Z, under model 10 scaled (2, 1, 1); model 11's
    /// `InheritType` is `inherit` when it names one, and the models' template's `template` when given.
    fn under_an_unevenly_scaled_parent(inherit: Option<f64>, template: Option<f64>) -> Read {
        let mut f = File::new();
        if let Some(t) = template {
            f.template("Model", &[("InheritType", &[t])]);
        }
        f.triangle(1);
        f.model(10, &[("Lcl Scaling", &[2.0, 1.0, 1.0])]);
        let moved: Props = &[("Lcl Translation", &[1.0, 0.0, 0.0]), ("Lcl Rotation", &[0.0, 0.0, 45.0])];
        let (mut props, kind) = (moved.to_vec(), inherit.map(|k| [k]));
        if let Some(k) = &kind {
            props.push(("InheritType", k));
        }
        f.model(11, &props);
        f.connect(11, 10);
        f.connect(1, 11);
        f.read()
    }

    #[test]
    fn a_turned_child_of_an_unevenly_scaled_parent_shears_only_when_it_takes_the_scale_before_its_turn() {
        let h = 0.5f64.sqrt();
        // every way the move is scaled by the parent: (1, 0, 0) to (2, 0, 0)
        let corners = |r: Read| {
            assert!(r.notes.is_empty(), "{:?}", r.notes);
            close(r.mesh.positions[0], [2.0, 0.0, 0.0]);
            [1, 2].map(|i| r.mesh.positions[i])
        };
        // RSrs: (2 1 1) * Rz(45), so the sides (2h, h) and (-2h, h) are not at right angles; a template can say so
        for (inherit, template) in [(Some(1.0), None), (None, Some(1.0))] {
            let [a, b] = corners(under_an_unevenly_scaled_parent(inherit, template));
            close(a, [2.0 + 2.0 * h, h, 0.0]);
            close(b, [2.0 - 2.0 * h, h, 0.0]);
        }
        // RrSs, the default: Rz(45) * (2 1 1), the scale along the child's own axes: sides (2h, 2h) and (-h, h), square
        for (inherit, template) in [(Some(0.0), None), (None, None), (Some(0.0), Some(1.0))] {
            let [a, b] = corners(under_an_unevenly_scaled_parent(inherit, template));
            close(a, [2.0 + 2.0 * h, 2.0 * h, 0.0]);
            close(b, [2.0 - h, h, 0.0]);
        }
        // Rrs: Rz(45), the parent's scale left out: sides (h, h) and (-h, h)
        let [a, b] = corners(under_an_unevenly_scaled_parent(Some(2.0), None));
        close(a, [2.0 + h, h, 0.0]);
        close(b, [2.0 - h, h, 0.0]);
        // a type FBX does not have is read as the default, and named
        let r = under_an_unevenly_scaled_parent(Some(7.0), None);
        close(r.mesh.positions[1], [2.0 + 2.0 * h, 2.0 * h, 0.0]);
        assert_eq!(r.notes, ["1 model names an InheritType other than FBX's three, read as its default (RrSs)"]);
    }

    #[test]
    fn a_line_of_models_that_take_the_scale_after_their_turns_keeps_every_turn_and_never_shears() {
        // scaled (2, 1, 1), then turned 45 about Z twice: Rz(90) * (2 1 1), where RSrs would give (2 1 1) * Rz(90)
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Scaling", &[2.0, 1.0, 1.0])]);
        f.model(11, &[("Lcl Rotation", &[0.0, 0.0, 45.0])]);
        f.model(12, &[("Lcl Rotation", &[0.0, 0.0, 45.0])]);
        f.connect(11, 10);
        f.connect(12, 11);
        f.connect(1, 12);
        let p = f.points();
        close(p[1], [0.0, 2.0, 0.0]);
        close(p[2], [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_model_that_takes_no_scale_from_its_parent_still_takes_its_grandparents() {
        // the grandparent scaled (1, 3, 1), the parent 2 (RSrs), the child turned 90 about Z (Rrs): Rz(90) * (1 3 1), the
        // parent's 2 left out
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Scaling", &[1.0, 3.0, 1.0])]);
        f.model(11, &[("Lcl Scaling", &[2.0, 2.0, 2.0]), ("InheritType", &[1.0])]);
        f.model(12, &[("Lcl Rotation", &[0.0, 0.0, 90.0]), ("InheritType", &[2.0])]);
        f.connect(11, 10);
        f.connect(12, 11);
        f.connect(1, 12);
        let p = f.points();
        close(p[1], [0.0, 1.0, 0.0]);
        close(p[2], [-3.0, 0.0, 0.0]);
    }

    const SHEARED_OR_NEGATIVE: &str = "the scale of a sheared or negatively scaled parent by RrSs or Rrs, which take the parent's \
         turn apart from its scale; how the FBX SDK does that for such a parent is not documented, so the place may differ in \
         Autodesk's programs";

    /// The notes of a file whose triangle is on model 12, under model 11 turned `turn` about Z and taking `inherit` from
    /// model 10, scaled `scale`; model 12 takes 11's place by `inner`.
    fn under_a_parent_of(scale: [f64; 3], turn: f64, inherit: f64, inner: f64) -> Vec<String> {
        let mut f = File::new();
        f.triangle(1);
        f.model(10, &[("Lcl Scaling", &scale)]);
        f.model(11, &[("Lcl Rotation", &[0.0, 0.0, turn]), ("InheritType", &[inherit])]);
        f.model(12, &[("InheritType", &[inner])]);
        f.connect(11, 10);
        f.connect(12, 11);
        f.connect(1, 12);
        f.read().notes
    }

    #[test]
    fn a_model_that_takes_a_sheared_or_negatively_scaled_parents_scale_apart_from_its_turn_is_named() {
        let named = |n: usize| [format!("{} {SHEARED_OR_NEGATIVE}", count(n, "model takes", "models take"))];
        // model 11 is (2 1 1) * Rz(45), sheared, when it takes model 10's scale before its turn (RSrs): model 12 is named
        // when it takes 11's place by RrSs or Rrs, or by a type FBX does not have (read as RrSs)
        for inner in [0.0, 2.0] {
            assert_eq!(under_a_parent_of([2.0, 1.0, 1.0], 45.0, 1.0, inner), named(1), "{inner}");
        }
        let notes = under_a_parent_of([2.0, 1.0, 1.0], 45.0, 1.0, 7.0);
        assert_eq!(notes[1..], named(1));
        // mirrored: model 10 scaled (-1 1 1) at the top; 11 is named, and 12 under it too
        assert_eq!(under_a_parent_of([-1.0, 1.0, 1.0], 30.0, 0.0, 0.0), named(2));
        assert_eq!(under_a_parent_of([-1.0, 1.0, 1.0], 30.0, 2.0, 1.0), named(1));
        // negative but not a mirror: (-1 -1 1) is a half turn about Z, which the documentation does not say `GetR` finds
        assert_eq!(under_a_parent_of([-1.0, -1.0, 1.0], 0.0, 0.0, 0.0), named(2));
        // taking the parent's scale before its own turn (RSrs) takes the parent's place whole, however it is taken apart
        assert!(under_a_parent_of([2.0, 1.0, 1.0], 45.0, 1.0, 1.0).is_empty());
        assert!(under_a_parent_of([-1.0, 1.0, 1.0], 30.0, 1.0, 1.0).is_empty());
        // turned and scaled unevenly along its own axes is neither: Rz(45) * (2 1 1) by RrSs, and (2 1 1) * Rz(90), which is
        // Rz(90) * (1 2 1), by RSrs
        assert!(under_a_parent_of([2.0, 1.0, 1.0], 45.0, 0.0, 0.0).is_empty());
        assert!(under_a_parent_of([2.0, 1.0, 1.0], 90.0, 1.0, 0.0).is_empty());
        assert!(under_a_parent_of([2.0, 1.0, 1.0], 90.0, 1.0, 2.0).is_empty());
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

    const AVERAGED: &str = "1 material's image texture (faces show each image's average colour)";
    const UNREAD: &str =
        "1 material's image texture neither embedded nor found beside the file, or not readable (faces show the material's diffuse colour)";

    /// A 3 x 1 PNG: red, blue and a green that is wholly transparent, which average to purple.
    fn purple_png() -> Vec<u8> {
        let pixels = vec![255, 0, 0, 255, 0, 0, 255, 255, 0, 255, 0, 0];
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_raw(3, 1, pixels).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    fn purple() -> Option<Paint> {
        Some(Paint::from([128, 0, 128]))
    }

    fn red() -> Option<Paint> {
        Some(Paint::from([255, 0, 0]))
    }

    #[test]
    fn a_diffuse_texture_embedded_in_the_file_shows_its_images_average_colour() {
        let mut f = painted("AllSame", vec![0]);
        let t = f.texture(30, 20);
        f.value(t, "RelativeFilename", "tex/missing.png");
        let v = f.video(40, 30);
        f.value(v, "Content", purple_png());
        // the importer, given the bytes alone, reads it
        assert_eq!(Fbx.import(&binary(&f.tree)).unwrap().color_of(0), purple());
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), purple());
        assert_eq!(r.skipped, [AVERAGED]);
        // what a video holds that is no image Daedalus reads leaves the material's colour, and is named
        let mut f = painted("AllSame", vec![0]);
        f.texture(30, 20);
        let v = f.video(40, 30);
        f.value(v, "Content", b"not an image".to_vec());
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), red());
        assert_eq!(r.skipped, [UNREAD]);
    }

    #[test]
    fn a_diffuse_textures_file_is_read_from_the_fbx_files_folder_down() {
        let dir = std::env::temp_dir().join(format!("daedalus-fbx-texture-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tex")).unwrap();
        std::fs::write(dir.join("tex/brick red.png"), purple_png()).unwrap();
        // the file named on the texture, or else on its video
        let on_texture = |name: &str| {
            let mut f = painted("AllSame", vec![0]);
            let t = f.texture(30, 20);
            f.value(t, "RelativeFilename", name);
            f.video(40, 30);
            binary(&f.tree)
        };
        let mut f = painted("AllSame", vec![0]);
        f.texture(30, 20);
        let v = f.video(40, 30);
        f.value(v, "RelativeFilename", "tex/brick red.png");
        for bytes in [on_texture(r"tex\brick red.png"), on_texture("./tex/brick red.png"), binary(&f.tree)] {
            let r = read(&bytes, Some(&dir)).unwrap();
            assert_eq!(r.mesh.color_of(0), purple());
            assert_eq!(r.skipped, [AVERAGED]);
        }
        // opened through its path, the file's own folder is where the image is looked for
        let path = dir.join("m.fbx");
        std::fs::write(&path, on_texture("tex/brick red.png")).unwrap();
        assert_eq!(crate::import_mesh(&path).unwrap().color_of(0), purple());
        let opened = crate::open_scene_read(&path, crate::UpAxis::File).unwrap();
        assert_eq!(opened.scene.root.mesh.color_of(0), purple());
        assert_eq!(opened.skipped, [AVERAGED]);
        // missing, above the folder, named by an absolute path, or with no folder to look in: the material's own colour
        let (inner, absolute) = (dir.join("tex"), dir.join("tex/brick red.png").to_string_lossy().into_owned());
        for (folder, name) in [
            (Some(&dir), "tex/missing.png"),
            (Some(&inner), "../tex/brick red.png"),
            (Some(&inner), absolute.as_str()),
            (None, "tex/brick red.png"),
        ] {
            let r = read(&on_texture(name), folder.map(PathBuf::as_path)).unwrap();
            assert_eq!(r.mesh.color_of(0), red(), "{name}");
            assert_eq!(r.skipped, [UNREAD], "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tga_dds_or_psd_texture_embedded_or_beside_the_file_shows_its_images_average_colour() {
        use image_io::tests::{purple_dds, purple_psd, purple_tga};
        // embedded: a TGA, which has no mark of its kind in its bytes, known by the file name on its video or else its
        // texture (relative, or as it was); DDS and PSD by their bytes
        let embedded = |on_video: Option<(&str, &str)>, on_texture: Option<(&str, &str)>, bytes: Vec<u8>| {
            let mut f = painted("AllSame", vec![0]);
            let t = f.texture(30, 20);
            let v = f.video(40, 30);
            for (node, name) in [(v, on_video), (t, on_texture)] {
                if let Some((field, name)) = name {
                    f.value(node, field, name);
                }
            }
            f.value(v, "Content", bytes);
            f.read()
        };
        for (on_video, on_texture, bytes) in [
            (Some(("RelativeFilename", "tex/brick.tga")), None, purple_tga(false)),
            (Some(("Filename", r"C:\textures\brick.TGA")), None, purple_tga(true)),
            (None, Some(("FileName", "/textures/brick.tga")), purple_tga(true)),
            (None, None, purple_dds()),
            (None, None, purple_psd()),
        ] {
            let r = embedded(on_video, on_texture, bytes);
            assert_eq!(r.mesh.color_of(0), purple(), "{on_video:?} {on_texture:?}");
            assert_eq!(r.skipped, [AVERAGED]);
        }
        // a TGA with no file name is not known as one
        let r = embedded(None, None, purple_tga(false));
        assert_eq!(r.mesh.color_of(0), red());
        assert_eq!(r.skipped, [UNREAD]);
        // files beside the FBX file
        let dir = std::env::temp_dir().join(format!("daedalus-fbx-formats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [("a.tga", purple_tga(false)), ("b.tga", purple_tga(true)), ("c.dds", purple_dds()), ("d.psd", purple_psd())] {
            std::fs::write(dir.join(name), bytes).unwrap();
            let mut f = painted("AllSame", vec![0]);
            let t = f.texture(30, 20);
            f.value(t, "RelativeFilename", name);
            let r = read(&binary(&f.tree), Some(&dir)).unwrap();
            assert_eq!(r.mesh.color_of(0), purple(), "{name}");
            assert_eq!(r.skipped, [AVERAGED]);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_diffuse_texture_whose_image_is_nowhere_keeps_the_material_colour_and_is_named() {
        let mut f = painted("AllSame", vec![0]);
        f.texture(30, 20);
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), red());
        assert_eq!(r.skipped, [UNREAD]);
    }

    #[test]
    fn layered_textures_and_textures_on_other_material_properties_are_named() {
        // a normal map, a layered texture on the specular colour and one on the diffuse colour, beside a diffuse texture
        let mut f = painted("AllSame", vec![0]);
        f.texture(30, 20);
        f.object("Texture", 31, "", &[]);
        f.object("LayeredTexture", 32, "", &[]);
        f.object("LayeredTexture", 33, "", &[]);
        f.connect_property(31, 20, "NormalMap");
        f.connect_property(32, 21, "SpecularColor");
        f.connect_property(33, 21, "DiffuseColor");
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), red());
        assert_eq!(
            r.skipped,
            [
                UNREAD,
                "1 material's layered texture (faces show the material's diffuse colour)",
                "2 material textures other than diffuse (NormalMap, SpecularColor)"
            ]
        );
    }

    #[test]
    fn an_image_that_several_textures_show_is_read_once() {
        let dir = std::env::temp_dir().join(format!("daedalus-fbx-shared-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tex")).unwrap();
        std::fs::write(dir.join("tex/a.png"), purple_png()).unwrap();
        // materials 20 and 21 each have a texture on the one video that holds the image; 22 and 23 each a texture that
        // names the one file, in two spellings
        let mut f = painted("AllSame", vec![0]);
        for m in [22, 23] {
            f.object("Material", m, "", &[]);
            f.connect(m, 10);
        }
        f.texture(30, 20);
        f.texture(31, 21);
        let v = f.video(40, 30);
        f.connect(40, 31);
        f.value(v, "Content", purple_png());
        for (texture, material, name) in [(32, 22, "tex/a.png"), (33, 23, r".\tex\a.png")] {
            let t = f.texture(texture, material);
            f.value(t, "RelativeFilename", name);
        }
        let bytes = binary(&f.tree);
        let r = read(&bytes, Some(&dir)).unwrap();
        assert_eq!(r.mesh.color_of(0), purple());
        assert_eq!(r.skipped, ["4 materials' image textures (faces show each image's average colour)"]);
        // the four textures decode two images: the video's and the file
        let tree = tree(&bytes).unwrap();
        let objects = tree.root().first_child_by_name("Objects").unwrap();
        let node = |name: &str, n: i64| objects.children_by_name(name).find(|o| id(o.attributes().first()) == Some(n)).unwrap();
        let mut images = Images::new(Some(&dir));
        let held = Some((40, node("Video", 40)));
        for (texture, video) in [(30, held), (31, held), (32, None), (33, None)] {
            assert_eq!(images.colour(node("Texture", texture), video), purple(), "{texture}");
        }
        assert_eq!((images.embedded.len(), images.files.len()), (1, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_material_no_model_shows_is_neither_read_nor_named() {
        // material 22 has an embedded image on its diffuse colour and a normal map, 23 a layered diffuse texture; no model
        // shows either
        let mut f = painted("AllSame", vec![0]);
        f.object("Material", 22, "", &[]);
        f.object("Material", 23, "", &[]);
        f.texture(30, 22);
        let v = f.video(40, 30);
        f.value(v, "Content", purple_png());
        f.object("Texture", 31, "", &[]);
        f.connect_property(31, 22, "NormalMap");
        f.object("LayeredTexture", 32, "", &[]);
        f.connect_property(32, 23, "DiffuseColor");
        let r = f.read();
        assert_eq!(r.mesh.color_of(0), red());
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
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
        let r = read(TEXT.as_bytes(), None).unwrap();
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

    /// Base64, as the text form writes an embedded file.
    fn base64_of(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut text = String::new();
        for group in bytes.chunks(3) {
            let n = group.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
            for i in 0..4 {
                text.push(if i <= group.len() { char::from(DIGITS[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
            }
        }
        text
    }

    #[test]
    fn an_image_embedded_in_the_text_form_is_read_as_the_binary_forms_is() {
        let png = base64_of(&purple_png());
        // cut in two strings, as long ones are
        let (a, b) = png.split_at(png.len() / 2);
        let text = TEXT
            .replace("\"aGVsbG8=\"", &format!("\"{a}\",\n\"{b}\""))
            .replace("\tVideo: 40", "\tTexture: 30, \"Texture::Image\", \"\" {\n\t}\n\tVideo: 40")
            .replace("\tC: \"OO\",20,10\n", "\tC: \"OO\",20,10\n\tC: \"OO\",40,30\n\tC: \"OP\",30,20, \"DiffuseColor\"\n");
        let r = read(text.as_bytes(), None).unwrap();
        assert_eq!(r.mesh.color_of(0), purple());
        assert_eq!(r.skipped, [AVERAGED]);
    }

    #[test]
    fn text_before_version_7_and_damaged_text_are_refused() {
        let old = "; FBX 6.1.0 project file\nFBXHeaderExtension:  {\n\tFBXVersion: 6100\n}\n";
        assert!(matches!(read(old.as_bytes(), None), Err(IoError::Unsupported(e)) if e.contains("before version 7")));
        // refused for its version before its body, which lays values out in a way version 7 does not (a line that
        // carries on the one before it with a comma)
        let body = "Objects:  {\n\tModel: \"Model::Cube\", \"Mesh\" {\n\t\tVertices: 0,0,0,1,0,0\n\t\t,1,1,0\n\t}\n}\n";
        let old = format!("; FBX 6.1.0 project file\nFBXHeaderExtension:  {{\n\tFBXVersion: 6100\n}}\n{body}");
        assert!(matches!(read(old.as_bytes(), None), Err(IoError::Unsupported(e)) if e.contains("before version 7")));
        let Err(IoError::Parse(e)) = read(old.replace("6100", "7400").as_bytes(), None) else { panic!("refused") };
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
            let Err(IoError::Parse(e)) = read(bad, None) else { panic!("{bad:?} is refused") };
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
