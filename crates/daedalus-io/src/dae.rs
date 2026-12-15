use crate::formats::count;
use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{MAX_PLACED_COPIES, MAX_PLACED_VERTICES};
use daedalus_core::{mesh::Paint, Mesh};
use roxmltree::{Document, Node};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Component, Path, PathBuf};

/// COLLADA (.dae). Reads `triangles`, `polylist` and `polygons` primitives; the visual scene's nodes place each geometry
/// (`matrix`, `translate`, `rotate`, `scale`, `lookat` and `skew`, nested nodes and `instance_node`); a face takes the
/// diffuse colour of its material (`bind_material`, then the effect's `diffuse` colour, or the average colour of the image
/// its diffuse texture shows); `<unit meter>` scales the model to metres and `<up_axis>` (Y_UP when the file does not say, as
/// COLLADA does; X_UP too) turns it into Z-up. An `instance_controller` shows a skin's mesh in the pose it was bound in (its
/// `bind_shape_matrix`; the joints place it, so the node's own transform does not) and a morph's base mesh. A file with no
/// visual scene places every geometry as it is. What is not read (joints and weights, morph targets, animation, the textures
/// themselves, textures in other slots than diffuse) is named in [`Read::skipped`]; normals are ignored.
pub struct Dae;

/// What [`read`] makes of a COLLADA file.
pub struct Read {
    pub mesh: Mesh,
    /// What is in the file but not in the model, with how many ("1 skin (joints and weights ...)"); empty when all was read.
    pub skipped: Vec<String>,
    /// What was passed over on the way ("1 lookat that points nowhere ...").
    pub notes: Vec<String>,
}

/// The largest image file a texture's average colour is taken from.
const MAX_IMAGE_BYTES: u64 = 128 << 20;

type M4 = [[f64; 4]; 4];

const IDENTITY: M4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// How deep nodes nest, instance_node included (a node that instances itself would never end).
const MAX_DEPTH: usize = 64;

fn mul(a: &M4, b: &M4) -> M4 {
    let mut r = [[0.0; 4]; 4];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn apply(m: &M4, p: [f64; 3]) -> [f64; 3] {
    let row = |i: usize| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3];
    [row(0), row(1), row(2)]
}

/// The determinant of the 3x3 part: negative when the transform mirrors, which turns faces inside out.
fn det3(m: &M4) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Turns what is Y-up or X-up into Z-up (a proper rotation, no mirroring).
fn up_matrix(up: &str) -> M4 {
    match up {
        // (x, y, z) -> (x, -z, y)
        "Y_UP" => [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        // (x, y, z) -> (-z, y, x)
        "X_UP" => [[0.0, 0.0, -1.0, 0.0], [0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        _ => IDENTITY,
    }
}

/// Sixteen floats, row by row, as COLLADA writes a matrix.
fn matrix(v: &[f64]) -> M4 {
    [[v[0], v[1], v[2], v[3]], [v[4], v[5], v[6], v[7]], [v[8], v[9], v[10], v[11]], [v[12], v[13], v[14], v[15]]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `v` made one long; None when it is too short to have a direction (or not a finite number).
fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot(v, v).sqrt();
    (len > 1e-12 && len.is_finite()).then(|| v.map(|c| c / len))
}

/// A `<lookat>` (eye, interest point and up, as GLU's gluLookAt takes them): the transform that puts a camera at the eye
/// looking at the point, its up as near `up` as it can be. A COLLADA camera looks down its -Z with +Y up, so this is the
/// inverse of gluLookAt's view matrix. None when it points nowhere (the eye on the point, or up along the view).
fn lookat(v: &[f64]) -> Option<M4> {
    let eye = [v[0], v[1], v[2]];
    let f = unit(sub([v[3], v[4], v[5]], eye))?;
    let s = cross(f, unit([v[6], v[7], v[8]])?);
    // up and the view nearly along one line turn the camera by rounding error alone
    if dot(s, s) < 1e-18 {
        return None;
    }
    let s = unit(s)?;
    let u = cross(s, f);
    Some([[s[0], u[0], -f[0], eye[0]], [s[1], u[1], -f[1], eye[1]], [s[2], u[2], -f[2], eye[2]], [0.0, 0.0, 0.0, 1.0]])
}

/// A `<skew>` (an angle in degrees, the rotation axis, the translation axis), as RenderMan's Skew: points slide along the
/// translation axis in proportion to how far across it they lie, so the rotation axis turns by the angle towards the
/// translation axis. None when it cannot be made: an axis of no length, the two along one line, or an angle that reaches the
/// translation axis.
fn skew(v: &[f64]) -> Option<M4> {
    let along_axis = unit([v[4], v[5], v[6]])?;
    let turned = [v[1], v[2], v[3]];
    let along = dot(turned, along_axis);
    let across = sub(turned, along_axis.map(|c| c * along));
    let width = dot(across, across).sqrt();
    if width <= 1e-9 * dot(turned, turned).sqrt() {
        return None;
    }
    let across_axis = across.map(|c| c / width);
    // the rotation axis's angle from the across direction towards the translation axis, before and after
    let after = along.atan2(width) + v[0].to_radians();
    if !after.is_finite() || after.abs() >= std::f64::consts::FRAC_PI_2 - 1e-9 {
        return None;
    }
    let k = after.tan() - along / width;
    let mut m = IDENTITY;
    for (i, row) in m.iter_mut().take(3).enumerate() {
        for (j, c) in row.iter_mut().take(3).enumerate() {
            *c += k * along_axis[i] * across_axis[j];
        }
    }
    Some(m)
}

/// A node's own transform: its `matrix`, `translate`, `rotate`, `scale`, `lookat` and `skew` elements, in the order written.
/// A lookat that points nowhere moves to its eye without turning, and a skew that cannot be made is left out; both are
/// counted in `tally`, once each however often their node is placed.
fn local_transform(node: Node, tally: &mut Tally) -> M4 {
    let mut m = IDENTITY;
    for c in node.children().filter(|c| c.is_element()) {
        let v = floats(c);
        let t = match (c.tag_name().name(), v.len()) {
            ("matrix", 16) => matrix(&v),
            ("lookat", 9) => lookat(&v).unwrap_or_else(|| {
                tally.flat_lookats.insert(c.id());
                [[1.0, 0.0, 0.0, v[0]], [0.0, 1.0, 0.0, v[1]], [0.0, 0.0, 1.0, v[2]], [0.0, 0.0, 0.0, 1.0]]
            }),
            ("skew", 7) => match skew(&v) {
                Some(t) => t,
                None => {
                    tally.bad_skews.insert(c.id());
                    continue;
                }
            },
            ("translate", 3) => [[1.0, 0.0, 0.0, v[0]], [0.0, 1.0, 0.0, v[1]], [0.0, 0.0, 1.0, v[2]], [0.0, 0.0, 0.0, 1.0]],
            ("scale", 3) => [[v[0], 0.0, 0.0, 0.0], [0.0, v[1], 0.0, 0.0], [0.0, 0.0, v[2], 0.0], [0.0, 0.0, 0.0, 1.0]],
            ("rotate", 4) => {
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                if len == 0.0 {
                    continue;
                }
                let (x, y, z) = (v[0] / len, v[1] / len, v[2] / len);
                let (s, co) = v[3].to_radians().sin_cos();
                let k = 1.0 - co;
                [
                    [co + x * x * k, x * y * k - z * s, x * z * k + y * s, 0.0],
                    [y * x * k + z * s, co + y * y * k, y * z * k - x * s, 0.0],
                    [z * x * k - y * s, z * y * k + x * s, co + z * z * k, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            _ => continue,
        };
        m = mul(&m, &t);
    }
    m
}

fn children<'a, 'b>(n: Node<'a, 'b>, name: &'static str) -> impl Iterator<Item = Node<'a, 'b>> {
    n.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn first_descendant<'a, 'b>(n: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    n.descendants().find(|d| d.is_element() && d.tag_name().name() == name)
}

fn floats(n: Node) -> Vec<f64> {
    n.text().unwrap_or("").split_whitespace().filter_map(|s| s.parse().ok()).collect()
}

fn ints(n: Node) -> Vec<usize> {
    n.text().unwrap_or("").split_whitespace().filter_map(|s| s.parse().ok()).collect()
}

fn strip_hash(s: &str) -> &str {
    s.strip_prefix('#').unwrap_or(s)
}

/// One `<geometry>`: its vertices and faces as the file has them, each face with the material symbol its primitive names.
#[derive(Default)]
struct Geo {
    positions: Vec<[f64; 3]>,
    faces: Vec<Vec<u32>>,
    symbols: Vec<Option<String>>,
}

fn parse_geometry(mesh: Node) -> Result<Geo, IoError> {
    let mut geo = Geo::default();
    // source id -> (data, stride)
    let mut sources: HashMap<&str, (Vec<f64>, usize)> = HashMap::new();
    for src in children(mesh, "source") {
        let Some(id) = src.attribute("id") else { continue };
        let data = children(src, "float_array").next().map(floats).unwrap_or_default();
        let stride = first_descendant(src, "accessor").and_then(|a| a.attribute("stride")).and_then(|s| s.parse().ok()).unwrap_or(1);
        sources.insert(id, (data, stride));
    }

    // <vertices id> -> id of its POSITION source
    let mut vertices: HashMap<&str, &str> = HashMap::new();
    for v in children(mesh, "vertices") {
        let Some(id) = v.attribute("id") else { continue };
        for input in children(v, "input") {
            if input.attribute("semantic") == Some("POSITION") {
                if let Some(s) = input.attribute("source") {
                    vertices.insert(id, strip_hash(s));
                }
            }
        }
    }

    // Source vertex index -> output vertex index, per source.
    let mut remap: HashMap<(&str, usize), u32> = HashMap::new();

    for prim in mesh.children().filter(|c| c.is_element() && matches!(c.tag_name().name(), "triangles" | "polylist" | "polygons")) {
        let inputs: Vec<Node> = children(prim, "input").collect();
        let max_offset = inputs.iter().filter_map(|i| i.attribute("offset").and_then(|o| o.parse::<usize>().ok())).max().unwrap_or(0);
        // a corner's indices, and a triangle's: an offset so large these do not fit a number is a damaged file
        let too_large = || IoError::Parse(format!("an input's offset ({max_offset}) is too large"));
        let stride = max_offset.checked_add(1).ok_or_else(too_large)?;
        let triangle = stride.checked_mul(3).ok_or_else(too_large)?;
        let Some(vin) = inputs.iter().find(|i| i.attribute("semantic") == Some("VERTEX")) else {
            continue;
        };
        let voffset: usize = vin.attribute("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
        let vref = strip_hash(vin.attribute("source").unwrap_or(""));
        let Some(&src_id) = vertices.get(vref) else { continue };
        let Some((pos, pstride)) = sources.get(src_id) else { continue };
        if *pstride < 3 {
            continue;
        }

        let mut corner = |index: usize, geo: &mut Geo| -> Option<u32> {
            if let Some(&v) = remap.get(&(src_id, index)) {
                return Some(v);
            }
            let o = index.checked_mul(*pstride)?;
            let p = pos.get(o..o.checked_add(3)?)?;
            geo.positions.push([p[0], p[1], p[2]]);
            let v = (geo.positions.len() - 1) as u32;
            remap.insert((src_id, index), v);
            Some(v)
        };

        // Each entry is the interleaved index list for one face.
        let mut face_lists: Vec<Vec<usize>> = Vec::new();
        match prim.tag_name().name() {
            "triangles" => {
                if let Some(p) = children(prim, "p").next() {
                    for tri in ints(p).chunks_exact(triangle) {
                        face_lists.push(tri.to_vec());
                    }
                }
            }
            "polylist" => {
                let vcount = children(prim, "vcount").next().map(ints).unwrap_or_default();
                if let Some(p) = children(prim, "p").next() {
                    let all = ints(p);
                    let mut at = 0;
                    for n in vcount {
                        let end = n.checked_mul(stride).and_then(|k| k.checked_add(at)).unwrap_or(usize::MAX);
                        if end > all.len() {
                            return Err(IoError::Parse("polylist <p> shorter than <vcount>".into()));
                        }
                        face_lists.push(all[at..end].to_vec());
                        at = end;
                    }
                }
            }
            _ => {
                for p in children(prim, "p") {
                    face_lists.push(ints(p));
                }
            }
        }

        let symbol = prim.attribute("material");
        for list in face_lists {
            let idx: Vec<u32> = list.chunks_exact(stride).filter_map(|c| corner(c[voffset], &mut geo)).collect();
            if idx.len() >= 3 {
                geo.faces.push(idx);
                geo.symbols.push(symbol.map(str::to_string));
            }
        }
    }
    Ok(geo)
}

/// The colour 0..1 floats of a COLLADA colour as a paint.
fn paint_of(rgba: &[f64]) -> Option<Paint> {
    if rgba.len() < 3 {
        return None;
    }
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Paint::from([c(rgba[0]), c(rgba[1]), c(rgba[2])]))
}

/// Whether an `instance_geometry` or `instance_controller` binds any material.
fn has_bindings(instance: Node) -> bool {
    instance.descendants().any(|n| {
        n.is_element() && n.tag_name().name() == "instance_material" && n.attribute("symbol").is_some() && n.attribute("target").is_some()
    })
}

/// A percent-escaped URI (`brick%20wall.png`) as the text it stands for.
fn percent_decoded(uri: &str) -> Option<String> {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(uri.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The file an image's URI names when it lies in `folder` or a folder inside it: a relative path, percent escapes decoded,
/// either slash. An absolute path, a drive or scheme (`C:`, `file:`) or a `..` is not followed: a file read for a model
/// stays beside it.
fn image_path(folder: &Path, uri: &str) -> Option<PathBuf> {
    let decoded = percent_decoded(uri.trim())?.replace('\\', "/");
    if decoded.is_empty() || decoded.contains(':') {
        return None;
    }
    let rel = Path::new(&decoded);
    rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| folder.join(rel))
}

/// The colour an image averages to, each pixel weighed by how opaque it is; None when the file is not a regular file of at
/// most `MAX_IMAGE_BYTES`, not an image Daedalus reads (PNG, JPEG, TIFF, BMP), or wholly transparent.
fn average_colour(path: &Path) -> Option<Paint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let image = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?.into_rgba8();
    let mut sum = [0u64; 4];
    for p in image.pixels() {
        let a = u64::from(p[3]);
        for k in 0..3 {
            sum[k] += u64::from(p[k]) * a;
        }
        sum[3] += a;
    }
    if sum[3] == 0 {
        return None;
    }
    let c = |s: u64| (s as f64 / sum[3] as f64).round() as u8;
    Some(Paint::from([c(sum[0]), c(sum[1]), c(sum[2])]))
}

/// What the file holds that is not read as it says, counted while reading.
#[derive(Default)]
struct Tally {
    /// Skin and morph controllers shown in their rest pose or base shape, by id.
    skins: HashSet<String>,
    morphs: HashSet<String>,
    /// `instance_controller`s whose chain of controllers leads to no geometry.
    lost_controllers: usize,
    /// Materials whose diffuse is an image texture: its average colour taken, or the image not found or not readable.
    averaged: usize,
    unread_textures: usize,
    /// Textures in the materials' other slots (specular, transparent, bump...), and the names of those slots.
    other_textures: usize,
    other_slots: BTreeSet<String>,
    /// The `lookat` and `skew` elements that could not be followed.
    flat_lookats: HashSet<roxmltree::NodeId>,
    bad_skews: HashSet<roxmltree::NodeId>,
}

impl Tally {
    /// The lists [`Read`] holds: what is not in the model, and what was passed over.
    fn lists(&self, animations: usize) -> (Vec<String>, Vec<String>) {
        let mut skipped = Vec::new();
        let some = |n: usize, line: String, out: &mut Vec<String>| {
            if n > 0 {
                out.push(line);
            }
        };
        let n = self.skins.len();
        some(n, format!("{} (joints and weights; the mesh is read in the pose it was bound in)", count(n, "skin", "skins")), &mut skipped);
        let n = self.morphs.len();
        some(n, format!("{} (blend targets; the base mesh is read)", count(n, "morph", "morphs")), &mut skipped);
        some(animations, format!("{} (the model is read as it stands)", count(animations, "animation", "animations")), &mut skipped);
        let textures = |n: usize| count(n, "material's image texture", "materials' image textures");
        let n = self.averaged;
        some(n, format!("{} (faces show each image's average colour)", textures(n)), &mut skipped);
        let n = self.unread_textures;
        some(n, format!("{} not found beside the file or not readable (faces left unpainted)", textures(n)), &mut skipped);
        let n = self.other_textures;
        let slots = self.other_slots.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
        some(n, format!("{} other than diffuse ({slots})", count(n, "material texture", "material textures")), &mut skipped);
        let n = self.lost_controllers;
        some(n, format!("{} whose mesh is not in the file", count(n, "instance_controller", "instance_controllers")), &mut skipped);
        let mut notes = Vec::new();
        let n = self.flat_lookats.len();
        let flat = count(n, "lookat that points nowhere, placed at its eye", "lookats that point nowhere, placed at their eyes");
        some(n, format!("{flat} without turning"), &mut notes);
        let n = self.bad_skews.len();
        some(
            n,
            format!(
                "{} that cannot be made (an axis of no length, the axes along one line, or an angle past the translation axis), left out",
                count(n, "skew", "skews")
            ),
            &mut notes,
        );
        (skipped, notes)
    }
}

struct Scene<'a, 'b, 'p> {
    ids: HashMap<&'a str, Node<'a, 'b>>,
    geos: HashMap<&'a str, std::rc::Rc<Geo>>,
    out: Mesh,
    /// The nodes and geometries placed so far, counted against the budget every format shares (`MAX_PLACED_COPIES`).
    copies: usize,
    /// The unit and up axis: where a skin's joints are, which place it instead of its node.
    base: M4,
    /// The folder the file is in, where its texture images are looked for (None: images are not read).
    folder: Option<&'p Path>,
    /// Each material's paint by id, worked out once.
    materials: HashMap<&'a str, Option<Paint>>,
    /// Each image file's average colour, read once.
    images: HashMap<PathBuf, Option<Paint>>,
    tally: Tally,
}

impl<'a, 'b> Scene<'a, 'b, '_> {
    /// The geometry `instance` names (an `instance_geometry`) or shows (an `instance_controller`), and the transform that
    /// places it, `m` being its node's.
    fn source(&mut self, instance: Node<'a, 'b>, m: &M4) -> Option<(&'a str, M4)> {
        let id = instance.attribute("url").map(strip_hash)?;
        if instance.tag_name().name() == "instance_geometry" {
            return Some((id, *m));
        }
        let found = self.controller_mesh(id);
        if found.is_none() {
            self.tally.lost_controllers += 1;
        }
        let (geometry, rest, skinned) = found?;
        // a skin's joints place it, not its node: in the pose it was bound in they put it where its bind shape matrix says
        Some((geometry, mul(if skinned { &self.base } else { m }, &rest)))
    }

    /// The geometry a controller shows, through skins (each with its `bind_shape_matrix`) and morphs (their base mesh) to the
    /// mesh at the end, the transform from that mesh to the skin's place, and whether a skin is on the way. None when the
    /// chain leads nowhere (or round in a circle).
    fn controller_mesh(&mut self, mut id: &'a str) -> Option<(&'a str, M4, bool)> {
        let mut m = IDENTITY;
        let (mut skins, mut morphs) = (Vec::new(), Vec::new());
        for _ in 0..MAX_DEPTH {
            let node = *self.ids.get(id)?;
            match node.tag_name().name() {
                "geometry" => {
                    let skinned = !skins.is_empty();
                    self.tally.skins.extend(skins);
                    self.tally.morphs.extend(morphs);
                    return Some((id, m, skinned));
                }
                "controller" => {
                    if let Some(skin) = children(node, "skin").next() {
                        skins.push(id.to_string());
                        let v = children(skin, "bind_shape_matrix").next().map(floats).unwrap_or_default();
                        if v.len() == 16 {
                            m = mul(&m, &matrix(&v));
                        }
                        id = strip_hash(skin.attribute("source")?);
                    } else {
                        let morph = children(node, "morph").next()?;
                        morphs.push(id.to_string());
                        id = strip_hash(morph.attribute("source")?);
                    }
                }
                _ => return None,
            }
        }
        None
    }

    /// Puts the geometry `instance` names into the model through `m`, its faces painted by the material bindings under it.
    fn place(&mut self, instance: Node<'a, 'b>, m: &M4) -> Result<(), IoError> {
        let Some((id, m)) = self.source(instance, m) else { return Ok(()) };
        let Some(geometry) = self.ids.get(id).copied() else { return Ok(()) };
        let geo = match self.geos.get(id) {
            Some(g) => g.clone(),
            None => {
                let g = std::rc::Rc::new(match children(geometry, "mesh").next() {
                    Some(mesh) => parse_geometry(mesh)?,
                    None => Geo::default(),
                });
                self.geos.insert(id, g.clone());
                g
            }
        };
        self.count_copy()?;
        if self.out.positions.len().saturating_add(geo.positions.len()) > MAX_PLACED_VERTICES {
            return Err(IoError::Parse(format!(
                "the model holds more than {MAX_PLACED_VERTICES} vertices once every copy is put in place"
            )));
        }
        let bound = self.bindings(instance);
        self.add(&geo, &bound, &m);
        Ok(())
    }

    /// One more node or geometry placed: an error once past the budget (nodes placing nodes twice over, level after level,
    /// would place them 2^levels times).
    fn count_copy(&mut self) -> Result<(), IoError> {
        self.copies += 1;
        if self.copies > MAX_PLACED_COPIES {
            return Err(IoError::Parse(format!(
                "the model places more than {MAX_PLACED_COPIES} copies of its nodes (copies nested inside copies multiply)"
            )));
        }
        Ok(())
    }

    /// Material symbol -> its paint, from the `instance_material` bindings under `instance` (an `instance_geometry` or
    /// `instance_controller`).
    fn bindings(&mut self, instance: Node<'a, 'b>) -> HashMap<&'a str, Option<Paint>> {
        let mut bound = HashMap::new();
        for im in instance.descendants().filter(|n| n.is_element() && n.tag_name().name() == "instance_material") {
            if let (Some(sym), Some(target)) = (im.attribute("symbol"), im.attribute("target")) {
                let material = self.ids.get(strip_hash(target)).copied();
                bound.insert(sym, material.and_then(|mat| self.material_paint(mat)));
            }
        }
        bound
    }

    /// A `<material>`'s paint: its effect's diffuse `<color>`, or the average colour of the image its diffuse `<texture>`
    /// shows (found beside the file); worked out once for each material. Textures in its other slots are counted, not read.
    fn material_paint(&mut self, material: Node<'a, 'b>) -> Option<Paint> {
        let id = material.attribute("id")?;
        if let Some(p) = self.materials.get(id) {
            return *p;
        }
        let effect = first_descendant(material, "instance_effect")
            .and_then(|i| i.attribute("url"))
            .and_then(|url| self.ids.get(strip_hash(url)).copied());
        let diffuse = effect.and_then(|e| first_descendant(e, "diffuse"));
        // the slot each texture is in (specular, transparent, bump...): only the diffuse one is read
        let slots = effect.into_iter().flat_map(|e| e.descendants()).filter(|n| n.tag_name().name() == "texture");
        for slot in slots.filter_map(|t| t.parent_element()).filter(|s| Some(*s) != diffuse) {
            self.tally.other_textures += 1;
            self.tally.other_slots.insert(slot.tag_name().name().to_string());
        }
        let paint = match (effect, diffuse) {
            (Some(effect), Some(diffuse)) => match (children(diffuse, "color").next(), children(diffuse, "texture").next()) {
                (Some(color), _) => paint_of(&floats(color)),
                (None, Some(texture)) => {
                    let average =
                        texture.attribute("texture").and_then(|t| self.image_uri(effect, t)).and_then(|uri| self.image_paint(uri));
                    if average.is_some() {
                        self.tally.averaged += 1;
                    } else {
                        self.tally.unread_textures += 1;
                    }
                    average
                }
                (None, None) => None,
            },
            _ => None,
        };
        self.materials.insert(id, paint);
        paint
    }

    /// The URI of the image a diffuse `<texture texture="...">` shows: through the effect's `newparam`s (COLLADA 1.4: a
    /// sampler2D whose source is a surface whose `init_from` names the image; 1.5: a sampler2D's `instance_image`), or an
    /// image the attribute names itself, as some files do.
    fn image_uri(&self, effect: Node<'a, 'b>, sampler: &'a str) -> Option<&'a str> {
        let param = |sid: &str| effect.descendants().find(|n| n.tag_name().name() == "newparam" && n.attribute("sid") == Some(sid));
        let image = match param(sampler).and_then(|p| first_descendant(p, "sampler2D")) {
            Some(s) => match children(s, "instance_image").next().and_then(|i| i.attribute("url")) {
                Some(url) => strip_hash(url),
                None => {
                    let surface = param(children(s, "source").next()?.text()?.trim()).and_then(|p| first_descendant(p, "surface"))?;
                    children(surface, "init_from").next()?.text()?.trim()
                }
            },
            None => sampler,
        };
        let image = self.ids.get(image).filter(|n| n.tag_name().name() == "image")?;
        let from = first_descendant(*image, "init_from")?;
        // COLLADA 1.5 puts the file in a <ref>
        children(from, "ref").next().unwrap_or(from).text()
    }

    /// The average colour of the image file `uri` names beside the model, read once for each file.
    fn image_paint(&mut self, uri: &str) -> Option<Paint> {
        let folder = self.folder.map(|f| if f.as_os_str().is_empty() { Path::new(".") } else { f })?;
        let path = image_path(folder, uri)?;
        if let Some(p) = self.images.get(&path) {
            return *p;
        }
        // nor is a link in the folder that leads out of it
        let inside = |p: &Path| Some(std::fs::canonicalize(p).ok()?.starts_with(std::fs::canonicalize(folder).ok()?));
        let paint = if inside(&path) == Some(true) { average_colour(&path) } else { None };
        self.images.insert(path, paint);
        paint
    }

    /// Appends `geo` through `m`, each face painted by what its material symbol is bound to.
    fn add(&mut self, geo: &Geo, bound: &HashMap<&str, Option<Paint>>, m: &M4) {
        let base = self.out.positions.len() as u32;
        for p in &geo.positions {
            self.out.add_vertex(apply(m, *p));
        }
        let mirrored = det3(m) < 0.0;
        for (face, symbol) in geo.faces.iter().zip(&geo.symbols) {
            let mut idx: Vec<u32> = face.iter().map(|i| base + i).collect();
            if mirrored {
                idx.reverse();
            }
            let at = self.out.faces.len();
            self.out.add_face(idx);
            let paint = symbol.as_deref().and_then(|s| match bound.get(s) {
                Some(p) => *p,
                // a symbol that is a material's own id, with no binding
                None => {
                    let material = self.ids.get(s).copied().filter(|n| n.tag_name().name() == "material");
                    material.and_then(|mat| self.material_paint(mat))
                }
            });
            if paint.is_some() {
                self.out.set_color(at, paint);
            }
        }
    }

    fn visit(&mut self, node: Node<'a, 'b>, parent: &M4, depth: usize) -> Result<(), IoError> {
        if depth > MAX_DEPTH {
            return Err(IoError::Parse("DAE nodes nest too deep".into()));
        }
        self.count_copy()?;
        let m = mul(parent, &local_transform(node, &mut self.tally));
        for c in node.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "instance_geometry" | "instance_controller" => self.place(c, &m)?,
                "node" => self.visit(c, &m, depth + 1)?,
                "instance_node" => {
                    if let Some(n) = c.attribute("url").and_then(|u| self.ids.get(strip_hash(u)).copied()) {
                        self.visit(n, &m, depth + 1)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl MeshImporter for Dae {
    fn extensions(&self) -> &'static [&'static str] {
        &["dae"]
    }

    /// The model, its texture images not read (there is no folder to find them in).
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        read(bytes, None).map(|r| r.mesh)
    }
}

/// Reads a COLLADA file (see [`Dae`]), looking for its texture images in `folder` (the file's own) and the folders inside it.
pub fn read(bytes: &[u8], folder: Option<&Path>) -> Result<Read, IoError> {
    let text = std::str::from_utf8(bytes).map_err(|_| IoError::Parse("DAE is not UTF-8".into()))?;
    let doc = Document::parse(text).map_err(|e| IoError::Parse(e.to_string()))?;
    let elements = || doc.descendants().filter(|n| n.is_element());

    // the model is in metres and Z-up
    let meter: f64 = elements()
        .find(|n| n.tag_name().name() == "unit")
        .and_then(|u| u.attribute("meter"))
        .and_then(|m| m.parse().ok())
        .filter(|m: &f64| *m > 0.0 && m.is_finite())
        .unwrap_or(1.0);
    let up = elements().find(|n| n.tag_name().name() == "up_axis").and_then(|n| n.text()).map_or("Y_UP", str::trim);
    let scale = [[meter, 0.0, 0.0, 0.0], [0.0, meter, 0.0, 0.0], [0.0, 0.0, meter, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let base = mul(&up_matrix(up), &scale);

    let ids: HashMap<&str, Node> = elements().filter_map(|n| n.attribute("id").map(|id| (id, n))).collect();
    let mut scene = Scene {
        ids,
        geos: HashMap::new(),
        out: Mesh::new(),
        copies: 0,
        base,
        folder,
        materials: HashMap::new(),
        images: HashMap::new(),
        tally: Tally::default(),
    };

    let visual = elements()
        .find(|n| n.tag_name().name() == "instance_visual_scene")
        .and_then(|i| i.attribute("url"))
        .and_then(|u| scene.ids.get(strip_hash(u)).copied());
    if let Some(vs) = visual {
        for node in children(vs, "node") {
            scene.visit(node, &base, 0)?;
        }
    }
    if scene.out.faces.is_empty() {
        // no scene (or one with nothing in it): every geometry as it is, painted by the first place in the file that
        // instances it with materials bound
        for geometry in elements().filter(|n| n.tag_name().name() == "geometry") {
            if let Some(mesh) = children(geometry, "mesh").next() {
                let geo = parse_geometry(mesh)?;
                let instance = geometry.attribute("id").and_then(|id| {
                    elements().find(|n| {
                        n.tag_name().name() == "instance_geometry" && n.attribute("url").map(strip_hash) == Some(id) && has_bindings(*n)
                    })
                });
                let bound = match instance {
                    Some(i) => scene.bindings(i),
                    None => HashMap::new(),
                };
                scene.add(&geo, &bound, &base);
            }
        }
    }

    if scene.out.faces.is_empty() {
        return Err(IoError::Parse("DAE contains no polygon geometry".into()));
    }
    let animations = elements()
        .filter(|n| n.tag_name().name() == "animation" && n.parent_element().is_some_and(|p| p.tag_name().name() == "library_animations"))
        .count();
    let (skipped, notes) = scene.tally.lists(animations);
    Ok(Read { mesh: scene.out, skipped, notes })
}

impl MeshExporter for Dae {
    fn extensions(&self) -> &'static [&'static str] {
        &["dae"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        let mut s = String::new();
        s.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
        s.push_str("<COLLADA xmlns=\"http://www.collada.org/2005/11/COLLADASchema\" version=\"1.4.1\">\n");
        s.push_str("<asset><unit name=\"meter\" meter=\"1\"/><up_axis>Z_UP</up_axis></asset>\n");
        s.push_str("<library_geometries><geometry id=\"mesh\" name=\"mesh\"><mesh>\n");
        let _ = writeln!(s, "<source id=\"pos\"><float_array id=\"pos-array\" count=\"{}\">", mesh.positions.len() * 3);
        for p in &mesh.positions {
            let _ = write!(s, "{} {} {} ", p[0], p[1], p[2]);
        }
        let _ = writeln!(
            s,
            "</float_array><technique_common><accessor source=\"#pos-array\" count=\"{}\" stride=\"3\">\
<param name=\"X\" type=\"float\"/><param name=\"Y\" type=\"float\"/><param name=\"Z\" type=\"float\"/>\
</accessor></technique_common></source>",
            mesh.positions.len()
        );
        s.push_str("<vertices id=\"verts\"><input semantic=\"POSITION\" source=\"#pos\"/></vertices>\n");
        // a face with holes goes out as its triangles (a polylist has no holes)
        let (polys, _) = mesh.polygons();
        let _ = writeln!(s, "<polylist count=\"{}\"><input semantic=\"VERTEX\" source=\"#verts\" offset=\"0\"/><vcount>", polys.len());
        for f in &polys {
            let _ = write!(s, "{} ", f.len());
        }
        s.push_str("</vcount><p>");
        for f in &polys {
            for i in f {
                let _ = write!(s, "{i} ");
            }
        }
        s.push_str("</p></polylist>\n</mesh></geometry></library_geometries>\n");
        s.push_str("<library_visual_scenes><visual_scene id=\"scene\"><node id=\"n\"><instance_geometry url=\"#mesh\"/></node></visual_scene></library_visual_scenes>\n");
        s.push_str("<scene><instance_visual_scene url=\"#scene\"/></scene>\n</COLLADA>\n");
        Ok(s.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_quad() {
        let mut m = Mesh::new();
        let a = m.add_vertex([0.0, 0.0, 0.0]);
        let b = m.add_vertex([1.0, 0.0, 0.0]);
        let c = m.add_vertex([1.0, 1.0, 0.0]);
        let d = m.add_vertex([0.0, 1.0, 0.0]);
        m.add_face(vec![a, b, c, d]);
        let back = Dae.import(&Dae.export(&m).unwrap()).unwrap();
        assert_eq!(back.faces, vec![vec![0, 1, 2, 3]]);
        assert_eq!(back.positions, m.positions);
    }

    #[test]
    fn triangles_with_normals_offset() {
        let src = r##"<COLLADA><library_geometries><geometry id="g"><mesh>
<source id="p"><float_array id="pa" count="9">0 0 0 1 0 0 0 1 0</float_array>
<technique_common><accessor source="#pa" count="3" stride="3"/></technique_common></source>
<source id="n"><float_array id="na" count="3">0 0 1</float_array>
<technique_common><accessor source="#na" count="1" stride="3"/></technique_common></source>
<vertices id="v"><input semantic="POSITION" source="#p"/></vertices>
<triangles count="1"><input semantic="VERTEX" source="#v" offset="0"/><input semantic="NORMAL" source="#n" offset="1"/>
<p>0 0 1 0 2 0</p></triangles></mesh></geometry></library_geometries></COLLADA>"##;
        let m = Dae.import(src.as_bytes()).unwrap();
        assert_eq!(m.faces, vec![vec![0, 1, 2]]);
    }

    /// A triangle's geometry with `prim` as its primitive and `stride` as its positions' accessor stride.
    fn one_geometry(prim: &str, stride: &str) -> String {
        format!(
            r##"<COLLADA><library_geometries><geometry id="g"><mesh>
<source id="p"><float_array id="pa" count="9">0 0 0 1 0 0 0 1 0</float_array>
<technique_common><accessor source="#pa" count="3" stride="{stride}"/></technique_common></source>
<vertices id="v"><input semantic="POSITION" source="#p"/></vertices>
{prim}</mesh></geometry></library_geometries></COLLADA>"##
        )
    }

    #[test]
    fn a_dae_offset_or_vcount_too_large_is_refused() {
        let huge = usize::MAX;
        // an offset at the largest number: a corner's indices would not fit a number
        let prim = format!(r##"<triangles count="1"><input semantic="VERTEX" source="#v" offset="{huge}"/><p>0 1 2</p></triangles>"##);
        let Err(IoError::Parse(e)) = Dae.import(one_geometry(&prim, "3").as_bytes()) else { panic!("refused") };
        assert!(e.contains("offset"), "{e}");
        // an offset so large a triangle's indices would not fit
        let prim =
            format!(r##"<triangles count="1"><input semantic="VERTEX" source="#v" offset="{}"/><p>0 1 2</p></triangles>"##, huge / 2);
        let Err(IoError::Parse(e)) = Dae.import(one_geometry(&prim, "3").as_bytes()) else { panic!("refused") };
        assert!(e.contains("offset"), "{e}");
        // a vcount far past the indices given
        let prim = format!(
            r##"<polylist count="1"><input semantic="VERTEX" source="#v" offset="0"/><vcount>{huge}</vcount><p>0 1 2</p></polylist>"##
        );
        let Err(IoError::Parse(e)) = Dae.import(one_geometry(&prim, "3").as_bytes()) else { panic!("refused") };
        assert!(e.contains("vcount"), "{e}");
        // an index or a stride so large their product does not fit: that corner is not there, so no face is
        let prim = format!(r##"<triangles count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 1 {huge}</p></triangles>"##);
        assert!(Dae.import(one_geometry(&prim, "3").as_bytes()).is_err());
        let prim = r##"<triangles count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 1 2</p></triangles>"##;
        assert!(Dae.import(one_geometry(prim, &huge.to_string()).as_bytes()).is_err());
        // and the same file with sane numbers reads
        assert_eq!(Dae.import(one_geometry(prim, "3").as_bytes()).unwrap().faces.len(), 1);
    }

    /// Nodes N0 .. N(n - 1), each placing the next twice, the last the triangle; the visual scene places N0.
    fn nodes_of_copies_inside_copies(n: usize) -> String {
        let mut nodes = String::new();
        for k in 0..n {
            let _ = write!(nodes, r##"<node id="N{k}">"##);
            if k + 1 == n {
                nodes.push_str(r##"<instance_geometry url="#g"/>"##);
            } else {
                let _ = write!(nodes, r##"<instance_node url="#N{0}"/><instance_node url="#N{0}"/>"##, k + 1);
            }
            nodes.push_str("</node>");
        }
        format!(
            r##"<COLLADA><asset><up_axis>Z_UP</up_axis></asset><library_geometries><geometry id="g"><mesh>
<source id="p"><float_array id="pa" count="9">0 0 0 1 0 0 0 1 0</float_array>
<technique_common><accessor source="#pa" count="3" stride="3"/></technique_common></source>
<vertices id="v"><input semantic="POSITION" source="#p"/></vertices>
<triangles count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 1 2</p></triangles></mesh></geometry></library_geometries>
<library_nodes>{nodes}</library_nodes>
<library_visual_scenes><visual_scene id="s"><node id="top"><instance_node url="#N0"/></node></visual_scene></library_visual_scenes>
<scene><instance_visual_scene url="#s"/></scene></COLLADA>"##
        )
    }

    #[test]
    fn dae_nodes_of_copies_inside_copies_are_refused_within_the_copy_budget() {
        assert_eq!(Dae.import(nodes_of_copies_inside_copies(8).as_bytes()).unwrap().faces.len(), 128);
        // 40 levels of two copies each: 2^39 triangles once placed
        let Err(IoError::Parse(e)) = Dae.import(nodes_of_copies_inside_copies(40).as_bytes()) else { panic!("refused") };
        assert!(e.contains("copies"), "{e}");
    }

    /// A one-triangle file: the asset header, extra library text, and the scene body, around geometry "g" (0 0 0, 1 0 0, 0 1 0
    /// as given) whose primitive names material symbol `mat`.
    fn file(asset: &str, libs: &str, scene: &str) -> String {
        format!(
            r##"<COLLADA><asset>{asset}</asset>{libs}<library_geometries><geometry id="g"><mesh>
<source id="p"><float_array id="pa" count="9">0 0 0 1 0 0 0 1 0</float_array>
<technique_common><accessor source="#pa" count="3" stride="3"/></technique_common></source>
<vertices id="v"><input semantic="POSITION" source="#p"/></vertices>
<triangles material="mat" count="1"><input semantic="VERTEX" source="#v" offset="0"/><p>0 1 2</p></triangles>
</mesh></geometry></library_geometries>
<library_visual_scenes><visual_scene id="s">{scene}</visual_scene></library_visual_scenes>
<scene><instance_visual_scene url="#s"/></scene></COLLADA>"##
        )
    }

    fn close(a: [f64; 3], b: [f64; 3]) {
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-9), "{a:?} != {b:?}");
    }

    const Z_UP: &str = "<up_axis>Z_UP</up_axis>";

    #[test]
    fn matrix_node_places_the_geometry() {
        // row-major: moves by (5, 6, 7)
        let src = file(Z_UP, "", r##"<node><matrix>1 0 0 5 0 1 0 6 0 0 1 7 0 0 0 1</matrix><instance_geometry url="#g"/></node>"##);
        let m = Dae.import(src.as_bytes()).unwrap();
        close(m.positions[0], [5.0, 6.0, 7.0]);
        close(m.positions[1], [6.0, 6.0, 7.0]);
    }

    #[test]
    fn translate_rotate_scale_apply_in_the_order_written() {
        // translate after scale after rotate (written order), points move: T * R * S * p
        let src = file(
            Z_UP,
            "",
            r##"<node><translate>10 0 0</translate><rotate>0 0 1 90</rotate><scale>2 2 2</scale><instance_geometry url="#g"/></node>"##,
        );
        let m = Dae.import(src.as_bytes()).unwrap();
        // (1,0,0) -> scale (2,0,0) -> rotate 90 about Z (0,2,0) -> translate (10,2,0)
        close(m.positions[1], [10.0, 2.0, 0.0]);
        close(m.positions[2], [8.0, 0.0, 0.0]);
    }

    #[test]
    fn nested_nodes_and_instance_node_compose() {
        let libs = r##"<library_nodes><node id="part"><translate>0 0 1</translate><instance_geometry url="#g"/></node></library_nodes>"##;
        let src = file(
            Z_UP,
            libs,
            r##"<node><translate>3 0 0</translate><node><translate>0 4 0</translate><instance_node url="#part"/></node></node>"##,
        );
        let m = Dae.import(src.as_bytes()).unwrap();
        close(m.positions[0], [3.0, 4.0, 1.0]);
    }

    #[test]
    fn two_instances_make_two_copies_and_a_mirror_keeps_faces_outward() {
        let src = file(
            Z_UP,
            "",
            r##"<node><instance_geometry url="#g"/></node><node><scale>-1 1 1</scale><instance_geometry url="#g"/></node>"##,
        );
        let m = Dae.import(src.as_bytes()).unwrap();
        assert_eq!(m.faces, vec![vec![0, 1, 2], vec![5, 4, 3]]);
        close(m.positions[4], [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_node_that_instances_itself_is_refused() {
        let libs = r##"<library_nodes><node id="loop"><instance_node url="#loop"/></node></library_nodes>"##;
        let src = file(Z_UP, libs, r##"<node><instance_node url="#loop"/><instance_geometry url="#g"/></node>"##);
        assert!(Dae.import(src.as_bytes()).is_err());
    }

    fn materials(diffuse: &str) -> String {
        format!(
            r##"<library_effects><effect id="fx"><profile_COMMON><technique sid="common"><phong>
<diffuse>{diffuse}</diffuse></phong></technique></profile_COMMON></effect></library_effects>
<library_materials><material id="red-mat"><instance_effect url="#fx"/></material></library_materials>"##
        )
    }

    const BOUND: &str = r##"<node><instance_geometry url="#g"><bind_material><technique_common>
<instance_material symbol="mat" target="#red-mat"/></technique_common></bind_material></instance_geometry></node>"##;

    #[test]
    fn faces_take_their_materials_diffuse_colour() {
        let src = file(Z_UP, &materials("<color>1 0 0.5 1</color>"), BOUND);
        let m = Dae.import(src.as_bytes()).unwrap();
        assert_eq!(m.color_of(0), Some(Paint::from([255, 0, 128])));
    }

    #[test]
    fn a_texture_only_diffuse_or_no_binding_leaves_the_face_unpainted() {
        let textured = file(Z_UP, &materials(r##"<texture texture="img" texcoord="uv"/>"##), BOUND);
        assert_eq!(Dae.import(textured.as_bytes()).unwrap().color_of(0), None);
        let unbound = file(Z_UP, &materials("<color>1 0 0 1</color>"), r##"<node><instance_geometry url="#g"/></node>"##);
        assert_eq!(Dae.import(unbound.as_bytes()).unwrap().color_of(0), None);
    }

    #[test]
    fn a_file_with_no_scene_still_paints_the_faces_by_their_bindings() {
        // the visual scene is empty; the binding sits in a library node that nothing places
        let libs = format!(
            "{}<library_nodes>{}</library_nodes>",
            materials("<color>1 0 0.5 1</color>"),
            BOUND.replace("<node>", "<node id=\"n\">")
        );
        let m = Dae.import(file(Z_UP, &libs, "").as_bytes()).unwrap();
        assert_eq!(m.faces.len(), 1);
        assert_eq!(m.color_of(0), Some(Paint::from([255, 0, 128])));
        // no binding anywhere: the symbol that is a material's own id still paints, otherwise the face stays bare
        let bare = Dae.import(file(Z_UP, &materials("<color>1 0 0 1</color>"), "").as_bytes()).unwrap();
        assert_eq!(bare.color_of(0), None);
        let own = file(Z_UP, &materials("<color>0 1 0 1</color>"), "")
            .replace("symbol", "sym")
            .replace(r#"material="mat""#, r#"material="red-mat""#);
        assert_eq!(Dae.import(own.as_bytes()).unwrap().color_of(0), Some(Paint::from([0, 255, 0])));
    }

    #[test]
    fn unit_meter_scales_to_metres() {
        let src = file(
            r#"<unit name="inch" meter="0.0254"/><up_axis>Z_UP</up_axis>"#,
            "",
            r##"<node><translate>10 0 0</translate><instance_geometry url="#g"/></node>"##,
        );
        let m = Dae.import(src.as_bytes()).unwrap();
        close(m.positions[0], [0.254, 0.0, 0.0]);
        close(m.positions[1], [0.2794, 0.0, 0.0]);
        // a unit that is not a positive number counts as metres
        let bad = file(r#"<unit meter="0"/><up_axis>Z_UP</up_axis>"#, "", r##"<node><instance_geometry url="#g"/></node>"##);
        close(Dae.import(bad.as_bytes()).unwrap().positions[1], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn y_up_is_turned_to_z_up() {
        // a Y-up model standing on y = 0 with its height along +Y comes out standing along +Z
        let src = file("<up_axis>Y_UP</up_axis>", "", r##"<node><translate>0 2 0</translate><instance_geometry url="#g"/></node>"##);
        let m = Dae.import(src.as_bytes()).unwrap();
        close(m.positions[0], [0.0, 0.0, 2.0]);
        // the triangle's own +Y corner (0,1,0) is up; its (0,1,0) -> z 3
        close(m.positions[2], [0.0, 0.0, 3.0]);
        // no up_axis element: COLLADA's default is Y_UP
        let none = file("", "", r##"<node><translate>0 2 0</translate><instance_geometry url="#g"/></node>"##);
        close(Dae.import(none.as_bytes()).unwrap().positions[0], [0.0, 0.0, 2.0]);
    }

    #[test]
    fn x_up_is_turned_to_z_up() {
        let src = file("<up_axis>X_UP</up_axis>", "", r##"<node><translate>2 0 0</translate><instance_geometry url="#g"/></node>"##);
        let m = Dae.import(src.as_bytes()).unwrap();
        close(m.positions[0], [0.0, 0.0, 2.0]);
        close(m.positions[1], [0.0, 0.0, 3.0]);
        close(m.positions[2], [0.0, 1.0, 2.0]);
    }

    #[test]
    fn z_up_stays() {
        let src = file(Z_UP, "", r##"<node><translate>0 2 0</translate><instance_geometry url="#g"/></node>"##);
        close(Dae.import(src.as_bytes()).unwrap().positions[0], [0.0, 2.0, 0.0]);
    }

    #[test]
    fn export_then_import_keeps_the_model_where_it_was() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 0.0, 3.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        let back = Dae.import(&Dae.export(&m).unwrap()).unwrap();
        assert_eq!(back.positions, m.positions);
    }

    fn positions(src: &str) -> Vec<[f64; 3]> {
        Dae.import(src.as_bytes()).unwrap().positions
    }

    #[test]
    fn a_lookat_places_the_node_at_its_eye_looking_at_its_interest_point() {
        // the eye at (5, 0, 0) looking along +X with Z up: the node's -Z points along +X, its +Y up and its +X to -Y
        let src = file(Z_UP, "", r##"<node><lookat>5 0 0 6 0 0 0 0 1</lookat><instance_geometry url="#g"/></node>"##);
        let p = positions(&src);
        close(p[0], [5.0, 0.0, 0.0]);
        close(p[1], [5.0, -1.0, 0.0]);
        close(p[2], [5.0, 0.0, 1.0]);
        // looking down -Z with Y up does not turn it at all
        let src = file(Z_UP, "", r##"<node><lookat>1 2 3 1 2 -7 0 4 0</lookat><instance_geometry url="#g"/></node>"##);
        let p = positions(&src);
        close(p[1], [2.0, 2.0, 3.0]);
        close(p[2], [1.0, 3.0, 3.0]);
        assert!(read(src.as_bytes(), None).unwrap().notes.is_empty());
    }

    #[test]
    fn a_lookat_that_points_nowhere_moves_to_its_eye_and_is_named() {
        for lookat in ["1 2 3 1 2 3 0 0 1", "1 2 3 1 2 4 0 0 5"] {
            let src = file(Z_UP, "", &format!(r##"<node><lookat>{lookat}</lookat><instance_geometry url="#g"/></node>"##));
            let r = read(src.as_bytes(), None).unwrap();
            close(r.mesh.positions[0], [1.0, 2.0, 3.0]);
            close(r.mesh.positions[1], [2.0, 2.0, 3.0]);
            assert_eq!(r.notes, ["1 lookat that points nowhere, placed at its eye without turning"], "{lookat}");
        }
    }

    #[test]
    fn a_lookat_or_skew_that_cannot_be_followed_is_named_once_however_often_it_is_placed() {
        // one library node with a bad lookat and a bad skew, placed twice
        let libs = r##"<library_nodes><node id="part"><lookat>1 2 3 1 2 3 0 0 1</lookat><skew>30 1 0 0 2 0 0</skew>
<instance_geometry url="#g"/></node></library_nodes>"##;
        let twice = r##"<node><instance_node url="#part"/></node><node><instance_node url="#part"/></node>"##;
        let r = read(file(Z_UP, libs, twice).as_bytes(), None).unwrap();
        assert_eq!(r.mesh.faces.len(), 2);
        let skew =
            "1 skew that cannot be made (an axis of no length, the axes along one line, or an angle past the translation axis), left out";
        assert_eq!(r.notes, ["1 lookat that points nowhere, placed at its eye without turning", skew]);
        // two of them are two
        let both = r##"<node><lookat>1 2 3 1 2 3 0 0 1</lookat><node><lookat>0 0 0 0 0 0 0 1 0</lookat>
<instance_geometry url="#g"/></node></node>"##;
        let r = read(file(Z_UP, "", both).as_bytes(), None).unwrap();
        assert_eq!(r.notes, ["2 lookats that point nowhere, placed at their eyes without turning"]);
    }

    #[test]
    fn a_skew_slides_points_along_its_translation_axis() {
        // 45 degrees, Y turning towards X: (0, 1, 0) slides to (1, 1, 0); what lies on X or off the plane stays
        let src = file(Z_UP, "", r##"<node><skew>45 0 1 0 1 0 0</skew><instance_geometry url="#g"/></node>"##);
        let p = positions(&src);
        close(p[1], [1.0, 0.0, 0.0]);
        close(p[2], [1.0, 1.0, 0.0]);
        // axes not at a right angle: (1, 1, 0) is 45 degrees from X; turned 45 degrees away it lies along Y, so x' = x - y
        let src = file(Z_UP, "", r##"<node><skew>-45 1 1 0 2 0 0</skew><instance_geometry url="#g"/></node>"##);
        let p = positions(&src);
        close(p[1], [1.0, 0.0, 0.0]);
        close(p[2], [-1.0, 1.0, 0.0]);
        // in the order written with the other transforms: moved after it is skewed
        let src = file(Z_UP, "", r##"<node><translate>0 0 4</translate><skew>45 0 1 0 1 0 0</skew><instance_geometry url="#g"/></node>"##);
        close(positions(&src)[2], [1.0, 1.0, 4.0]);
    }

    #[test]
    fn a_skew_that_cannot_be_made_is_left_out_and_named() {
        // an angle past the translation axis (it is 45 degrees away), the axes along one line, an axis of no length
        let scene = r##"<node><skew>50 1 1 0 1 0 0</skew><skew>30 1 0 0 2 0 0</skew><skew>30 0 1 0 0 0 0</skew>
<instance_geometry url="#g"/></node>"##;
        let r = read(file(Z_UP, "", scene).as_bytes(), None).unwrap();
        close(r.mesh.positions[2], [0.0, 1.0, 0.0]);
        assert_eq!(
            r.notes,
            ["3 skews that cannot be made (an axis of no length, the axes along one line, or an angle past the translation axis), left out"]
        );
    }

    /// A controller library around `body`, and a material for its bindings.
    fn controllers(body: &str) -> String {
        format!("{}<library_controllers>{body}</library_controllers>", materials("<color>1 0 0.5 1</color>"))
    }

    const SKIN: &str = r##"<controller id="skin"><skin source="#g"><bind_shape_matrix>1 0 0 0 0 1 0 0 0 0 1 10 0 0 0 1</bind_shape_matrix>
<source id="joints"><Name_array id="ja" count="1">bone</Name_array></source><joints><input semantic="JOINT" source="#joints"/></joints>
</skin></controller>"##;

    /// A node moved by `at` showing controller `url`, its material bound.
    fn controlled(at: &str, url: &str) -> String {
        format!(
            r##"<node><translate>{at}</translate><instance_controller url="#{url}"><skeleton>#bone</skeleton>
<bind_material><technique_common>
<instance_material symbol="mat" target="#red-mat"/></technique_common></bind_material></instance_controller></node>"##
        )
    }

    #[test]
    fn a_skin_shows_its_mesh_in_the_pose_it_was_bound_in() {
        // the bind shape matrix lifts it 10; the node's own move is not the skin's (its joints place it)
        let r = read(file(Z_UP, &controllers(SKIN), &controlled("100 0 0", "skin")).as_bytes(), None).unwrap();
        close(r.mesh.positions[0], [0.0, 0.0, 10.0]);
        close(r.mesh.positions[2], [0.0, 1.0, 10.0]);
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 128])), "the instance_controller's binding paints it");
        assert_eq!(r.skipped, ["1 skin (joints and weights; the mesh is read in the pose it was bound in)"]);
        // the file's up axis still turns it: Y up, so the lift along the file's Z comes out along -Y
        let y_up = read(file("<up_axis>Y_UP</up_axis>", &controllers(SKIN), &controlled("100 0 0", "skin")).as_bytes(), None).unwrap();
        close(y_up.mesh.positions[0], [0.0, -10.0, 0.0]);
    }

    #[test]
    fn a_morph_shows_its_base_mesh_through_its_node() {
        let morph = r##"<controller id="morph"><morph source="#g" method="NORMALIZED"><targets/></morph></controller>"##;
        let r = read(file(Z_UP, &controllers(morph), &controlled("0 5 0", "morph")).as_bytes(), None).unwrap();
        close(r.mesh.positions[0], [0.0, 5.0, 0.0]);
        close(r.mesh.positions[2], [0.0, 6.0, 0.0]);
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 128])));
        assert_eq!(r.skipped, ["1 morph (blend targets; the base mesh is read)"]);
        // a skin of a morph: the bind shape matrix on the morph's base mesh, both named
        let both = format!("{}{morph}", SKIN.replace(r##"source="#g""##, r##"source="#morph""##));
        let r = read(file(Z_UP, &controllers(&both), &controlled("0 5 0", "skin")).as_bytes(), None).unwrap();
        close(r.mesh.positions[2], [0.0, 1.0, 10.0]);
        assert_eq!(
            r.skipped,
            ["1 skin (joints and weights; the mesh is read in the pose it was bound in)", "1 morph (blend targets; the base mesh is read)"]
        );
    }

    #[test]
    fn a_controller_that_leads_to_no_mesh_is_named() {
        // one that shows itself, round and round, and one whose mesh is missing; a plain geometry beside them still reads
        let lost =
            r##"<controller id="loop"><skin source="#loop"/></controller><controller id="gone"><morph source="#nothing"/></controller>"##;
        let scene =
            format!(r##"{}{}<node><instance_geometry url="#g"/></node>"##, controlled("0 0 0", "loop"), controlled("0 0 0", "gone"));
        let r = read(file(Z_UP, &controllers(lost), &scene).as_bytes(), None).unwrap();
        assert_eq!(r.mesh.faces.len(), 1);
        assert_eq!(r.skipped, ["2 instance_controllers whose mesh is not in the file"]);
    }

    #[test]
    fn animations_are_named() {
        let libs = r##"<library_animations><animation id="a"><animation id="a1"/></animation><animation id="b"/></library_animations>"##;
        let r = read(file(Z_UP, libs, r##"<node><instance_geometry url="#g"/></node>"##).as_bytes(), None).unwrap();
        assert_eq!(r.skipped, ["2 animations (the model is read as it stands)"]);
    }

    /// An effect whose diffuse is a texture: `params` the effect's newparams, `sampler` what the texture names, the image
    /// `img` read from `init_from`.
    fn textured(params: &str, sampler: &str, init_from: &str) -> String {
        format!(
            r##"<library_images><image id="img"><init_from>{init_from}</init_from></image></library_images>
<library_effects><effect id="fx"><profile_COMMON>{params}<technique sid="common"><lambert>
<diffuse><texture texture="{sampler}" texcoord="uv"/></diffuse></lambert></technique></profile_COMMON></effect></library_effects>
<library_materials><material id="red-mat"><instance_effect url="#fx"/></material></library_materials>"##
        )
    }

    /// COLLADA 1.4's way to a texture's image: a sampler whose source is a surface whose init_from names it.
    const SAMPLER_14: &str = r##"<newparam sid="surf"><surface type="2D"><init_from>img</init_from></surface></newparam>
<newparam sid="samp"><sampler2D><source>surf</source></sampler2D></newparam>"##;

    /// A folder of its own for one test, with a 3 x 1 image in `tex/`: red, blue and a green that is wholly transparent.
    fn image_folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("daedalus-dae-{test}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tex")).unwrap();
        let pixels = vec![255, 0, 0, 255, 0, 0, 255, 255, 0, 255, 0, 0];
        image::RgbaImage::from_raw(3, 1, pixels).unwrap().save(dir.join("tex/brick red.png")).unwrap();
        dir
    }

    #[test]
    fn a_textured_material_shows_its_images_average_colour() {
        let dir = image_folder("average");
        let purple = Some(Paint::from([128, 0, 128]));
        for libs in [
            textured(SAMPLER_14, "samp", "tex/brick%20red.png"),
            // COLLADA 1.5: the sampler names the image, whose file is in a <ref>
            textured(
                r##"<newparam sid="samp"><sampler2D><instance_image url="#img"/></sampler2D></newparam>"##,
                "samp",
                "<ref>./tex/brick red.png</ref>",
            ),
            // the texture naming the image itself, a Windows path
            textured("", "img", r"tex\brick red.png"),
        ] {
            let r = read(file(Z_UP, &libs, BOUND).as_bytes(), Some(&dir)).unwrap();
            assert_eq!(r.mesh.color_of(0), purple, "{libs}");
            assert_eq!(r.skipped, ["1 material's image texture (faces show each image's average colour)"]);
        }
        // opened through its path, the file's own folder is where the image is looked for
        let path = dir.join("m.dae");
        std::fs::write(&path, file(Z_UP, &textured(SAMPLER_14, "samp", "tex/brick%20red.png"), BOUND)).unwrap();
        assert_eq!(crate::import_mesh(&path).unwrap().color_of(0), purple);
        let opened = crate::open_scene_read(&path, crate::UpAxis::File).unwrap();
        assert_eq!(opened.scene.root.mesh.color_of(0), purple);
        assert_eq!(opened.skipped, ["1 material's image texture (faces show each image's average colour)"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_texture_in_a_slot_other_than_diffuse_is_named() {
        // a diffuse colour beside specular, transparent and (in an exporter's own technique) bump textures
        let libs = r##"<library_images><image id="img"><init_from>tex/a.png</init_from></image></library_images>
<library_effects><effect id="fx"><profile_COMMON><technique sid="common"><phong><diffuse><color>1 0 0 1</color></diffuse>
<specular><texture texture="img" texcoord="uv"/></specular><transparent><texture texture="img" texcoord="uv"/></transparent>
</phong><extra><technique profile="FCOLLADA"><bump><texture texture="img" texcoord="uv"/></bump></technique></extra>
</technique></profile_COMMON></effect></library_effects>
<library_materials><material id="red-mat"><instance_effect url="#fx"/></material></library_materials>"##;
        let r = read(file(Z_UP, libs, BOUND).as_bytes(), None).unwrap();
        assert_eq!(r.mesh.color_of(0), Some(Paint::from([255, 0, 0])));
        assert_eq!(r.skipped, ["3 material textures other than diffuse (bump, specular, transparent)"]);
        // beside a diffuse texture, each is named
        let libs = textured(SAMPLER_14, "samp", "tex/a.png")
            .replace("</diffuse>", r##"</diffuse><specular><texture texture="samp" texcoord="uv"/></specular>"##);
        let r = read(file(Z_UP, &libs, BOUND).as_bytes(), None).unwrap();
        assert_eq!(
            r.skipped,
            [
                "1 material's image texture not found beside the file or not readable (faces left unpainted)",
                "1 material texture other than diffuse (specular)"
            ]
        );
    }

    #[test]
    fn a_texture_image_that_is_missing_or_outside_the_files_folder_is_not_read_and_named() {
        let dir = image_folder("outside");
        let inner = dir.join("tex");
        let absolute = dir.join("tex/brick red.png").to_string_lossy().replace(' ', "%20");
        let unread = ["1 material's image texture not found beside the file or not readable (faces left unpainted)"];
        for (folder, uri) in [
            (&dir, "tex/missing.png".to_string()),
            // the image is there, but above the file's folder, or named by an absolute path or a URI
            (&inner, "../tex/brick%20red.png".to_string()),
            (&inner, absolute.clone()),
            (&inner, format!("file://{absolute}")),
            // not an image at all
            (&dir, "tex".to_string()),
        ] {
            let r = read(file(Z_UP, &textured(SAMPLER_14, "samp", &uri), BOUND).as_bytes(), Some(folder)).unwrap();
            assert_eq!(r.mesh.color_of(0), None, "{uri}");
            assert_eq!(r.skipped, unread, "{uri}");
        }
        // a link beside the file to an image outside its folder is not followed
        #[cfg(unix)]
        {
            let sub = inner.join("sub");
            std::fs::create_dir_all(&sub).unwrap();
            std::os::unix::fs::symlink(inner.join("brick red.png"), sub.join("link.png")).unwrap();
            let r = read(file(Z_UP, &textured(SAMPLER_14, "samp", "link.png"), BOUND).as_bytes(), Some(&sub)).unwrap();
            assert_eq!(r.mesh.color_of(0), None);
            let r = read(file(Z_UP, &textured(SAMPLER_14, "samp", "tex/sub/link.png"), BOUND).as_bytes(), Some(&dir)).unwrap();
            assert_eq!(r.mesh.color_of(0), Some(Paint::from([128, 0, 128])), "a link that stays inside is");
        }
        // with no folder (the importer given the bytes alone) no image is read
        let r = read(file(Z_UP, &textured(SAMPLER_14, "samp", "tex/brick%20red.png"), BOUND).as_bytes(), None).unwrap();
        assert_eq!(r.mesh.color_of(0), None);
        assert_eq!(r.skipped, unread);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_image_path_stays_inside_the_files_folder() {
        let dir = Path::new("models");
        assert_eq!(image_path(dir, "a%20b/c.png"), Some(dir.join("a b/c.png")));
        assert_eq!(image_path(dir, r".\c.png"), Some(dir.join("./c.png")));
        for outside in ["../c.png", "a/../../c.png", "/c.png", "C:/c.png", "file:///c.png", "", "%zz.png"] {
            assert_eq!(image_path(dir, outside), None, "{outside}");
        }
    }
}
