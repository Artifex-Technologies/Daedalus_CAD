//! File format import/export for Daedalus CAD.
//!
//! Each format implements [`MeshImporter`] and/or [`MeshExporter`]. `.ddls` (native.rs; `.daedalus` before it) is Daedalus's
//! own; STEP (step.rs) holds a whole model too, groups and components as an assembly. formats.rs says where Save writes and
//! what each format leaves out. Scans: a PLY file with faces opens as a mesh (ply.rs); its points, and those of an XYZ or PTS
//! file (xyz.rs), are read as a point cloud by [`read_point_cloud`]. Formats with
//! licensing or SDK constraints (DWG, SKP, FBX) belong in their own optional
//! modules or crates so they can be feature-gated.

use daedalus_core::Mesh;
use std::fmt;
use std::path::Path;

pub mod dae;
pub mod dxf;
pub mod dxf2d;
#[cfg(feature = "fbx")]
pub mod fbx;
pub mod formats;
pub mod gltf;
pub mod image_io;
pub mod native;
pub mod obj;
pub mod ply;
mod save;
pub mod skp;
pub mod step;
pub mod stl;
pub mod threemf;
mod weld;
pub mod xyz;

pub use save::write_file;

#[derive(Debug)]
pub enum IoError {
    Io(std::io::Error),
    Parse(String),
    Unsupported(String),
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IoError::Io(e) => f.write_str(&io_reason(e)),
            IoError::Parse(s) | IoError::Unsupported(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for IoError {}

/// Why reading or writing a file failed, as the end of a message ("Couldn't open it: ..."); the system's own words when it is
/// none of the usual reasons.
pub fn io_reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => "the file or folder isn't there".into(),
        ErrorKind::PermissionDenied => "you don't have permission".into(),
        ErrorKind::StorageFull => "the disk is full".into(),
        ErrorKind::ReadOnlyFilesystem => "the disk is read-only".into(),
        ErrorKind::IsADirectory => "it's a folder".into(),
        ErrorKind::InvalidData => "it isn't a text file".into(),
        _ => {
            let text = e.to_string();
            text.split(" (os error").next().unwrap_or(&text).to_string()
        }
    }
}

impl From<std::io::Error> for IoError {
    fn from(e: std::io::Error) -> Self {
        IoError::Io(e)
    }
}

pub trait MeshImporter {
    /// Lowercase file extensions without the dot.
    fn extensions(&self) -> &'static [&'static str];
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError>;
}

pub trait MeshExporter {
    fn extensions(&self) -> &'static [&'static str];
    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError>;
}

fn extension(path: &Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_lowercase())
}

/// A model read from a file: refused when a number in it is not finite (NaN or an infinity), which no part of Daedalus can
/// draw, measure or save.
pub fn finite_read(scene: &daedalus_core::scene::Scene) -> Result<(), IoError> {
    if scene.is_finite() {
        Ok(())
    } else {
        Err(IoError::Parse("a position in the file isn't a valid number".into()))
    }
}

/// A model about to be written: refused when a number in it is not finite, so no file is written that cannot be read again.
pub fn finite_write(scene: &daedalus_core::scene::Scene) -> Result<(), IoError> {
    if scene.is_finite() {
        Ok(())
    } else {
        Err(IoError::Unsupported("a position in the model isn't a valid number".into()))
    }
}

fn finite_mesh(mesh: Mesh) -> Result<Mesh, IoError> {
    if mesh.positions.iter().flatten().all(|v| v.is_finite()) {
        Ok(mesh)
    } else {
        Err(IoError::Parse("a position in the file isn't a valid number".into()))
    }
}

/// Imports a mesh, choosing the importer from the file extension.
pub fn import_mesh(path: &Path) -> Result<Mesh, IoError> {
    let ext = extension(path).ok_or_else(|| IoError::Unsupported("the file name has no extension".into()))?;
    if ext == "dskp" {
        return finite_mesh(skp::read(&std::fs::read(path)?)?.flatten());
    }
    if ext == "dae" {
        // its texture images are looked for beside it
        return finite_mesh(dae::read(&std::fs::read(path)?, path.parent())?.mesh);
    }
    #[cfg(feature = "fbx")]
    if ext == "fbx" {
        // the texture images it does not hold itself are looked for beside it
        return finite_mesh(fbx::read(&std::fs::read(path)?, path.parent())?.mesh);
    }
    let importers: [&dyn MeshImporter; 6] = [&native::Native, &stl::Stl, &obj::Obj, &dxf::Dxf, &step::Step, &ply::Ply];
    let importer = importers
        .iter()
        .find(|i| i.extensions().contains(&ext.as_str()))
        .ok_or_else(|| IoError::Unsupported(format!(".{ext} files aren't supported")))?;
    finite_mesh(importer.import(&std::fs::read(path)?)?)
}

/// Reads a scan as a point cloud, choosing the reader from the file extension: every vertex of a PLY file (with its colour
/// and normal; its faces are left out), or the points of an XYZ or PTS file.
pub fn read_point_cloud(path: &Path) -> Result<daedalus_core::scan::PointCloud, IoError> {
    match extension(path).as_deref() {
        Some("ply") => ply::read_points(&std::fs::read(path)?),
        Some("xyz" | "pts") => xyz::read_points(&std::fs::read(path)?),
        Some(e) => Err(IoError::Unsupported(format!(".{e} files aren't supported as point clouds"))),
        None => Err(IoError::Unsupported("the file name has no extension".into())),
    }
}

/// Opens a model: a `.ddls` or `.daedalus` file whole (groups, components, notes), a STEP file whole (its assembly as groups
/// and components; refused, naming them, if it has faces Daedalus cannot read yet: `step::read` reads the rest), any other
/// format as its geometry.
pub fn open_scene(path: &Path) -> Result<daedalus_core::scene::Scene, IoError> {
    open_scene_units(path).map(|(s, _)| s)
}

/// [`open_scene`], and the units the file says its lengths are shown in (a `.ddls` file of version 7 or later, or a DXF file's
/// `$INSUNITS`; STEP's units come with `step::read`).
pub fn open_scene_units(path: &Path) -> Result<(daedalus_core::scene::Scene, Option<daedalus_core::units::Units>), IoError> {
    open_scene_units_up(path, UpAxis::Z)
}

/// Which way is up in a file that does not say (OBJ, STL; FBX names its own). Daedalus is Z-up; a model made Y-up (most game
/// and animation tools) lies on its back until it is turned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpAxis {
    /// What the file says when it says (FBX), Z up otherwise: the start.
    #[default]
    File,
    /// Z up whatever the file says (the person's override).
    Z,
    /// Y up, turned to Z up whatever the file says (the person's override).
    Y,
}

impl UpAxis {
    /// Whether this choice means anything for the file's ending: the formats that do not name an up axis themselves. DAE
    /// names its own, STEP, DXF and Daedalus files are Z-up by their nature, and glTF is left as it is.
    pub fn applies_to(path: &Path) -> bool {
        matches!(extension(path).as_deref(), Some("obj" | "stl" | "fbx"))
    }

    /// Turns a model drawn with this axis up into Z-up: (x, y, z) -> (x, -z, y) for Y-up, a rotation (nothing is mirrored);
    /// `File` and `Z` leave it.
    pub fn to_z_up(self, mesh: &mut Mesh) {
        if self == UpAxis::Y {
            for p in &mut mesh.positions {
                *p = [p[0], -p[2], p[1]];
            }
        }
    }

    /// Turns a Z-up model back to this axis up, undoing [`UpAxis::to_z_up`]: (x, y, z) -> (x, z, -y) for Y-up.
    pub fn from_z_up(self, mesh: &mut Mesh) {
        if self == UpAxis::Y {
            for p in &mut mesh.positions {
                *p = [p[0], p[2], -p[1]];
            }
        }
    }
}

/// [`open_scene_units`] for a file whose ending says nothing of its up axis (see [`UpAxis::applies_to`]) drawn with `up` up.
pub fn open_scene_units_up(path: &Path, up: UpAxis) -> Result<(daedalus_core::scene::Scene, Option<daedalus_core::units::Units>), IoError> {
    open_scene_read(path, up).map(|o| (o.scene, o.units))
}

/// A model [`open_scene_read`] opened, and what of its file is not in it.
pub struct Opened {
    pub scene: daedalus_core::scene::Scene,
    /// The units the file says its lengths are shown in (see [`open_scene_units`]).
    pub units: Option<daedalus_core::units::Units>,
    /// What is in the file but not in the model, with how many (DAE, FBX and DXF files say); empty when all was read.
    pub skipped: Vec<String>,
    /// What was passed over or put right on the way.
    pub notes: Vec<String>,
}

impl Opened {
    fn whole(scene: daedalus_core::scene::Scene, units: Option<daedalus_core::units::Units>) -> Opened {
        Opened { scene, units, skipped: Vec::new(), notes: Vec::new() }
    }
}

/// [`open_scene_units_up`], and what the file holds that Daedalus does not read, for the person to be told.
pub fn open_scene_read(path: &Path, up: UpAxis) -> Result<Opened, IoError> {
    let opened = open_any(path, up)?;
    finite_read(&opened.scene)?;
    Ok(opened)
}

fn open_any(path: &Path, up: UpAxis) -> Result<Opened, IoError> {
    use daedalus_core::scene::Scene;
    match extension(path).as_deref() {
        Some("ddls" | "daedalus") => {
            let (scene, units) = native::read_scene_units(&std::fs::read(path)?)?;
            return Ok(Opened::whole(scene, units));
        }
        // a SketchUp model, as skp-convert describes it (skp.rs)
        Some("dskp") => return Ok(Opened::whole(skp::read(&std::fs::read(path)?)?, None)),
        Some("step" | "stp") => return Ok(Opened::whole(step::read_scene(&std::fs::read(path)?)?, None)),
        Some("dxf") => {
            let r = dxf::read(&std::fs::read(path)?)?;
            return Ok(Opened { scene: r.scene, units: r.units, skipped: r.skipped, notes: r.notes });
        }
        Some("dae") => {
            // its texture images are looked for beside it
            let r = dae::read(&std::fs::read(path)?, path.parent())?;
            return Ok(Opened { scene: Scene::from_mesh(r.mesh), units: None, skipped: r.skipped, notes: r.notes });
        }
        #[cfg(feature = "fbx")]
        Some("fbx") => {
            // the texture images it does not hold itself are looked for beside it
            let r = fbx::read(&std::fs::read(path)?, path.parent())?;
            let mut mesh = r.mesh;
            match (up, r.basis) {
                (UpAxis::File, Some(b)) => mesh = fbx::turned(&mesh, &b),
                _ => up.to_z_up(&mut mesh),
            }
            return Ok(Opened { scene: Scene::from_mesh(mesh), units: None, skipped: r.skipped, notes: r.notes });
        }
        _ => {}
    }
    let mut mesh = import_mesh(path)?;
    if UpAxis::applies_to(path) {
        up.to_z_up(&mut mesh);
    }
    Ok(Opened::whole(Scene::from_mesh(mesh), None))
}

/// Saves a model: whole to a `.ddls` (or `.daedalus`) file; to STEP as an assembly with its layers, in millimetres; to DXF with groups and
/// components as blocks (see [`dxf::write_scene`]); to 3MF with each group and component at the top as an object (see
/// [`threemf::write`]); to OBJ, STL, DAE or GLB its geometry with every instance put in place.
/// [`save_scene_with`] takes the units and says what was left out.
pub fn save_scene(scene: &daedalus_core::scene::Scene, path: &Path) -> Result<(), IoError> {
    save_scene_with(scene, path, &SaveOptions::default()).map(|_| ())
}

/// How [`save_scene_with`] saves.
#[derive(Debug, Clone, Copy)]
pub struct SaveOptions {
    /// The units lengths are shown in: a STEP or 3MF file is written in them (feet and inches as inches), a DXF file in them
    /// with its `$INSUNITS` line (feet and inches as feet), a `.ddls` file records them.
    pub units: daedalus_core::units::Units,
    /// Which way is up in an OBJ or STL file written: a model opened Y-up is turned back so the file is as it was.
    pub up: UpAxis,
}

impl Default for SaveOptions {
    fn default() -> Self {
        SaveOptions { units: daedalus_core::units::Units::Millimetres, up: UpAxis::File }
    }
}

/// Saves a model in the format its file's ending names (see [`save_scene`]), and returns what that format could not hold, in
/// plain words, one line each (empty for `.ddls`, and whenever nothing was lost). A format Daedalus does not write (`.skp`)
/// is refused, the file left as it was.
pub fn save_scene_with(scene: &daedalus_core::scene::Scene, path: &Path, opts: &SaveOptions) -> Result<Vec<String>, IoError> {
    use formats::Format;
    finite_write(scene)?;
    // only a .ddls keeps what Hide hides; every other format is written without it (DXF leaves it out itself). DXF and STEP
    // keep what is on a layer that is off, on that layer still off; the others leave it out too
    let shown;
    let scene = match Format::of(path) {
        Some(Format::Native | Format::Dxf) => scene,
        _ if !scene.has_hidden() => scene,
        Some(Format::Step) => {
            shown = without_hide(scene);
            &shown
        }
        _ => {
            shown = scene.without_hidden();
            &shown
        }
    };
    match Format::of(path) {
        Some(Format::Native) => {
            write_file(path, native::write_scene_units(scene, opts.units))?;
            Ok(Vec::new())
        }
        Some(Format::Step) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let written = step::write(scene, &step::WriteOptions { units: opts.units, name })?;
            write_file(path, written.text)?;
            Ok(written.left_out)
        }
        Some(Format::Dxf) => {
            let written = dxf::write_scene(scene, opts.units);
            write_file(path, written.text)?;
            Ok(written.left_out)
        }
        Some(Format::ThreeMf) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            write_file(path, threemf::write(scene, &threemf::WriteOptions { units: opts.units, name })?)?;
            Ok(formats::left_out(Format::ThreeMf, scene))
        }
        Some(f) => {
            let lost = formats::left_out(f, scene);
            let mut mesh = scene.flatten();
            if UpAxis::applies_to(path) {
                opts.up.from_z_up(&mut mesh);
            }
            export_mesh(&mesh, path)?;
            Ok(lost)
        }
        None => Err(IoError::Unsupported(match extension(path) {
            Some(e) => format!("saving as .{e} isn't supported"),
            None => "the file name has no extension".into(),
        })),
    }
}

/// `scene` without what Hide hides: what is on a layer that is off stays, on that layer, still off.
fn without_hide(scene: &daedalus_core::scene::Scene) -> daedalus_core::scene::Scene {
    let mut kept = every_layer_on(scene).without_hidden();
    kept.layers.clone_from(&scene.layers);
    kept.sync_layers();
    kept
}

/// A copy of `scene` with every layer switched on.
pub(crate) fn every_layer_on(scene: &daedalus_core::scene::Scene) -> daedalus_core::scene::Scene {
    let mut on = scene.clone();
    on.layers.iter_mut().for_each(|l| l.visible = true);
    on.sync_layers();
    on
}

/// Exports a mesh, choosing the exporter from the file extension.
pub fn export_mesh(mesh: &Mesh, path: &Path) -> Result<(), IoError> {
    let ext = extension(path).ok_or_else(|| IoError::Unsupported("the file name has no extension".into()))?;
    let exporters: [&dyn MeshExporter; 9] =
        [&native::Native, &stl::Stl, &obj::Obj, &dxf::Dxf, &dae::Dae, &gltf::Gltf, &gltf::GltfText, &step::Step, &threemf::ThreeMf];
    let exporter = exporters
        .iter()
        .find(|e| e.extensions().contains(&ext.as_str()))
        .ok_or_else(|| IoError::Unsupported(format!(".{ext} files aren't supported")))?;
    if !mesh.positions.iter().flatten().all(|v| v.is_finite()) {
        return Err(IoError::Unsupported("a position in the model isn't a valid number".into()));
    }
    write_file(path, exporter.export(mesh)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_plain_ends_of_a_message() {
        use std::io::{Error, ErrorKind};
        let said = |k| IoError::Io(Error::from(k)).to_string();
        assert_eq!(said(ErrorKind::PermissionDenied), "you don't have permission");
        assert_eq!(said(ErrorKind::StorageFull), "the disk is full");
        assert_eq!(said(ErrorKind::IsADirectory), "it's a folder");
        // any other reason is the system's own, without its number
        let other = IoError::Io(Error::from_raw_os_error(5)).to_string();
        assert!(!other.is_empty() && !other.contains("os error"), "{other}");
        assert_eq!(IoError::Parse("the file is empty".into()).to_string(), "the file is empty");
        let missing = std::env::temp_dir().join(format!("daedalus-not-there-{}.stl", std::process::id()));
        assert_eq!(import_mesh(&missing).unwrap_err().to_string(), "the file or folder isn't there");
        assert_eq!(import_mesh(Path::new("plan.dwg")).unwrap_err().to_string(), ".dwg files aren't supported");
    }

    #[test]
    fn y_up_choice_turns_obj_and_stl_but_leaves_z_up_and_other_files_alone() {
        let dir = std::env::temp_dir().join(format!("daedalus-upaxis-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let obj = dir.join("m.obj");
        std::fs::write(&obj, "v 0 0 0\nv 1 0 0\nv 0 2 0\nf 1 2 3\n").unwrap();
        let top = |up| {
            let (s, _) = open_scene_units_up(&obj, up).unwrap();
            s.root.mesh.positions[2]
        };
        assert_eq!(top(UpAxis::Z), [0.0, 2.0, 0.0]);
        assert_eq!(top(UpAxis::File), [0.0, 2.0, 0.0], "an OBJ names no axis: Z up");
        assert_eq!(top(UpAxis::Y), [0.0, 0.0, 2.0]);
        assert!(UpAxis::applies_to(&obj) && UpAxis::applies_to(Path::new("A.STL")));
        assert!(!UpAxis::applies_to(Path::new("a.dae")) && !UpAxis::applies_to(Path::new("a.step")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A triangle in a definition placed twice in one placed twice in one ... `levels` deep: 2^levels triangles once flattened.
    fn copies_inside_copies(levels: usize) -> daedalus_core::scene::Scene {
        use daedalus_core::scene::{Context, Definition, Instance, Scene, Xform};
        let mut leaf = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            leaf.add_vertex(p);
        }
        leaf.add_face(vec![0, 1, 2]);
        let mut s = Scene::default();
        for k in 0..levels {
            let last = k + 1 == levels;
            let instances = if last {
                Vec::new()
            } else {
                [0.0, 2.0]
                    .map(|x| Instance { def: k + 1, xf: Xform::translation([x, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 })
                    .to_vec()
            };
            s.defs.push(Definition {
                name: format!("Level{k}"),
                component: true,
                glue: false,
                cut: false,
                attributes: Vec::new(),
                part: None,
                sections: Vec::new(),
                ctx: Context { mesh: if last { leaf.clone() } else { Mesh::new() }, instances },
            });
        }
        s.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        s
    }

    /// DAE-96: a format written from the flattened model that holds colours (glTF) shows a group's or component's paint on
    /// its faces with no colour, and on those of a copy in it with no paint of its own.
    #[test]
    fn a_group_s_paint_is_on_its_faces_in_a_flattened_format() {
        use daedalus_core::scene::{Context, Definition, Instance, Scene, Xform};
        use daedalus_core::Paint;
        let mut tri = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [2.0, 1.0, 0.0]] {
            tri.add_vertex(p);
        }
        tri.add_face(vec![0, 1, 2]);
        tri.add_face(vec![3, 4, 5]);
        tri.set_color(1, Some(Paint::from([255, 255, 0])));
        let copy = |def: usize, y: f64, paint: Option<[u8; 3]>| Instance {
            def,
            xf: Xform::translation([0.0, y, 0.0]),
            hidden: false,
            layer: 0,
            paint: paint.map(Paint::from),
            id: 0,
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
        let mut s = Scene::default();
        s.defs.push(def("Tile", tri, Vec::new()));
        s.defs.push(def("Row", Mesh::new(), vec![copy(0, 0.0, None)]));
        s.root.instances = vec![copy(0, 0.0, Some([255, 0, 0])), copy(1, 5.0, Some([0, 0, 255]))];
        let dir = std::env::temp_dir().join(format!("daedalus-paint-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gltf = dir.join("m.gltf");
        save_scene_with(&s, &gltf, &SaveOptions::default()).unwrap();
        let text = std::fs::read_to_string(&gltf).unwrap();
        assert!(["#ff0000", "#0000ff", "#ffff00"].iter().all(|c| text.contains(&format!("\"name\":\"{c}\""))), "{text}");
        assert!(!text.contains("\"name\":\"Default\""), "no face is left unpainted: {text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_ddls_file_of_copies_inside_copies_is_refused_within_the_copy_budget() {
        let small = copies_inside_copies(8);
        assert_eq!(native::read_scene(&native::write_scene(&small)).unwrap().flatten().faces.len(), 128);
        let Err(IoError::Parse(e)) = native::read_scene(&native::write_scene(&copies_inside_copies(40))) else {
            panic!("2^40 copies are refused");
        };
        assert!(e.contains("copies"), "{e}");
    }

    #[test]
    fn a_step_file_of_copies_inside_copies_is_refused_within_the_copy_budget() {
        let small = copies_inside_copies(8);
        assert_eq!(step::read_scene(&step::write_scene(&small).unwrap()).unwrap().flatten().faces.len(), 128);
        let Err(IoError::Parse(e)) = step::read(&step::write_scene(&copies_inside_copies(40)).unwrap()) else {
            panic!("2^40 copies are refused");
        };
        assert!(e.contains("copies"), "{e}");
    }

    #[test]
    fn a_y_up_file_saved_in_place_opens_y_up_as_it_was() {
        let dir = std::env::temp_dir().join(format!("daedalus-upsave-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["m.obj", "m.stl"] {
            let path = dir.join(name);
            let tri = Mesh {
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 3.0]],
                faces: vec![vec![0, 1, 2]],
                ..Default::default()
            };
            export_mesh(&tri, &path).unwrap();
            let (opened, _) = open_scene_units_up(&path, UpAxis::Y).unwrap();
            let opts = SaveOptions { up: UpAxis::Y, ..SaveOptions::default() };
            save_scene_with(&opened, &path, &opts).unwrap();
            let (again, _) = open_scene_units_up(&path, UpAxis::Y).unwrap();
            let mut a = again.root.mesh.positions.clone();
            let mut b = opened.root.mesh.positions.clone();
            a.sort_by(|p, q| p.partial_cmp(q).unwrap());
            b.sort_by(|p, q| p.partial_cmp(q).unwrap());
            for (p, q) in a.iter().zip(&b) {
                assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1e-5), "{name}: {p:?} came back as {q:?}");
            }
            assert_eq!(a.len(), b.len(), "{name}");
            // the file itself holds the point as it was written, (0, 2, 3), read with nothing turned
            let (raw, _) = open_scene_units_up(&path, UpAxis::Z).unwrap();
            assert!(raw.root.mesh.positions.iter().any(|p| (p[1] - 2.0).abs() < 1e-5 && (p[2] - 3.0).abs() < 1e-5), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_with_a_number_that_is_not_finite_is_refused() {
        let dir = std::env::temp_dir().join(format!("daedalus-finite-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [
            (
                "m.stl",
                "solid t\nfacet normal 0 0 1\nouter loop\nvertex nan 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n",
            ),
            ("m.obj", "v 0 0 0\nv 1 0 0\nv 0 inf 0\nf 1 2 3\n"),
            ("m.dxf", "0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\nnan\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n0\nENDSEC\n0\nEOF\n"),
        ];
        for (name, text) in files {
            let p = dir.join(name);
            std::fs::write(&p, text).unwrap();
            for up in [UpAxis::File, UpAxis::Y] {
                let e = open_scene_units_up(&p, up).expect_err(name).to_string();
                assert!(e.contains("isn't a valid number"), "{name}: {e}");
            }
            assert!(import_mesh(&p).is_err(), "{name}");
        }
        let e = dxf::read(files[2].1.as_bytes()).err().expect("the DXF reader the viewer calls refuses it").to_string();
        assert!(e.contains("isn't a valid number"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_dxf_saved_keeps_its_units_line_and_its_lengths() {
        use daedalus_core::units::Units;
        let dir = std::env::temp_dir().join(format!("daedalus-dxfunits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.dxf");
        // a drawing in inches: one line 10 inches long
        std::fs::write(&path, "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n1\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n10\n21\n0\n31\n0\n0\nENDSEC\n0\nEOF\n").unwrap();
        let (opened, units) = open_scene_units(&path).unwrap();
        assert_eq!(units, Some(Units::Inches));
        let len = |s: &daedalus_core::scene::Scene| {
            let m = s.flatten();
            let [a, b] = m.lines[0];
            let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
            (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>().sqrt()
        };
        assert!((len(&opened) - 0.254).abs() < 1e-9);
        save_scene_with(&opened, &path, &SaveOptions { units: Units::Inches, ..SaveOptions::default() }).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("$INSUNITS\n70\n1\n"), "the units line is kept");
        assert!(text.contains("\n11\n10\n"), "the lengths are written in inches");
        let (again, units) = open_scene_units(&path).unwrap();
        assert_eq!(units, Some(Units::Inches));
        assert!((len(&again) - 0.254).abs() < 1e-9);
        // feet and inches are written as feet
        save_scene_with(&opened, &path, &SaveOptions { units: Units::FeetInches, ..SaveOptions::default() }).unwrap();
        let (again, units) = open_scene_units(&path).unwrap();
        assert_eq!(units, Some(Units::FeetInches));
        assert!((len(&again) - 0.254).abs() < 1e-9);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scans_open_by_their_ending() {
        let dir = std::env::temp_dir().join(format!("daedalus-scans-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let header = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\n";
        let points = "0 0 0\n1 0 0\n0 1 0\n";
        let files = [
            ("mesh.PLY", format!("{header}element face 1\nproperty list uchar int vertex_indices\nend_header\n{points}3 0 1 2\n")),
            ("points.ply", format!("{header}end_header\n{points}")),
            ("points.xyz", points.to_string()),
            ("points.pts", format!("3\n{}", points.replace('\n', " 0 255 0 0\n"))),
        ];
        for (name, text) in &files {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let cloud = read_point_cloud(&path).unwrap();
            assert_eq!(cloud.positions, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], "{name}");
        }
        assert_eq!(read_point_cloud(&dir.join("points.pts")).unwrap().colours, Some(vec![[255, 0, 0]; 3]));
        // a PLY with faces opens as a model; one of points only, and XYZ and PTS, do not
        let (scene, _) = open_scene_units(&dir.join("mesh.PLY")).unwrap();
        assert_eq!(scene.root.mesh.faces, vec![vec![0, 1, 2]]);
        assert!(open_scene(&dir.join("points.ply")).unwrap_err().to_string().contains("point cloud"));
        assert!(import_mesh(&dir.join("points.xyz")).is_err());
        assert!(read_point_cloud(&dir.join("model.stl")).unwrap_err().to_string().contains("as point clouds"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_with_a_number_that_is_not_finite_is_not_written() {
        let dir = std::env::temp_dir().join(format!("daedalus-finite-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        let scene = daedalus_core::scene::Scene::from_mesh(m.clone());
        for name in ["m.ddls", "m.stl", "m.obj", "m.step", "m.dxf"] {
            let p = dir.join(name);
            assert!(save_scene(&scene, &p).is_err(), "{name}");
            assert!(!p.exists(), "{name}: no file is written that can't be read again");
            assert!(export_mesh(&m, &p).is_err(), "{name}");
        }
        assert!(native::Native.export(&m).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
