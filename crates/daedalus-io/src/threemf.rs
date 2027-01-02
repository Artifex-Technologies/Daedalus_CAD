//! 3MF (3D Manufacturing Format), the file slicers for 3D printers take: write only, from the 3MF Core Specification
//! (3mf.io) and the ZIP format's own (PKWARE's APPNOTE).
//!
//! The file is a ZIP package of three parts: `[Content_Types].xml` (what kind each part is), `_rels/.rels` (which part is the
//! model) and `3D/3dmodel.model`, the model: its objects, each a mesh of vertices and triangles, and the build, which says
//! where each object is printed. How a model is written:
//! - each group or component at the top is an object, put on the build by an item with its placement (`transform`); the
//!   copies of a component in one paint share one object, its paint on the faces with none (and on those of what is nested
//!   in it with no paint of its own). What is nested in a group or component is written into the object of the one at the
//!   top that holds it. A mirrored copy, and a Dynamic Component (as it is drawn now), get an object of their own, already
//!   in place;
//! - the loose faces at the top are one more object, named after the file;
//! - paint is a colour of the model's `basematerials`: one entry for each colour, after Daedalus's own grey for the faces
//!   left unpainted; an object takes its first face's colour, and a triangle of another colour names its own;
//! - lengths are in the units asked for (millimetres to start with; feet and inches as inches), as the model's `unit` says;
//! - what is hidden is left out, as in every export; what 3MF has no place for (loose lines, notes, layers, textures) is
//!   listed by `formats::left_out`.
//!
//! Every part is stored as it is, not compressed: the ZIP format's method 0, which 3MF packages may use as they may DEFLATE,
//! so the writer needs no compression library. The CRC-32 each part is checked by is worked out here too.

use crate::{IoError, MeshExporter};
use daedalus_core::scene::{Scene, Xform};
use daedalus_core::units::Units;
use daedalus_core::{Mesh, Paint};
use std::collections::HashMap;
use std::fmt::Write as _;

/// The 3MF core namespace, of the model part and everything in it.
pub const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
/// The relationship from the package to its model part.
const MODEL_RELATIONSHIP: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
/// Where the model part is.
const MODEL_PART: &str = "3D/3dmodel.model";

/// The package's list of what kind each part is, by its ending: the relationships and the model.
const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">
 <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>
 <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>
</Types>
";

/// The colour of faces left unpainted, as Daedalus draws them.
const UNPAINTED: [u8; 3] = [199, 204, 214];

/// 3MF for [`crate::export_mesh`]: the mesh as one object, in millimetres. A whole model goes through [`write`].
pub struct ThreeMf;

impl MeshExporter for ThreeMf {
    fn extensions(&self) -> &'static [&'static str] {
        &["3mf"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        write(&Scene::from_mesh(mesh.clone()), &WriteOptions::default())
    }
}

/// How [`write`] writes.
#[derive(Debug, Clone)]
pub struct WriteOptions {
    /// The unit the lengths are in: the units the model is shown in (millimetres when unsure). Feet and inches are written
    /// in inches.
    pub units: Units,
    /// The file's name: without its ending, the model's title and the name of the object of loose faces. May be empty.
    pub name: String,
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions { units: Units::Millimetres, name: String::new() }
    }
}

/// A 3MF unit, and the numbers a length in metres is multiplied, then divided, by to be in it (in that order, so a length
/// drawn to a round number in that unit is written as that round number).
fn unit(units: Units) -> (&'static str, f64, f64) {
    match units {
        Units::Millimetres => ("millimeter", 1000.0, 1.0),
        Units::Centimetres => ("centimeter", 100.0, 1.0),
        Units::Metres => ("meter", 1.0, 1.0),
        Units::Inches | Units::FeetInches => ("inch", 1000.0, 25.4),
    }
}

/// An object to write: its name and its mesh (model metres, in its own coordinates).
struct Object {
    name: String,
    mesh: Mesh,
}

/// What the build prints: an object, placed.
struct Item {
    object: usize,
    xf: Xform,
}

/// The objects and the build items of a model (see the module's notes).
fn plan(scene: &Scene, name: &str) -> (Vec<Object>, Vec<Item>) {
    let (mut objects, mut items) = (Vec::new(), Vec::new());
    let loose = scene.root.mesh.without_hidden();
    if !loose.faces.is_empty() {
        objects.push(Object { name: name.to_string(), mesh: loose });
        items.push(Item { object: 0, xf: Xform::IDENTITY });
    }
    let mut shared: HashMap<(usize, Option<Paint>), Option<usize>> = HashMap::new();
    for inst in &scene.root.instances {
        let Some(def) = scene.defs.get(inst.def) else { continue };
        if inst.hidden || scene.layer_off(inst.layer) {
            continue;
        }
        if dynamic(scene, inst.def, 0) || inst.xf.det() < 0.0 {
            // as it is drawn, in place: its copies, its material, its faces turned round with a mirror
            let mut mesh = Mesh::new();
            scene.flatten_instance(inst, &Xform::IDENTITY, &mut mesh);
            if !mesh.faces.is_empty() {
                objects.push(Object { name: def.name.clone(), mesh });
                items.push(Item { object: objects.len() - 1, xf: Xform::IDENTITY });
            }
            continue;
        }
        let object = *shared.entry((inst.def, inst.paint)).or_insert_with(|| {
            let mut mesh = Mesh::new();
            scene.flatten_contents(inst.def, &mut mesh);
            if let Some(p) = inst.paint {
                mesh.paint_unpainted(p);
            }
            (!mesh.faces.is_empty()).then(|| {
                objects.push(Object { name: def.name.clone(), mesh });
                objects.len() - 1
            })
        });
        if let Some(object) = object {
            items.push(Item { object, xf: inst.xf });
        }
    }
    (objects, items)
}

/// Whether definition `def`, or one placed in it, is a Dynamic Component (drawn by its attributes, so written as drawn).
fn dynamic(scene: &Scene, def: usize, depth: usize) -> bool {
    let Some(d) = scene.defs.get(def) else { return false };
    // a definition that holds itself (only in a damaged model) is not followed round
    !d.attributes.is_empty() || (depth < 64 && d.ctx.instances.iter().any(|i| dynamic(scene, i.def, depth + 1)))
}

/// Text for an XML attribute or element.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// A number as 3MF writes one: the fewest digits that read back as the same number, no exponent.
fn number(x: f64) -> String {
    if x == 0.0 {
        "0".into()
    } else {
        x.to_string()
    }
}

/// A placement as a 3MF transform: twelve numbers, the 3 x 3 part column by column (3MF multiplies a point as a row), then
/// the move, in the file's unit (`length` turns metres into it).
fn transform(xf: &Xform, length: impl Fn(f64) -> f64) -> String {
    let m = &xf.0;
    let turn = (0..3).flat_map(|c| m.iter().take(3).map(move |row| number(row[c])));
    let shift = m.iter().take(3).map(|row| number(length(row[3])));
    turn.chain(shift).collect::<Vec<_>>().join(" ")
}

/// The model part: its objects, colours and build, lengths in `units`, with its title if it has one.
fn model(objects: &[Object], items: &[Item], units: Units, title: Option<&str>) -> String {
    let (unit_name, times, over) = unit(units);
    let length = |metres: f64| metres * times / over;
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(xml, "<model unit=\"{unit_name}\" xml:lang=\"en-US\" xmlns=\"{CORE}\">");
    // Daedalus's own version: the VERSION file at the top of the repository, read when this is built
    let _ = writeln!(xml, " <metadata name=\"Application\">Daedalus CAD {}</metadata>", include_str!("../../../VERSION").trim_ascii());
    if let Some(title) = title {
        let _ = writeln!(xml, " <metadata name=\"Title\">{}</metadata>", escape(title));
    }
    xml.push_str(" <resources>\n");
    // the colours: Daedalus's grey first, then each paint as it is first met; none at all when nothing is painted
    let painted = objects.iter().any(|o| (0..o.mesh.faces.len()).any(|f| o.mesh.color_of(f).is_some()));
    let mut colours: Vec<[u8; 3]> = Vec::new();
    let mut index: HashMap<[u8; 3], usize> = HashMap::new();
    let materials = painted.then_some(1);
    if painted {
        colours.push(UNPAINTED);
        for o in objects {
            for f in 0..o.mesh.faces.len() {
                if let Some(p) = o.mesh.color_of(f) {
                    index.entry(p.rgb).or_insert_with(|| {
                        colours.push(p.rgb);
                        colours.len() - 1
                    });
                }
            }
        }
        xml.push_str("  <basematerials id=\"1\">\n");
        for (i, c) in colours.iter().enumerate() {
            let hex = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
            let name = if i == 0 { "Default".to_string() } else { hex.clone() };
            let _ = writeln!(xml, "   <base name=\"{name}\" displaycolor=\"{hex}\"/>");
        }
        xml.push_str("  </basematerials>\n");
    }
    let colour_of = |mesh: &Mesh, f: usize| mesh.color_of(f).map_or(0, |p| index[&p.rgb]);
    let first_id = if painted { 2 } else { 1 };
    for (k, o) in objects.iter().enumerate() {
        let mesh = &o.mesh;
        let own = colour_of(mesh, 0);
        let _ = write!(xml, "  <object id=\"{}\" type=\"model\" name=\"{}\"", first_id + k, escape(&o.name));
        if let Some(pid) = materials {
            let _ = write!(xml, " pid=\"{pid}\" pindex=\"{own}\"");
        }
        xml.push_str(">\n   <mesh>\n    <vertices>\n");
        // only the vertices the triangles use, numbered in the order they are met
        let mut number_of: HashMap<u32, usize> = HashMap::new();
        let mut triangles = String::new();
        for f in 0..mesh.faces.len() {
            let colour = colour_of(mesh, f);
            for t in mesh.triangulate_face(f) {
                if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                    continue;
                }
                let v = t.map(|v| {
                    let next = number_of.len();
                    *number_of.entry(v).or_insert_with(|| {
                        let p = mesh.positions[v as usize].map(|c| number(length(c)));
                        let _ = writeln!(xml, "     <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>", p[0], p[1], p[2]);
                        next
                    })
                });
                let _ = write!(triangles, "     <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"", v[0], v[1], v[2]);
                if colour != own {
                    let _ = write!(triangles, " pid=\"1\" p1=\"{colour}\"");
                }
                triangles.push_str("/>\n");
            }
        }
        xml.push_str("    </vertices>\n    <triangles>\n");
        xml.push_str(&triangles);
        xml.push_str("    </triangles>\n   </mesh>\n  </object>\n");
    }
    xml.push_str(" </resources>\n <build>\n");
    for item in items {
        let _ = write!(xml, "  <item objectid=\"{}\"", first_id + item.object);
        if item.xf != Xform::IDENTITY {
            let _ = write!(xml, " transform=\"{}\"", transform(&item.xf, length));
        }
        xml.push_str("/>\n");
    }
    xml.push_str(" </build>\n</model>\n");
    xml
}

/// Writes a whole model as a 3MF package: see the module's notes for how. A model with no faces to print is refused.
pub fn write(scene: &Scene, opts: &WriteOptions) -> Result<Vec<u8>, IoError> {
    crate::finite_write(scene)?;
    let name = std::path::Path::new(&opts.name).file_stem().map(|s| s.to_string_lossy().to_string()).filter(|s| !s.trim().is_empty());
    let (objects, items) = plan(scene, name.as_deref().unwrap_or("Model"));
    if objects.is_empty() {
        return Err(IoError::Unsupported("the model has no faces to print".into()));
    }
    let rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n <Relationship Target=\"/{MODEL_PART}\" Id=\"rel0\" Type=\"{MODEL_RELATIONSHIP}\"/>\n</Relationships>\n"
    );
    let model = model(&objects, &items, opts.units, name.as_deref());
    zip(&[("[Content_Types].xml", CONTENT_TYPES.as_bytes()), ("_rels/.rels", rels.as_bytes()), (MODEL_PART, model.as_bytes())])
}

/// The CRC-32 a ZIP archive checks each part by (the polynomial 0xEDB88320, bits taken lowest first), a byte at a time from
/// a table of all 256.
fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !data.iter().fold(!0u32, |c, &b| TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8))
}

/// A ZIP archive of `files` (name, contents), each stored as it is. Plain ZIP, not ZIP64: a part or the whole past 4 GB is
/// refused.
fn zip(files: &[(&str, &[u8])]) -> Result<Vec<u8>, IoError> {
    let too_big = || IoError::Unsupported("the model is too big for a 3MF file, which can be up to 4 GB".into());
    let small = |n: usize| u32::try_from(n).map_err(|_| too_big());
    // the date every part is stamped with: 1 January 1980, the first ZIP can hold (no time, so a file saved twice is the same)
    const DATE: u16 = (1 << 5) | 1;
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let (crc, size, at) = (crc32(data), small(data.len())?, small(out.len())?);
        // what the local header and the central directory's entry share: version needed (1.0, enough for a stored part),
        // flags, method (stored), time, date, CRC-32, sizes (the same, stored), the name's length, no extra field
        let mut common = Vec::with_capacity(26);
        common.extend_from_slice(&10u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&DATE.to_le_bytes());
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        // the central directory's entry: version made by, the shared fields, no comment, disk 0, no attributes, where it is
        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&10u16.to_le_bytes());
        directory.extend_from_slice(&common);
        directory.extend_from_slice(&[0; 10]);
        directory.extend_from_slice(&at.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let (start, length) = (small(out.len())?, small(directory.len())?);
    small(out.len() + directory.len() + 22)?;
    out.extend_from_slice(&directory);
    // the end of the central directory: one disk, the entries, where the directory is, no comment
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    let count = (files.len() as u16).to_le_bytes();
    out.extend_from_slice(&count);
    out.extend_from_slice(&count);
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use daedalus_core::scene::{Context, Definition, Instance};
    use daedalus_core::Paint;

    /// The parts of a ZIP archive, read from its central directory, each checked against its local header and its CRC; every
    /// part stored as it is.
    fn unzip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        let end = bytes.len() - 22;
        assert_eq!(u32_at(end), 0x0605_4b50, "the archive ends with its directory's end");
        let (count, mut at) = (u16_at(end + 10), u32_at(end + 16));
        assert_eq!(at + u32_at(end + 12), end, "the directory runs up to its end");
        let mut out = Vec::new();
        for _ in 0..count {
            assert_eq!(u32_at(at), 0x0201_4b50);
            let (method, crc, packed, size) = (u16_at(at + 10), u32_at(at + 16), u32_at(at + 20), u32_at(at + 24));
            let (name_len, extra, comment, local) = (u16_at(at + 28), u16_at(at + 30), u16_at(at + 32), u32_at(at + 42));
            let name = String::from_utf8(bytes[at + 46..at + 46 + name_len].to_vec()).unwrap();
            // the local header says the same
            assert_eq!(u32_at(local), 0x0403_4b50, "{name}");
            assert_eq!(bytes[local + 4..local + 30], bytes[at + 6..at + 32], "{name}: local header and directory agree");
            let data = local + 30 + name_len + u16_at(local + 28);
            assert_eq!((method, packed), (0, size), "{name}: stored");
            let data = bytes[data..data + size].to_vec();
            assert_eq!(crc32(&data) as usize, crc, "{name}");
            out.push((name, data));
            at += 46 + name_len + extra + comment;
        }
        out
    }

    /// The model part of a 3MF file, as text.
    fn model_text(bytes: &[u8]) -> String {
        let parts = unzip(bytes);
        let model = parts.iter().find(|(n, _)| n == MODEL_PART).expect("the model part");
        String::from_utf8(model.1.clone()).unwrap()
    }

    /// A box from `lo` to `hi` (metres), faces out.
    fn cuboid(lo: [f64; 3], hi: [f64; 3]) -> Mesh {
        let mut m = Mesh::new();
        for z in [lo[2], hi[2]] {
            for y in [lo[1], hi[1]] {
                for x in [lo[0], hi[0]] {
                    m.add_vertex([x, y, z]);
                }
            }
        }
        for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            m.add_face(f.to_vec());
        }
        m
    }

    fn definition(name: &str, mesh: Mesh) -> Definition {
        Definition {
            name: name.into(),
            component: true,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh, instances: Vec::new() },
        }
    }

    fn placed(def: usize, xf: Xform) -> Instance {
        Instance { def, xf, hidden: false, layer: 0, paint: None, id: 0 }
    }

    /// A 3 x 3 placement turning a quarter about z, then moving.
    fn turned(d: [f64; 3]) -> Xform {
        Xform([[0.0, -1.0, 0.0, d[0]], [1.0, 0.0, 0.0, d[1]], [0.0, 0.0, 1.0, d[2]]])
    }

    /// Loose faces painted red on one side, a component placed twice (once turned), and a group: three objects.
    fn sample() -> Scene {
        let mut loose = cuboid([0.0; 3], [0.01, 0.01, 0.01]);
        loose.set_color(1, Some(Paint::from([200, 0, 0])));
        let mut s = Scene::from_mesh(loose);
        s.defs.push(definition("Peg", cuboid([0.0; 3], [0.002, 0.003, 0.02])));
        let mut group = definition("Base", cuboid([0.0; 3], [0.05, 0.04, 0.005]));
        group.component = false;
        s.defs.push(group);
        s.root.instances.push(placed(0, Xform::translation([0.02, 0.0, 0.0])));
        s.root.instances.push(placed(0, turned([0.03, 0.01, 0.0])));
        s.root.instances.push(placed(1, Xform::translation([0.0, 0.02, 0.0])));
        s
    }

    fn element<'a, 'i>(doc: &'a roxmltree::Document<'i>, name: &str) -> Vec<roxmltree::Node<'a, 'i>> {
        doc.descendants().filter(|n| n.has_tag_name((CORE, name))).collect()
    }

    /// A 3MF file's objects put where its build places them, as one mesh in the file's unit.
    fn printed(model: &str) -> Mesh {
        let doc = roxmltree::Document::parse(model).unwrap();
        let mut objects: HashMap<String, Mesh> = HashMap::new();
        for o in element(&doc, "object") {
            let mut m = Mesh::new();
            for v in o.descendants().filter(|n| n.has_tag_name((CORE, "vertex"))) {
                m.add_vertex(["x", "y", "z"].map(|a| v.attribute(a).unwrap().parse::<f64>().unwrap()));
            }
            for t in o.descendants().filter(|n| n.has_tag_name((CORE, "triangle"))) {
                m.add_face(["v1", "v2", "v3"].map(|a| t.attribute(a).unwrap().parse::<u32>().unwrap()).to_vec());
            }
            objects.insert(o.attribute("id").unwrap().to_string(), m);
        }
        let mut out = Mesh::new();
        for item in element(&doc, "item") {
            let mut m = objects[item.attribute("objectid").unwrap()].clone();
            if let Some(t) = item.attribute("transform") {
                let n: Vec<f64> = t.split(' ').map(|x| x.parse().unwrap()).collect();
                for p in &mut m.positions {
                    *p = [0, 1, 2].map(|j| p[0] * n[j] + p[1] * n[3 + j] + p[2] * n[6 + j] + n[9 + j]);
                }
            }
            out.append(&m);
        }
        out
    }

    #[test]
    fn a_package_holds_the_three_parts_a_3mf_file_is_made_of() {
        let bytes = write(&sample(), &WriteOptions { units: Units::Millimetres, name: "pegs.3mf".into() }).unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04", "a ZIP file");
        let parts = unzip(&bytes);
        let names: Vec<&str> = parts.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["[Content_Types].xml", "_rels/.rels", "3D/3dmodel.model"]);
        let text = |i: usize| String::from_utf8(parts[i].1.clone()).unwrap();
        // the kinds of part
        let types = text(0);
        let types = roxmltree::Document::parse(&types).unwrap();
        let ns = "http://schemas.openxmlformats.org/package/2006/content-types";
        let kind = |ext: &str| {
            types
                .descendants()
                .find(|n| n.has_tag_name((ns, "Default")) && n.attribute("Extension") == Some(ext))
                .and_then(|n| n.attribute("ContentType"))
        };
        assert_eq!(kind("rels"), Some("application/vnd.openxmlformats-package.relationships+xml"));
        assert_eq!(kind("model"), Some("application/vnd.ms-package.3dmanufacturing-3dmodel+xml"));
        // the package points at its model
        let rels = text(1);
        let rels = roxmltree::Document::parse(&rels).unwrap();
        let ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let r = rels.descendants().find(|n| n.has_tag_name((ns, "Relationship"))).unwrap();
        assert_eq!(r.attribute("Target"), Some("/3D/3dmodel.model"));
        assert_eq!(r.attribute("Type"), Some(MODEL_RELATIONSHIP));
        // the model, in the core namespace and millimetres
        let model = text(2);
        let doc = roxmltree::Document::parse(&model).unwrap();
        let root = doc.root_element();
        assert!(root.has_tag_name((CORE, "model")));
        assert_eq!(root.attribute("unit"), Some("millimeter"));
        let title = element(&doc, "metadata").into_iter().find(|m| m.attribute("name") == Some("Title")).and_then(|m| m.text());
        assert_eq!(title, Some("pegs"));
    }

    #[test]
    fn each_group_or_component_is_an_object_and_its_copies_are_build_items() {
        let model = model_text(&write(&sample(), &WriteOptions { units: Units::Millimetres, name: "pegs.3mf".into() }).unwrap());
        let doc = roxmltree::Document::parse(&model).unwrap();
        let objects = element(&doc, "object");
        let names: Vec<&str> = objects.iter().map(|o| o.attribute("name").unwrap()).collect();
        assert_eq!(names, ["pegs", "Peg", "Base"], "the loose faces, named after the file, then each definition once");
        for o in &objects {
            assert_eq!(o.attribute("type"), Some("model"));
            let count = |tag: &str| o.descendants().filter(|n| n.has_tag_name((CORE, tag))).count();
            assert_eq!((count("vertex"), count("triangle")), (8, 12), "a box: 8 corners, 12 triangles");
        }
        let items = element(&doc, "item");
        let refs: Vec<&str> = items.iter().map(|i| i.attribute("objectid").unwrap()).collect();
        let id = |k: usize| objects[k].attribute("id").unwrap();
        assert_eq!(refs, [id(0), id(1), id(1), id(2)], "the component's two copies share its object");
        assert_eq!(items[0].attribute("transform"), None, "the loose faces are where they are");
        // a move of 20 mm along x; a quarter turn and a move of (30, 10) mm, as rows of 3MF's matrix
        assert_eq!(items[1].attribute("transform"), Some("1 0 0 0 1 0 0 0 1 20 0 0"));
        assert_eq!(items[2].attribute("transform"), Some("0 1 0 -1 0 0 0 0 1 30 10 0"));
        assert_eq!(items[3].attribute("transform"), Some("1 0 0 0 1 0 0 0 1 0 20 0"));
    }

    #[test]
    fn the_build_puts_the_model_s_volume_where_the_model_has_it() {
        let scene = sample();
        let flat = scene.flatten();
        let lo = |m: &Mesh| m.bounds().unwrap().0;
        let volume = daedalus_core::inspect::signed_volume(&flat);
        for (units, metres) in [(Units::Millimetres, 0.001), (Units::Centimetres, 0.01), (Units::Metres, 1.0), (Units::Inches, 0.0254)] {
            let model = model_text(&write(&scene, &WriteOptions { units, name: String::new() }).unwrap());
            let mut back = printed(&model);
            back.positions.iter_mut().for_each(|p| *p = p.map(|c| c * metres));
            let v = daedalus_core::inspect::signed_volume(&back);
            assert!((v - volume).abs() < volume * 1e-9, "{units:?}: {v} against {volume}");
            assert!((0..3).all(|a| (lo(&back)[a] - lo(&flat)[a]).abs() < 1e-12), "{units:?}");
        }
    }

    #[test]
    fn lengths_are_in_the_model_s_units() {
        let one = Scene::from_mesh(cuboid([0.0; 3], [0.0254, 0.0254, 0.0254]));
        for (units, word, side) in [
            (Units::Millimetres, "millimeter", "25.4"),
            (Units::Centimetres, "centimeter", "2.54"),
            (Units::Metres, "meter", "0.0254"),
            (Units::Inches, "inch", "1"),
            (Units::FeetInches, "inch", "1"),
        ] {
            let model = model_text(&write(&one, &WriteOptions { units, name: String::new() }).unwrap());
            assert!(model.contains(&format!("unit=\"{word}\"")), "{units:?}");
            assert!(model.contains(&format!("x=\"{side}\" y=\"{side}\" z=\"{side}\"")), "{units:?}: {model}");
        }
        // the default is millimetres
        let model = model_text(&ThreeMf.export(&cuboid([0.0; 3], [0.01; 3])).unwrap());
        assert!(model.contains("unit=\"millimeter\"") && model.contains("x=\"10\""), "{model}");
    }

    #[test]
    fn colours_are_base_materials_and_each_triangle_names_its_own() {
        let model = model_text(&write(&sample(), &WriteOptions::default()).unwrap());
        let doc = roxmltree::Document::parse(&model).unwrap();
        let bases = element(&doc, "base");
        let colours: Vec<&str> = bases.iter().map(|b| b.attribute("displaycolor").unwrap()).collect();
        assert_eq!(colours, ["#C7CCD6", "#C80000"], "Daedalus's grey for unpainted faces, then the red");
        let materials = element(&doc, "basematerials");
        assert_eq!(materials.len(), 1);
        let pid = materials[0].attribute("id").unwrap();
        let objects = element(&doc, "object");
        assert!(objects.iter().all(|o| o.attribute("pid") == Some(pid) && o.attribute("pindex") == Some("0")));
        // the loose box's top (its second face) is red: its two triangles say so, the rest take the object's grey
        let red: Vec<usize> = objects[0]
            .descendants()
            .filter(|n| n.has_tag_name((CORE, "triangle")))
            .enumerate()
            .filter(|(_, t)| t.attribute("p1").is_some())
            .map(|(i, t)| {
                assert_eq!((t.attribute("pid"), t.attribute("p1")), (Some(pid), Some("1")));
                i
            })
            .collect();
        assert_eq!(red, [2, 3]);
        // with nothing painted there are no colours at all
        let plain = model_text(&ThreeMf.export(&cuboid([0.0; 3], [0.01; 3])).unwrap());
        assert!(!plain.contains("basematerials") && !plain.contains("pid="), "{plain}");
    }

    #[test]
    fn a_mirrored_copy_is_an_object_of_its_own_still_facing_out() {
        let mut s = Scene::default();
        s.defs.push(definition("Wing", cuboid([0.0; 3], [0.03, 0.01, 0.002])));
        s.root.instances.push(placed(0, Xform::translation([0.01, 0.0, 0.0])));
        let mirror = Xform::reflection([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        s.root.instances.push(placed(0, mirror));
        let model = model_text(&write(&s, &WriteOptions::default()).unwrap());
        let doc = roxmltree::Document::parse(&model).unwrap();
        assert_eq!(element(&doc, "object").len(), 2);
        let items = element(&doc, "item");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].attribute("transform"), None, "written in place: no mirroring placement in the file");
        let back = printed(&model);
        let v = daedalus_core::inspect::signed_volume(&back) * 1e-9;
        assert!((v - 2.0 * 0.03 * 0.01 * 0.002).abs() < 1e-15, "both wings face out: {v}");
    }

    /// DAE-96: copies of a component in one paint share an object with that paint on its faces with none; one in another
    /// paint, or none, has its own.
    #[test]
    fn copies_in_one_paint_share_an_object_in_it() {
        let mut peg = cuboid([0.0; 3], [0.002, 0.003, 0.02]);
        peg.set_color(0, Some(Paint::from([255, 0, 0])));
        let mut s = Scene::default();
        s.defs.push(definition("Peg", peg));
        let blue = Paint::from([0, 0, 255]);
        let at = |x: f64, paint: Option<Paint>| Instance { paint, ..placed(0, Xform::translation([x, 0.0, 0.0])) };
        s.root.instances = vec![at(0.0, None), at(0.01, Some(blue)), at(0.02, Some(blue))];
        let (objects, items) = plan(&s, "Model");
        assert_eq!(objects.len(), 2);
        assert_eq!(items.iter().map(|i| i.object).collect::<Vec<_>>(), [0, 1, 1]);
        let colours = |o: &Object| (0..o.mesh.faces.len()).map(|f| o.mesh.color_of(f).map(|p| p.rgb)).collect::<Vec<_>>();
        assert_eq!(colours(&objects[0]), [Some([255, 0, 0]), None, None, None, None, None]);
        assert_eq!(
            colours(&objects[1]),
            [Some([255, 0, 0]), Some([0, 0, 255]), Some([0, 0, 255]), Some([0, 0, 255]), Some([0, 0, 255]), Some([0, 0, 255])]
        );
    }

    #[test]
    fn what_is_hidden_is_not_printed() {
        let mut s = sample();
        s.root.instances[2].hidden = true;
        s.root.mesh.set_hidden(1, true);
        let model = model_text(&write(&s, &WriteOptions::default()).unwrap());
        let doc = roxmltree::Document::parse(&model).unwrap();
        let names: Vec<&str> = element(&doc, "object").iter().map(|o| o.attribute("name").unwrap()).collect();
        assert_eq!(names, ["Model", "Peg"]);
        assert_eq!(element(&doc, "item").len(), 3);
        let loose = element(&doc, "object")[0].descendants().filter(|n| n.has_tag_name((CORE, "triangle"))).count();
        assert_eq!(loose, 10, "the hidden face's two triangles are gone");
    }

    #[test]
    fn names_are_written_as_xml_text() {
        let mut s = Scene::default();
        s.defs.push(definition("Nut & \"bolt\" <M6>", cuboid([0.0; 3], [0.01; 3])));
        s.root.instances.push(placed(0, Xform::IDENTITY));
        let model = model_text(&write(&s, &WriteOptions::default()).unwrap());
        let doc = roxmltree::Document::parse(&model).unwrap();
        assert_eq!(element(&doc, "object")[0].attribute("name"), Some("Nut & \"bolt\" <M6>"));
    }

    #[test]
    fn a_model_with_nothing_to_print_is_refused() {
        let mut lines = Mesh::new();
        let (a, b) = (lines.add_vertex([0.0; 3]), lines.add_vertex([1.0, 0.0, 0.0]));
        lines.lines.push([a, b]);
        for s in [Scene::default(), Scene::from_mesh(lines)] {
            let e = write(&s, &WriteOptions::default()).unwrap_err().to_string();
            assert!(e.contains("no faces"), "{e}");
        }
    }

    #[test]
    fn a_zip_archive_reads_back_part_for_part() {
        let big: Vec<u8> = (0..100_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect();
        let files: [(&str, &[u8]); 3] = [("a.txt", b"hello"), ("dir/empty", b""), ("big.bin", &big)];
        let bytes = zip(&files).unwrap();
        let back = unzip(&bytes);
        assert_eq!(back.len(), 3);
        for ((name, data), (n, d)) in files.iter().zip(&back) {
            assert_eq!((name, *data), (&n.as_str(), d.as_slice()));
        }
        // each part as it is, after its local header and before its entry in the directory
        let parts: usize = files.iter().map(|(n, d)| 30 + n.len() + d.len() + 46 + n.len()).sum();
        assert_eq!(bytes.len(), parts + 22);
    }

    #[test]
    fn a_part_s_crc_is_the_zip_format_s() {
        // the check values every CRC-32 of this kind gives
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
        assert_eq!(crc32(b""), 0);
    }
}
