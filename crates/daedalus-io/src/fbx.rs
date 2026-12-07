//! Autodesk FBX, meshes only, behind the `fbx` cargo feature (the pure-Rust `fbxcel` crate, MIT or Apache-2.0).
//!
//! Reads the binary FBX of version 7.x: every `Geometry` of type `Mesh` under `Objects`, its `Vertices` and
//! `PolygonVertexIndex` (a polygon's last index is stored negated, `!i`), as polygons. The `UnitScaleFactor` of the global
//! settings (centimetres in one FBX unit by default) scales it to metres. Models and their transforms, materials, skins,
//! animation and the text form of FBX are not read. The file's own up axis (`UpAxis`, `UpAxisSign`, `CoordAxis`,
//! `CoordAxisSign` of the global settings) is read as a [`Basis`] that turns its coordinates to Z-up; [`Fbx`]'s importer
//! leaves the points as the file has them, [`read`] gives both.

use crate::{IoError, MeshImporter};
use daedalus_core::Mesh;
use fbxcel::tree::{any::AnyTree, v7400::NodeHandle};
use std::io::Cursor;

pub struct Fbx;

/// Three unit vectors, the rows of a rotation: a point `p` of the file is `[p.r0, p.r1, p.r2]` in Z-up (x right, y away,
/// z up), each a dot product with a row.
pub type Basis = [[f64; 3]; 3];

/// The value of a `P` property of `Properties70` by name, if it is a number (the fifth attribute; integers too).
fn property(properties: NodeHandle, name: &str) -> Option<f64> {
    let a = properties
        .children_by_name("P")
        .find(|p| p.attributes().first().and_then(|a| a.get_string()) == Some(name))?
        .attributes()
        .get(4)?;
    a.get_f64().or_else(|| a.get_i32().map(f64::from)).or_else(|| a.get_i64().map(|i| i as f64))
}

/// The signed unit vector along FBX axis `axis` (0 X, 1 Y, 2 Z), pointing the way `sign` says (negative or positive).
fn axis(axis: f64, sign: f64) -> Option<[f64; 3]> {
    let i = [0.0, 1.0, 2.0].iter().position(|a| *a == axis)?;
    let mut v = [0.0; 3];
    v[i] = if sign < 0.0 { -1.0 } else { 1.0 };
    Some(v)
}

/// What the global settings say about the axes: x is `CoordAxis` (right), z is `UpAxis`, y completes the right-handed set
/// (for the usual Y-up file, y is the file's -z). None when the file names no up axis, or names two along one line.
fn basis_of(properties: NodeHandle) -> Option<Basis> {
    let up = axis(property(properties, "UpAxis")?, property(properties, "UpAxisSign").unwrap_or(1.0))?;
    let right = axis(property(properties, "CoordAxis").unwrap_or(0.0), property(properties, "CoordAxisSign").unwrap_or(1.0))?;
    if up.iter().zip(&right).any(|(a, b)| a * b != 0.0) {
        return None;
    }
    let front = [up[1] * right[2] - up[2] * right[1], up[2] * right[0] - up[0] * right[2], up[0] * right[1] - up[1] * right[0]];
    Some([right, front, up])
}

impl MeshImporter for Fbx {
    fn extensions(&self) -> &'static [&'static str] {
        &["fbx"]
    }

    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        read(bytes).map(|(mesh, _)| mesh)
    }
}

/// The meshes, in metres and as the file has them, and the basis that turns them to Z-up when the file names its up axis.
pub fn read(bytes: &[u8]) -> Result<(Mesh, Option<Basis>), IoError> {
    let tree = match AnyTree::from_seekable_reader(Cursor::new(bytes)) {
        Ok(AnyTree::V7400(_, tree, _)) => tree,
        Ok(_) => return Err(IoError::Unsupported("FBX before version 7".into())),
        Err(e) => return Err(IoError::Parse(format!("FBX: {e} (only binary FBX is read)"))),
    };
    let root = tree.root();
    let settings = root.first_child_by_name("GlobalSettings").and_then(|g| g.first_child_by_name("Properties70"));
    let basis = settings.and_then(basis_of);
    // one FBX unit is `UnitScaleFactor` centimetres
    let unit = settings.and_then(|p| property(p, "UnitScaleFactor")).filter(|f| *f > 0.0 && f.is_finite()).unwrap_or(1.0) * 0.01;

    let mut mesh = Mesh::new();
    let Some(objects) = root.first_child_by_name("Objects") else {
        return Err(IoError::Parse("FBX has no objects".into()));
    };
    for geometry in objects.children_by_name("Geometry") {
        if geometry.attributes().get(2).and_then(|a| a.get_string()) != Some("Mesh") {
            continue;
        }
        let vertices = geometry.first_child_by_name("Vertices").and_then(|n| n.attributes().first()).and_then(|a| a.get_arr_f64());
        let indices = geometry.first_child_by_name("PolygonVertexIndex").and_then(|n| n.attributes().first()).and_then(|a| a.get_arr_i32());
        let (Some(vertices), Some(indices)) = (vertices, indices) else { continue };
        let base = mesh.positions.len() as u32;
        let count = (vertices.len() / 3) as u32;
        for p in vertices.as_chunks::<3>().0 {
            mesh.add_vertex([p[0] * unit, p[1] * unit, p[2] * unit]);
        }
        let mut polygon: Vec<u32> = Vec::new();
        for &raw in indices {
            // the last corner of a polygon is written as its complement
            let (i, last) = if raw < 0 { (!raw, true) } else { (raw, false) };
            if i < 0 || i as u32 >= count {
                return Err(IoError::Parse(format!("FBX polygon index {i} out of range")));
            }
            polygon.push(base + i as u32);
            if last {
                if polygon.len() >= 3 {
                    mesh.add_face(std::mem::take(&mut polygon));
                } else {
                    polygon.clear();
                }
            }
        }
    }
    if mesh.faces.is_empty() {
        return Err(IoError::Parse("FBX contains no polygon mesh".into()));
    }
    Ok((mesh, basis))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fbxcel::{low::FbxVersion, tree::v7400::Tree, tree_v7400, writer::v7400::binary::Writer};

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
                Geometry: [2i64, "Other::Geometry", "Shape"] {}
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

    fn first_point(tree: &Tree, up: crate::UpAxis) -> [f64; 3] {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("daedalus-fbx-up-{}-{n}.fbx", std::process::id()));
        std::fs::write(&path, binary(tree)).unwrap();
        let (scene, _) = crate::open_scene_units_up(&path, up).unwrap();
        std::fs::remove_file(&path).unwrap();
        scene.root.mesh.positions[0]
    }

    #[test]
    fn the_files_own_up_axis_turns_it_to_z_up() {
        // Y up (the usual): (x, y, z) -> (x, -z, y)
        let y = with_axes(1, 1);
        assert_eq!(Fbx.import(&binary(&y)).unwrap().positions[0], [1.0, 2.0, 5.0], "the importer leaves the points alone");
        assert_eq!(read(&binary(&y)).unwrap().1, Some([[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]]));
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
        assert_eq!(read(&binary(&none)).unwrap().1, None);
        assert_eq!(first_point(&none, crate::UpAxis::File), [0.0, 0.0, 0.0]);
        // up and right along one line (a broken file) names nothing
        let bad = tree_v7400! {
            GlobalSettings: { Properties70: { P: ["UpAxis", "int", "Integer", "", 0i32] {} } }
            Objects: { Geometry: [1i64, "G", "Mesh"] {
                Vertices: [vec![0.0f64, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]] {}
                PolygonVertexIndex: [vec![0i32, 1, -3]] {}
            } }
        };
        assert_eq!(read(&binary(&bad)).unwrap().1, None);
    }

    #[test]
    fn rejects_text_and_meshless_files() {
        assert!(Fbx.import(b"; FBX 7.4.0 project file\n").is_err());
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
