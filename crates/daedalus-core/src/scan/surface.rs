//! A model's faces as triangles in a tree of boxes, for the point of the surface nearest each point of a scan: where it is,
//! the plane there, and which side of the surface the scan's point lies on.

use super::{add, cross, dot, scale, sub, unit, V};
use crate::bvh::{has_area, Bvh, Feature};
use crate::Mesh;
use std::collections::HashMap;

/// The point of the surface nearest a point of a scan.
pub(super) struct Closest {
    pub point: V,
    /// The outward normal of the triangle it is on.
    pub normal: V,
    /// How far the scan's point is from it: above 0 outside the surface (the side its faces look to), below 0 inside.
    pub distance: f64,
}

pub(super) struct Surface {
    tris: Vec<[V; 3]>,
    /// The triangles' corners, as the mesh's vertex numbers.
    corners: Vec<[u32; 3]>,
    /// Each triangle's outward normal, of unit length.
    normals: Vec<V>,
    /// Each triangle's edges' pseudo-normals (edge `i` from corner `i` to the next): the sum of the normals of the triangles
    /// on the edge.
    edge_normals: Vec<[V; 3]>,
    /// Each vertex's pseudo-normal: the sum of the normals of the triangles round it, each weighted by its angle there.
    vertex_normals: Vec<V>,
    bvh: Bvh,
}

impl Surface {
    /// The faces of `mesh` as triangles; triangles with no area are left out.
    pub(super) fn new(mesh: &Mesh) -> Surface {
        let (mut tris, mut corners, mut normals) = (Vec::new(), Vec::new(), Vec::new());
        for f in 0..mesh.faces.len() {
            for t in mesh.triangulate_face(f) {
                let p = t.map(|v| mesh.positions[v as usize]);
                let Some(n) = unit(cross(sub(p[1], p[0]), sub(p[2], p[0]))).filter(|_| has_area(&p)) else { continue };
                tris.push(p);
                corners.push(t);
                normals.push(n);
            }
        }
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let mut on_edge: HashMap<(u32, u32), V> = HashMap::new();
        let mut vertex_normals = vec![[0.0; 3]; mesh.positions.len()];
        for ((t, p), &n) in corners.iter().zip(&tris).zip(&normals) {
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let sum = on_edge.entry(key(t[i], t[j])).or_insert([0.0; 3]);
                *sum = add(*sum, n);
                let (u, w) = (sub(p[j], p[i]), sub(p[k], p[i]));
                let c = cross(u, w);
                let angle = dot(c, c).sqrt().atan2(dot(u, w));
                let v = t[i] as usize;
                vertex_normals[v] = add(vertex_normals[v], scale(n, angle));
            }
        }
        let edge_normals = corners.iter().map(|t| [0, 1, 2].map(|i| on_edge[&key(t[i], t[(i + 1) % 3])])).collect();
        let bvh = Bvh::new(&tris);
        Surface { tris, corners, normals, edge_normals, vertex_normals, bvh }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// The point of the surface nearest `p`, no further from it than `reach`. Which side of the surface `p` is on is told by
    /// the normal of the triangle when the point lies inside it, and by the pseudo-normal of the edge or the corner it lies
    /// on otherwise (Bærentzen and Aanæs 2005), which is right however sharp the edge or corner of a closed surface is.
    pub(super) fn closest(&self, p: V, reach: f64) -> Option<Closest> {
        let near = self.bvh.nearest(&self.tris, p, reach)?;
        let k = near.triangle;
        let side = match near.feature {
            Feature::Inside => self.normals[k],
            Feature::Edge(i) => self.edge_normals[k][i],
            Feature::Corner(i) => self.vertex_normals[self.corners[k][i] as usize],
        };
        let d = near.distance2.sqrt();
        Some(Closest { point: near.point, normal: self.normals[k], distance: if dot(sub(p, near.point), side) < 0.0 { -d } else { d } })
    }
}
