//! Core geometry types for Daedalus CAD.

mod bvh;
mod collapse;
pub mod constraint;
pub mod csg;
pub mod curve;
pub mod dynamic;
pub mod fillet;
pub mod halfedge;
pub mod imprint;
pub mod inspect;
pub mod merge;
pub mod mesh;
pub mod model;
pub mod opening;
pub mod printcheck;
pub mod profile;
pub mod props;
pub mod sandbox;
pub mod scan;
pub mod scene;
pub mod section;
mod settle;
pub mod sheetmetal;
pub mod sketch;
pub mod split;
pub mod triangulate;
pub mod trim;
pub mod units;

pub use halfedge::{HalfEdgeMesh, TopologyError};
pub use mesh::{FaceId, Mesh, Paint, VertexId};
pub use model::Model;
pub use sketch::Plane;
