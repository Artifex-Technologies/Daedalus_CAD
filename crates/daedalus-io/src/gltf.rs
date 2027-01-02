use crate::{IoError, MeshExporter};
use daedalus_core::Mesh;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

/// glTF 2.0 in its binary form (`.glb`), write only: the faces as triangles, one primitive per paint colour (as the
/// material's `baseColorFactor`), the loose lines as a line primitive. Normals are the face's own (flat), except along soft
/// edges: at a vertex, faces joined by soft edges share one normal, the average of their face normals, so a soft-edged
/// curve shades smooth while a hard edge stays sharp. glTF is Y-up and in metres; the model is Z-up, so every point and
/// normal is turned a quarter about X on the way out (`x, y, z` becomes `x, z, -y`), which keeps the faces facing the
/// same way. Textures are not written.
pub struct Gltf;

/// The same file as glTF's JSON form (`.gltf`): the binary buffer is embedded as a base64 data URI, nothing else is.
pub struct GltfText;

/// What a primitive holds: triangle corners with their normals, or line ends. Keyed by the paint colour (None: unpainted).
#[derive(Default)]
struct Prim {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
}

/// Z-up to Y-up.
fn y_up(p: [f64; 3]) -> [f64; 3] {
    [p[0], p[2], -p[1]]
}

/// An sRGB byte as the linear value glTF's `baseColorFactor` wants.
fn linear(c: u8) -> f64 {
    let s = c as f64 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn push_f32s(bin: &mut Vec<u8>, v: &[[f32; 3]]) {
    for p in v {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
}

/// `"min":[..],"max":[..]` of the points (an accessor of positions must give them).
fn bounds(v: &[[f32; 3]]) -> String {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in v {
        for c in 0..3 {
            lo[c] = lo[c].min(p[c]);
            hi[c] = hi[c].max(p[c]);
        }
    }
    format!("\"min\":[{},{},{}],\"max\":[{},{},{}]", lo[0], lo[1], lo[2], hi[0], hi[1], hi[2])
}

/// Pads `v` to a multiple of four bytes with `with`.
fn pad(v: &mut Vec<u8>, with: u8) {
    while !v.len().is_multiple_of(4) {
        v.push(with);
    }
}

/// Standard base64 with padding (a data URI's payload).
fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            out.push(if k <= c.len() { A[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn cross(u: [f64; 3], v: [f64; 3]) -> [f64; 3] {
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}

fn unit(n: [f64; 3]) -> Option<[f64; 3]> {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (len > 0.0 && len.is_finite()).then(|| [n[0] / len, n[1] / len, n[2] / len])
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Normals by (face, vertex).
type CornerNormals = HashMap<(usize, u32), [f64; 3]>;

/// The normal each face corner is written with: its face's own, unless soft edges join the face to others at that vertex;
/// then the average of the unit face normals of every face reached from it through soft edges at that vertex (not
/// across a hard edge). Keyed by (face, vertex); faces with no area have no normal.
fn corner_normals(mesh: &Mesh) -> (Vec<Option<[f64; 3]>>, CornerNormals) {
    let face_normal: Vec<Option<[f64; 3]>> = (0..mesh.faces.len())
        .map(|f| {
            let mut sum = [0.0; 3];
            for [a, b, c] in mesh.triangulate_face(f) {
                let (p, q, r) = (mesh.positions[a as usize], mesh.positions[b as usize], mesh.positions[c as usize]);
                let n = cross([q[0] - p[0], q[1] - p[1], q[2] - p[2]], [r[0] - p[0], r[1] - p[1], r[2] - p[2]]);
                (0..3).for_each(|k| sum[k] += n[k]);
            }
            unit(sum)
        })
        .collect();
    let soft: HashSet<(u32, u32)> = mesh.seams.iter().map(|&[a, b]| (a.min(b), a.max(b))).collect();
    // every (face, vertex) corner gets a node; the two faces on a soft edge are joined at both of its ends
    let mut node: HashMap<(usize, u32), usize> = HashMap::new();
    for (f, a, _) in mesh.face_edges() {
        let k = node.len();
        node.entry((f, a)).or_insert(k);
    }
    let mut parent: Vec<usize> = (0..node.len()).collect();
    let mut on_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (f, a, b) in mesh.face_edges() {
        let key = (a.min(b), a.max(b));
        if soft.contains(&key) && a != b {
            on_edge.entry(key).or_default().push(f);
        }
    }
    for (&(a, b), faces) in &on_edge {
        for pair in faces.windows(2) {
            for v in [a, b] {
                let (x, y) = (find(&mut parent, node[&(pair[0], v)]), find(&mut parent, node[&(pair[1], v)]));
                parent[x] = y;
            }
        }
    }
    let mut sums: HashMap<usize, [f64; 3]> = HashMap::new();
    for (&(f, _), &i) in &node {
        if let Some(n) = face_normal[f] {
            let root = find(&mut parent, i);
            let s = sums.entry(root).or_default();
            (0..3).for_each(|k| s[k] += n[k]);
        }
    }
    let mut out = HashMap::new();
    for (&(f, v), &i) in &node {
        let root = find(&mut parent, i);
        if let Some(n) = sums.get(&root).copied().and_then(unit).or(face_normal[f]) {
            out.insert((f, v), n);
        }
    }
    (face_normal, out)
}

impl MeshExporter for Gltf {
    fn extensions(&self) -> &'static [&'static str] {
        &["glb"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        build(mesh, false)
    }
}

impl MeshExporter for GltfText {
    fn extensions(&self) -> &'static [&'static str] {
        &["gltf"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        build(mesh, true)
    }
}

/// The file: binary (`.glb`) or, with `text`, the JSON form with the buffer as a data URI.
fn build(mesh: &Mesh, text: bool) -> Result<Vec<u8>, IoError> {
    {
        let at = |i: u32| mesh.positions[i as usize];
        let mut tris: BTreeMap<Option<[u8; 3]>, Prim> = BTreeMap::new();
        let (face_normal, corner) = corner_normals(mesh);
        for (f, own) in face_normal.iter().enumerate() {
            let Some(own) = *own else {
                continue; // no area: nothing to draw, no direction to give
            };
            let prim = tris.entry(mesh.color_of(f).map(|p| p.rgb)).or_default();
            for tri in mesh.triangulate_face(f) {
                for v in tri {
                    let n = corner.get(&(f, v)).copied().unwrap_or(own);
                    prim.pos.push(y_up(at(v)).map(|c| c as f32));
                    prim.nrm.push(y_up(n).map(|c| c as f32));
                }
            }
        }
        tris.retain(|_, p| !p.pos.is_empty());
        let mut lines = Prim::default();
        for &[a, b] in &mesh.lines {
            lines.pos.push(y_up(at(a)).map(|c| c as f32));
            lines.pos.push(y_up(at(b)).map(|c| c as f32));
        }
        if tris.is_empty() && lines.pos.is_empty() {
            return Err(IoError::Unsupported("the model has no faces or lines".into()));
        }
        if !tris.values().chain([&lines]).all(|p| p.pos.iter().flatten().all(|c| c.is_finite())) {
            return Err(IoError::Unsupported("a position in the model isn't a valid number".into()));
        }

        let mut bin: Vec<u8> = Vec::new();
        let (mut views, mut accessors, mut prims, mut materials) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut view = |bin: &mut Vec<u8>, data: &[[f32; 3]], extra: &str| -> usize {
            let start = bin.len();
            push_f32s(bin, data);
            views.push(format!("{{\"buffer\":0,\"byteOffset\":{start},\"byteLength\":{},\"target\":34962}}", bin.len() - start));
            accessors.push(format!(
                "{{\"bufferView\":{},\"componentType\":5126,\"count\":{},\"type\":\"VEC3\"{extra}}}",
                views.len() - 1,
                data.len()
            ));
            accessors.len() - 1
        };
        for (paint, p) in &tris {
            let pos = view(&mut bin, &p.pos, &format!(",{}", bounds(&p.pos)));
            let nrm = view(&mut bin, &p.nrm, "");
            let (name, rgb) = match paint {
                Some(c) => (format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]), c.map(linear)),
                None => ("Default".to_string(), [0.8; 3]),
            };
            materials.push(format!(
                "{{\"name\":\"{name}\",\"doubleSided\":true,\"pbrMetallicRoughness\":{{\"baseColorFactor\":[{},{},{},1],\"metallicFactor\":0,\"roughnessFactor\":1}}}}",
                rgb[0], rgb[1], rgb[2]
            ));
            prims.push(format!(
                "{{\"attributes\":{{\"POSITION\":{pos},\"NORMAL\":{nrm}}},\"material\":{},\"mode\":4}}",
                materials.len() - 1
            ));
        }
        if !lines.pos.is_empty() {
            let pos = view(&mut bin, &lines.pos, &format!(",{}", bounds(&lines.pos)));
            prims.push(format!("{{\"attributes\":{{\"POSITION\":{pos}}},\"mode\":1}}"));
        }

        let mut json = String::new();
        let _ = write!(
            json,
            "{{\"asset\":{{\"version\":\"2.0\",\"generator\":\"Daedalus CAD\"}},\"scene\":0,\"scenes\":[{{\"nodes\":[0]}}],\"nodes\":[{{\"name\":\"Model\",\"mesh\":0}}],\"meshes\":[{{\"primitives\":[{}]}}],",
            prims.join(",")
        );
        if !materials.is_empty() {
            let _ = write!(json, "\"materials\":[{}],", materials.join(","));
        }
        let uri = if text { format!(",\"uri\":\"data:application/octet-stream;base64,{}\"", base64(&bin)) } else { String::new() };
        let _ = write!(
            json,
            "\"buffers\":[{{\"byteLength\":{}{uri}}}],\"bufferViews\":[{}],\"accessors\":[{}]}}",
            bin.len(),
            views.join(","),
            accessors.join(",")
        );
        if text {
            return Ok(json.into_bytes());
        }

        let mut json = json.into_bytes();
        pad(&mut json, b' ');
        pad(&mut bin, 0);
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let too_big = || IoError::Unsupported("the model is too big for a glTF file, which can be up to 4 GB".into());
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&u32::try_from(total).map_err(|_| too_big())?.to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daedalus_core::Paint;
    use std::path::Path;

    /// A tiny reader for what this writer makes: the chunks, and the numbers after a key in the JSON.
    struct Glb {
        json: String,
        bin: Vec<u8>,
    }

    fn u32_at(b: &[u8], o: usize) -> usize {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize
    }

    fn read(b: &[u8]) -> Glb {
        assert_eq!(&b[0..4], b"glTF");
        assert_eq!(u32_at(b, 4), 2);
        assert_eq!(u32_at(b, 8), b.len(), "header length is the file's length");
        let jl = u32_at(b, 12);
        assert_eq!(&b[16..20], b"JSON");
        assert_eq!(jl % 4, 0, "JSON chunk is padded to four bytes");
        let json = std::str::from_utf8(&b[20..20 + jl]).unwrap();
        assert_eq!(json.trim_end(), json.trim_end_matches(' '));
        let at = 20 + jl;
        let bl = u32_at(b, at);
        assert_eq!(&b[at + 4..at + 8], b"BIN\0");
        assert_eq!(bl % 4, 0, "binary chunk is padded to four bytes");
        assert_eq!(at + 8 + bl, b.len());
        Glb { json: json.trim_end().to_string(), bin: b[at + 8..].to_vec() }
    }

    impl Glb {
        /// The numbers that follow `"key":` (a number or an array of them), in order of appearance.
        fn nums(&self, key: &str) -> Vec<Vec<f64>> {
            let pat = format!("\"{key}\":");
            self.json
                .match_indices(&pat)
                .map(|(i, _)| {
                    let rest = &self.json[i + pat.len()..];
                    let rest = rest.strip_prefix('[').unwrap_or(rest);
                    let end = rest.find(|c: char| !(c.is_ascii_digit() || "-.e+,".contains(c))).unwrap();
                    rest[..end]
                        .split(',')
                        .filter(|n| !n.is_empty())
                        .map(|n| n.parse().unwrap_or_else(|_| panic!("{pat} {n:?} in {}", self.json)))
                        .collect()
                })
                .collect()
        }

        /// The vec3s of accessor `k`.
        fn vec3s(&self, k: usize) -> Vec<[f32; 3]> {
            let accessor = self.json.split("\"accessors\":[").nth(1).unwrap().split("},{").nth(k).unwrap().to_string();
            let view: usize = accessor.split("\"bufferView\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
            let count: usize = accessor.split("\"count\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
            let start = self.nums("byteOffset")[view][0] as usize;
            (0..count).map(|i| [0, 1, 2].map(|c| f32::from_le_bytes(self.bin[start + i * 12 + c * 4..][..4].try_into().unwrap()))).collect()
        }
    }

    #[test]
    fn writes_y_up_positions_normals_and_colours_that_read_back() {
        let mut m = Mesh::new();
        // a unit square in the z = 3 plane facing up (+Z), painted; a triangle in the x = 0 plane facing -X, unpainted
        for p in [[0.0, 0.0, 3.0], [1.0, 0.0, 3.0], [1.0, 2.0, 3.0], [0.0, 2.0, 3.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.set_color(0, Some(Paint::from([255, 128, 0])));
        let (a, b, c) = (m.add_vertex([0.0, 0.0, 0.0]), m.add_vertex([0.0, 0.0, 1.0]), m.add_vertex([0.0, 1.0, 0.0]));
        m.add_face(vec![a, b, c]);
        let g = read(&Gltf.export(&m).unwrap());

        // the unpainted triangle first (no colour sorts first), then the painted square's two triangles
        let (tri_pos, tri_nrm) = (g.vec3s(0), g.vec3s(1));
        assert_eq!(tri_pos, vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]]);
        assert!(tri_nrm.iter().all(|n| *n == [-1.0, 0.0, 0.0]));
        let (sq_pos, sq_nrm) = (g.vec3s(2), g.vec3s(3));
        assert_eq!(sq_pos.len(), 6);
        assert!(sq_pos.iter().all(|p| p[1] == 3.0), "height is Y");
        assert!(sq_pos.contains(&[1.0, 3.0, -2.0]), "(1, 2, 3) is (1, 3, -2)");
        assert!(sq_nrm.iter().all(|n| *n == [0.0, 1.0, 0.0]), "up stays up");
        // the positions' bounds
        let (min, max) = (g.nums("min"), g.nums("max"));
        assert_eq!(min[1], vec![0.0, 3.0, -2.0]);
        assert_eq!(max[1], vec![1.0, 3.0, 0.0]);

        // colours: linear base colour factors, one material per colour
        let colours = g.nums("baseColorFactor");
        assert_eq!(colours[0], vec![0.8, 0.8, 0.8, 1.0]);
        assert_eq!(colours[1][0], 1.0);
        assert!((colours[1][1] - 0.2158605).abs() < 1e-5, "sRGB 128 is linear 0.2159: {}", colours[1][1]);
        assert_eq!(colours[1][2], 0.0);
        assert!(g.json.contains("\"name\":\"#ff8000\""));
        assert_eq!(g.nums("byteLength")[0][0] as usize, g.bin.len());
    }

    #[test]
    fn loose_lines_are_a_line_primitive_and_padding_holds_for_any_size() {
        let mut m = Mesh::new();
        let (a, b) = (m.add_vertex([0.0, 0.0, 0.0]), m.add_vertex([0.0, 5.0, 0.0]));
        m.lines.push([a, b]);
        let g = read(&Gltf.export(&m).unwrap());
        assert!(g.json.contains("\"mode\":1"));
        assert_eq!(g.vec3s(0), vec![[0.0, 0.0, 0.0], [0.0, 0.0, -5.0]]);
        assert!(!g.json.contains("materials"));
        // JSON lengths of every residue modulo four
        for n in 1..6 {
            let mut m = Mesh::new();
            for k in 0..n {
                let (a, b) = (m.add_vertex([k as f64, 0.0, 0.0]), m.add_vertex([k as f64, 1.0, 0.0]));
                m.lines.push([a, b]);
            }
            read(&Gltf.export(&m).unwrap());
        }
    }

    #[test]
    fn save_writes_a_glb_by_its_ending() {
        let mut m = Mesh::new();
        let (a, b, c) = (m.add_vertex([0.0; 3]), m.add_vertex([1.0, 0.0, 0.0]), m.add_vertex([0.0, 1.0, 0.0]));
        m.add_face(vec![a, b, c]);
        let path = std::env::temp_dir().join(format!("daedalus-gltf-test-{}.glb", std::process::id()));
        let left_out = crate::save_scene_with(&daedalus_core::scene::Scene::from_mesh(m), &path, &crate::SaveOptions::default());
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        assert!(left_out.unwrap().is_empty(), "a triangle loses nothing");
        read(&bytes.unwrap());
    }

    /// Two faces meeting at a right angle along the edge (1,0,0)-(1,1,0), sharing those two vertices, and a third on A's
    /// edge (0,0,0)-(1,0,0), joined to A by a hard edge: A faces +Z, B +X, C -Y.
    fn corner_model(soft: bool) -> Mesh {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 1.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.add_face(vec![1, 2, 4, 5]);
        m.add_face(vec![0, 1, 5, 6]);
        if soft {
            m.seams.push([1, 2]);
        }
        m
    }

    #[test]
    fn soft_edges_smooth_the_normals_along_them_and_hard_edges_stay_sharp() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let g = read(&Gltf.export(&corner_model(true)).unwrap());
        // up is +Y here: A faces (0,1,0), B (1,0,0), C (0,0,1) in the file's axes
        let (a, b, c) = ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let close = |x: [f32; 3], y: [f32; 3]| (0..3).all(|k| (x[k] - y[k]).abs() < 1e-5);
        let (pos, nrm) = (g.vec3s(0), g.vec3s(1));
        let mut smooth = 0;
        for (p, n) in pos.iter().zip(&nrm) {
            let on_soft_edge = *p == [1.0, 0.0, 0.0] || *p == [1.0, 0.0, -1.0];
            if on_soft_edge && (close(*n, [h, h, 0.0])) {
                smooth += 1;
            }
            // nothing is ever a blend with the hard-joined face C unless it is C's own
            assert!(close(*n, a) || close(*n, b) || close(*n, c) || close(*n, [h, h, 0.0]), "{p:?} has {n:?}");
        }
        // A and B each have two corners on the soft edge (a quad is two triangles; the shared corners repeat)
        assert!(smooth >= 4, "the soft edge's corners share the average normal, got {smooth}");
        // the corner A shares only with C by a hard edge is flat: (0,0,0) is A's and C's, never blended
        let at_origin: Vec<_> = (0..pos.len()).filter(|&i| pos[i] == [0.0; 3]).map(|i| nrm[i]).collect();
        assert!(at_origin.iter().all(|n| close(*n, a) || close(*n, c)));
        // a unit-length normal everywhere
        assert!(nrm.iter().all(|n| (n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 1e-5));
    }

    #[test]
    fn without_soft_edges_every_normal_is_the_face_s_own() {
        let g = read(&Gltf.export(&corner_model(false)).unwrap());
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!(g.vec3s(1).iter().all(|n| [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]].contains(n) && *n != [h, h, 0.0]));
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        for (raw, enc) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(raw.as_bytes()), enc);
        }
    }

    #[test]
    fn the_text_form_holds_the_same_json_with_the_buffer_as_a_data_uri() {
        let mut m = corner_model(true);
        m.set_color(0, Some(Paint::from([255, 128, 0])));
        let (a, b) = (m.add_vertex([5.0, 5.0, 5.0]), m.add_vertex([6.0, 5.0, 5.0]));
        m.lines.push([a, b]);
        let glb = read(&Gltf.export(&m).unwrap());
        let text = String::from_utf8(GltfText.export(&m).unwrap()).unwrap();
        let uri = format!("\"uri\":\"data:application/octet-stream;base64,{}\"", base64(&glb.bin));
        assert!(text.contains(&uri), "the buffer is embedded");
        assert_eq!(text.replace(&format!(",{uri}"), ""), glb.json, "nothing else differs");
        assert_eq!(text.matches("\"buffers\"").count(), 1);
        assert!(!text.contains("images") && !text.contains("textures"), "embeds nothing else");
        assert!(text.is_ascii() && text.starts_with('{'));
    }

    #[test]
    fn save_writes_a_gltf_by_its_ending() {
        let m = corner_model(true);
        let path = std::env::temp_dir().join(format!("daedalus-gltf-test-{}.gltf", std::process::id()));
        let left_out = crate::save_scene_with(&daedalus_core::scene::Scene::from_mesh(m), &path, &crate::SaveOptions::default());
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        assert!(left_out.unwrap().iter().all(|l| !l.contains("soft edge")), "soft edges are kept as smooth shading");
        assert!(String::from_utf8(bytes.unwrap()).unwrap().contains("base64,"));
        assert_eq!(crate::formats::Format::of(Path::new("a.GLTF")), Some(crate::formats::Format::Gltf));
    }

    #[test]
    fn an_empty_model_is_refused() {
        assert!(Gltf.export(&Mesh::new()).is_err());
    }
}
