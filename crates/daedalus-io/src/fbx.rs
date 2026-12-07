//! Autodesk FBX, meshes only, behind the `fbx` cargo feature (the pure-Rust `fbxcel` crate, MIT or Apache-2.0).
//!
//! Reads the binary FBX of version 7.x: every `Geometry` of type `Mesh` under `Objects`, its `Vertices` and
//! `PolygonVertexIndex` (a polygon's last index is stored negated, `!i`), as polygons. The `UnitScaleFactor` of the global
//! settings (centimetres in one FBX unit by default) scales it to metres. Models and their transforms, materials, skins,
//! animation and the text form of FBX are not read.

use crate::{IoError, MeshImporter};
use daedalus_core::Mesh;
use fbxcel::tree::{any::AnyTree, v7400::NodeHandle};
use std::io::Cursor;

pub struct Fbx;

/// The value of a `P` property of `Properties70` by name, if it is a number (the fifth attribute).
fn property(properties: NodeHandle, name: &str) -> Option<f64> {
    properties
        .children_by_name("P")
        .find(|p| p.attributes().first().and_then(|a| a.get_string()) == Some(name))
        .and_then(|p| p.attributes().get(4).and_then(|a| a.get_f64()))
}

impl MeshImporter for Fbx {
    fn extensions(&self) -> &'static [&'static str] {
        &["fbx"]
    }

    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        let tree = match AnyTree::from_seekable_reader(Cursor::new(bytes)) {
            Ok(AnyTree::V7400(_, tree, _)) => tree,
            Ok(_) => return Err(IoError::Unsupported("FBX before version 7".into())),
            Err(e) => return Err(IoError::Parse(format!("FBX: {e} (only binary FBX is read)"))),
        };
        let root = tree.root();
        // one FBX unit is `UnitScaleFactor` centimetres
        let unit = root
            .first_child_by_name("GlobalSettings")
            .and_then(|g| g.first_child_by_name("Properties70"))
            .and_then(|p| property(p, "UnitScaleFactor"))
            .filter(|f| *f > 0.0 && f.is_finite())
            .unwrap_or(1.0)
            * 0.01;

        let mut mesh = Mesh::new();
        let Some(objects) = root.first_child_by_name("Objects") else {
            return Err(IoError::Parse("FBX has no objects".into()));
        };
        for geometry in objects.children_by_name("Geometry") {
            if geometry.attributes().get(2).and_then(|a| a.get_string()) != Some("Mesh") {
                continue;
            }
            let vertices = geometry.first_child_by_name("Vertices").and_then(|n| n.attributes().first()).and_then(|a| a.get_arr_f64());
            let indices =
                geometry.first_child_by_name("PolygonVertexIndex").and_then(|n| n.attributes().first()).and_then(|a| a.get_arr_i32());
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
        Ok(mesh)
    }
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
