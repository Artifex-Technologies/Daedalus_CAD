use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{MAX_PLACED_COPIES, MAX_PLACED_VERTICES};
use daedalus_core::{mesh::Paint, Mesh};
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fmt::Write;

/// COLLADA (.dae). Reads `triangles`, `polylist` and `polygons` primitives; the visual scene's nodes place each geometry
/// (`matrix`, `translate`, `rotate` and `scale`, nested nodes and `instance_node`); a face takes the diffuse colour of its
/// material (`bind_material`, then the effect's `diffuse` colour); `<unit meter>` scales the model to metres and `<up_axis>`
/// (Y_UP when the file does not say, as COLLADA does; X_UP too) turns it into Z-up. A file with no visual scene places every
/// geometry as it is. Textures, normals and animation are ignored.
pub struct Dae;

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

/// A node's own transform: its `matrix`, `translate`, `rotate` and `scale` elements, in the order written.
fn local_transform(node: Node) -> M4 {
    let mut m = IDENTITY;
    for c in node.children().filter(|c| c.is_element()) {
        let v = floats(c);
        let t = match (c.tag_name().name(), v.len()) {
            ("matrix", 16) => {
                [[v[0], v[1], v[2], v[3]], [v[4], v[5], v[6], v[7]], [v[8], v[9], v[10], v[11]], [v[12], v[13], v[14], v[15]]]
            }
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

/// A `<material>`'s diffuse colour: its effect's `diffuse` `<color>` (a texture-only diffuse has none).
fn material_paint(material: Node, ids: &HashMap<&str, Node>) -> Option<Paint> {
    let url = first_descendant(material, "instance_effect")?.attribute("url")?;
    let effect = ids.get(strip_hash(url))?;
    let diffuse = first_descendant(*effect, "diffuse")?;
    paint_of(&floats(first_descendant(diffuse, "color")?))
}

struct Scene<'a, 'b> {
    ids: HashMap<&'a str, Node<'a, 'b>>,
    geos: HashMap<&'a str, std::rc::Rc<Geo>>,
    out: Mesh,
    /// The nodes and geometries placed so far, counted against the budget every format shares (`MAX_PLACED_COPIES`).
    copies: usize,
}

impl<'a, 'b> Scene<'a, 'b> {
    /// Puts the geometry `instance` names into the model through `m`, its faces painted by the material bindings under it.
    fn place(&mut self, instance: Node<'a, 'b>, m: &M4) -> Result<(), IoError> {
        let Some(id) = instance.attribute("url").map(strip_hash) else { return Ok(()) };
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
        self.add(&geo, &bound, m);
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

    /// Material symbol -> its paint, from the `instance_material` bindings under `instance` (an `instance_geometry`).
    fn bindings(&self, instance: Node<'a, 'b>) -> HashMap<&'a str, Option<Paint>> {
        let mut bound = HashMap::new();
        for im in instance.descendants().filter(|n| n.is_element() && n.tag_name().name() == "instance_material") {
            if let (Some(sym), Some(target)) = (im.attribute("symbol"), im.attribute("target")) {
                let paint = self.ids.get(strip_hash(target)).and_then(|mat| material_paint(*mat, &self.ids));
                bound.insert(sym, paint);
            }
        }
        bound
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
                None => self.ids.get(s).filter(|n| n.tag_name().name() == "material").and_then(|mat| material_paint(*mat, &self.ids)),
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
        let m = mul(parent, &local_transform(node));
        for c in node.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "instance_geometry" => self.place(c, &m)?,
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

    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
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
        let mut scene = Scene { ids, geos: HashMap::new(), out: Mesh::new(), copies: 0 };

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
                    let bound = geometry
                        .attribute("id")
                        .and_then(|id| {
                            elements().find(|n| {
                                n.tag_name().name() == "instance_geometry"
                                    && n.attribute("url").map(strip_hash) == Some(id)
                                    && !scene.bindings(*n).is_empty()
                            })
                        })
                        .map(|i| scene.bindings(i))
                        .unwrap_or_default();
                    scene.add(&geo, &bound, &base);
                }
            }
        }

        if scene.out.faces.is_empty() {
            return Err(IoError::Parse("DAE contains no polygon geometry".into()));
        }
        Ok(scene.out)
    }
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
}
