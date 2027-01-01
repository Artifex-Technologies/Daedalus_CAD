//! PLY, the polygon file of the Stanford scans, from Paul Bourke's public description: a text header naming the elements
//! and their properties, then the data as text or binary (little or big endian). Vertices (`x y z`, with a colour
//! `red green blue` and a normal `nx ny nz` when the file has them) and faces (a list `vertex_indices`) are read; other
//! elements and properties are skipped. A face that comes back to a corner is cut there into the loops it makes, and a
//! loop of fewer than three corners is no face. A file with faces opens as a mesh ([`Ply`]), each face painted its own
//! colour or the mean of its corners' colours (a mesh keeps no normals); [`read_points`] reads the vertices as a point
//! cloud, which is what a file of points only is.

use crate::{IoError, MeshImporter};
use daedalus_core::scan::{paint_faces, PointCloud};
use daedalus_core::{Mesh, Paint};

/// PLY meshes. A file of points only is refused: it is a point cloud ([`read_points`]).
pub struct Ply;

impl MeshImporter for Ply {
    fn extensions(&self) -> &'static [&'static str] {
        &["ply"]
    }

    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        let ply = parse(bytes)?;
        if ply.faces.is_empty() && ply.face_records > 0 {
            return Err(IoError::Parse("the PLY file has no face with three different corners".into()));
        }
        if ply.faces.is_empty() {
            return Err(IoError::Unsupported(
                "the PLY file is a point cloud, with points but no faces, so it can't be opened as a model".into(),
            ));
        }
        let mut mesh = Mesh { positions: ply.cloud.positions, faces: ply.faces, ..Mesh::default() };
        if let Some(colours) = ply.face_colours {
            for (f, rgb) in colours.into_iter().enumerate() {
                mesh.set_color(f, Some(Paint::from(rgb)));
            }
        } else if let Some(colours) = ply.cloud.colours {
            paint_faces(&mut mesh, &colours);
        }
        Ok(mesh)
    }
}

/// Every vertex of a PLY file as a point cloud, with its colour and its normal (made unit length) when the file has them.
/// A file with a normal of no length (or not a number) among them gives none: they are estimated when needed. Faces are
/// left out.
pub fn read_points(bytes: &[u8]) -> Result<PointCloud, IoError> {
    Ok(parse(bytes)?.cloud)
}

/// A number's type in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Scalar {
    fn named(name: &str) -> Option<Scalar> {
        Some(match name {
            "char" | "int8" => Scalar::I8,
            "uchar" | "uint8" => Scalar::U8,
            "short" | "int16" => Scalar::I16,
            "ushort" | "uint16" => Scalar::U16,
            "int" | "int32" => Scalar::I32,
            "uint" | "uint32" => Scalar::U32,
            "float" | "float32" => Scalar::F32,
            "double" | "float64" => Scalar::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Scalar::I8 | Scalar::U8 => 1,
            Scalar::I16 | Scalar::U16 => 2,
            Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::F64 => 8,
        }
    }
}

/// A property of an element: one number, or a list of numbers after its count.
#[derive(Debug, Clone, Copy)]
enum Kind {
    One(Scalar),
    List { count: Scalar, item: Scalar },
}

struct Property {
    name: String,
    kind: Kind,
}

struct Element {
    name: String,
    count: usize,
    properties: Vec<Property>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Ascii,
    LittleEndian,
    BigEndian,
}

struct Header {
    format: Format,
    elements: Vec<Element>,
    /// Where the data starts.
    body: usize,
}

/// The byte-order mark some text editors start a UTF-8 file with.
const BOM: &[u8] = b"\xef\xbb\xbf";

fn header(bytes: &[u8]) -> Result<Header, IoError> {
    let bad = |what: String| IoError::Parse(format!("the start of the PLY file can't be read ({what})"));
    let first = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let (mut at, mut format, mut elements) = (first, None, Vec::<Element>::new());
    loop {
        let end = bytes[at..].iter().position(|&b| b == b'\n').map(|e| at + e).ok_or_else(|| bad("no end_header line".into()))?;
        let line = std::str::from_utf8(&bytes[at..end]).map_err(|_| bad("a line that isn't text".into()))?.trim();
        if at == first && line != "ply" {
            return Err(IoError::Parse("not a PLY file (its first line isn't \"ply\")".into()));
        }
        at = end + 1;
        let mut words = line.split_ascii_whitespace();
        let scalar = |w: Option<&str>| w.and_then(Scalar::named).ok_or_else(|| bad(format!("unknown type in \"{line}\"")));
        match words.next() {
            Some("format") => {
                format = Some(match words.next() {
                    Some("ascii") => Format::Ascii,
                    Some("binary_little_endian") => Format::LittleEndian,
                    Some("binary_big_endian") => Format::BigEndian,
                    _ => return Err(bad(format!("unknown format in \"{line}\""))),
                })
            }
            Some("element") => {
                let (Some(name), Some(Ok(count))) = (words.next(), words.next().map(str::parse)) else {
                    return Err(bad(format!("\"{line}\" names no element and count")));
                };
                elements.push(Element { name: name.into(), count, properties: Vec::new() });
            }
            Some("property") => {
                let element = elements.last_mut().ok_or_else(|| bad("a property before any element".into()))?;
                let kind = match words.next() {
                    Some("list") => Kind::List { count: scalar(words.next())?, item: scalar(words.next())? },
                    ty => Kind::One(scalar(ty)?),
                };
                let name = words.next().ok_or_else(|| bad(format!("\"{line}\" names no property")))?;
                element.properties.push(Property { name: name.into(), kind });
            }
            Some("end_header") => break,
            Some("ply" | "comment" | "obj_info") | None => {}
            Some(_) => return Err(bad(format!("unknown line \"{line}\""))),
        }
    }
    Ok(Header { format: format.ok_or_else(|| bad("no format line".into()))?, elements, body: at })
}

/// The numbers of a PLY file's data, one after another, read as the header's types say.
enum Body<'a> {
    Text(std::str::SplitAsciiWhitespace<'a>),
    Binary { bytes: &'a [u8], at: usize, big_endian: bool },
}

impl Body<'_> {
    fn next(&mut self, ty: Scalar) -> Result<f64, IoError> {
        let ended = || IoError::Parse("the PLY file is cut off".into());
        match self {
            Body::Text(words) => {
                let w = words.next().ok_or_else(ended)?;
                w.parse().map_err(|_| IoError::Parse(format!("the PLY file has {w} where a number should be")))
            }
            Body::Binary { bytes, at, big_endian } => {
                let size = ty.size();
                let mut b = [0u8; 8];
                b[..size].copy_from_slice(bytes.get(*at..*at + size).ok_or_else(ended)?);
                *at += size;
                if *big_endian {
                    b[..size].reverse();
                }
                let [b0, b1, b2, b3, ..] = b;
                Ok(match ty {
                    Scalar::I8 => f64::from(b0 as i8),
                    Scalar::U8 => f64::from(b0),
                    Scalar::I16 => f64::from(i16::from_le_bytes([b0, b1])),
                    Scalar::U16 => f64::from(u16::from_le_bytes([b0, b1])),
                    Scalar::I32 => f64::from(i32::from_le_bytes([b0, b1, b2, b3])),
                    Scalar::U32 => f64::from(u32::from_le_bytes([b0, b1, b2, b3])),
                    Scalar::F32 => f64::from(f32::from_le_bytes([b0, b1, b2, b3])),
                    Scalar::F64 => f64::from_le_bytes(b),
                })
            }
        }
    }

    /// A list's count, or one of its items as an index: a whole number from 0 up.
    fn whole(&mut self, ty: Scalar) -> Result<u32, IoError> {
        let x = self.next(ty)?;
        if x >= 0.0 && x <= f64::from(u32::MAX) && x.fract() == 0.0 {
            Ok(x as u32)
        } else {
            Err(IoError::Parse(format!("the PLY file has {x} where a whole number should be")))
        }
    }

    /// Reads past a property the reader does not keep.
    fn skip(&mut self, kind: Kind) -> Result<(), IoError> {
        match kind {
            Kind::One(ty) => self.next(ty).map(|_| ()),
            Kind::List { count, item } => (0..self.whole(count)?).try_for_each(|_| self.next(item).map(|_| ())),
        }
    }
}

/// A colour channel as a byte: an 8-bit number as it is, a 16-bit one scaled down, a floating one taken from 0 to 1.
fn channel(x: f64, ty: Scalar) -> u8 {
    let x = match ty {
        Scalar::F32 | Scalar::F64 => x * 255.0,
        Scalar::I16 | Scalar::U16 => x / 257.0,
        _ => x,
    };
    x.round().clamp(0.0, 255.0) as u8
}

/// Where a vertex property goes: 0 to 2 the position, 3 to 5 the normal, 6 to 8 the colour.
fn vertex_slot(name: &str) -> Option<usize> {
    Some(match name {
        "x" => 0,
        "y" => 1,
        "z" => 2,
        "nx" => 3,
        "ny" => 4,
        "nz" => 5,
        "red" | "diffuse_red" => 6,
        "green" | "diffuse_green" => 7,
        "blue" | "diffuse_blue" => 8,
        _ => return None,
    })
}

/// What a PLY file holds: its vertices, and its faces with their colours when they have their own.
struct Parsed {
    cloud: PointCloud,
    faces: Vec<Vec<u32>>,
    face_colours: Option<Vec<[u8; 3]>>,
    /// How many faces the file lists, those of fewer than three corners too.
    face_records: usize,
}

/// A face's corners cut into the loops they make where they come back to a corner (`0 1 2 0 3 4` is `0 1 2` and `0 3 4`,
/// `0 1 1 2` is `0 1 2`), each in its order, leaving out loops of fewer than three corners.
fn loops(corners: &[u32]) -> Vec<Vec<u32>> {
    let (mut open, mut out) = (Vec::new(), Vec::new());
    for &c in corners {
        match open.iter().position(|&o| o == c) {
            Some(at) => {
                let closed: Vec<u32> = std::iter::once(c).chain(open.drain(at + 1..)).collect();
                if closed.len() >= 3 {
                    out.push(closed);
                }
            }
            None => open.push(c),
        }
    }
    if open.len() >= 3 {
        out.push(open);
    }
    out
}

fn parse(bytes: &[u8]) -> Result<Parsed, IoError> {
    let h = header(bytes)?;
    let mut body = match h.format {
        Format::Ascii => Body::Text(
            std::str::from_utf8(&bytes[h.body..]).map_err(|_| IoError::Parse("the PLY data isn't text".into()))?.split_ascii_whitespace(),
        ),
        f => Body::Binary { bytes, at: h.body, big_endian: f == Format::BigEndian },
    };
    let mut cloud = PointCloud::default();
    let (mut faces, mut face_colours, mut face_records) = (Vec::new(), None, 0);
    for el in &h.elements {
        match el.name.as_str() {
            "vertex" => {
                let slots: Vec<Option<usize>> =
                    el.properties.iter().map(|p| vertex_slot(&p.name).filter(|_| matches!(p.kind, Kind::One(_)))).collect();
                let mut types = [None; 9];
                for (p, slot) in el.properties.iter().zip(&slots) {
                    if let (Some(s), Kind::One(ty)) = (slot, p.kind) {
                        types[*s] = Some(ty);
                    }
                }
                let has = |from: usize| types[from..from + 3].iter().all(Option::is_some);
                if !has(0) {
                    return Err(IoError::Parse("the PLY vertices have no x, y and z".into()));
                }
                let colour_types = [6, 7, 8].map(|s| types[s].unwrap_or(Scalar::U8));
                // nothing is set aside by the header's count: a count larger than the data is refused when the data ends
                let mut normals = has(3).then(Vec::new);
                let mut colours = has(6).then(Vec::new);
                for _ in 0..el.count {
                    let mut v = [0.0; 9];
                    for (p, slot) in el.properties.iter().zip(&slots) {
                        match (p.kind, slot) {
                            (Kind::One(ty), Some(s)) => v[*s] = body.next(ty)?,
                            (kind, _) => body.skip(kind)?,
                        }
                    }
                    cloud.positions.push([v[0], v[1], v[2]]);
                    if let Some(n) = &mut normals {
                        let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
                        n.push([v[3] / len, v[4] / len, v[5] / len]);
                    }
                    if let Some(c) = &mut colours {
                        c.push([0, 1, 2].map(|k| channel(v[6 + k], colour_types[k])));
                    }
                }
                // a normal of no length, or one that is not a number, is no normal: the others are dropped with it
                cloud.normals = normals.filter(|n| n.iter().flatten().all(|c| c.is_finite()));
                cloud.colours = colours;
            }
            "face" => {
                let list = el
                    .properties
                    .iter()
                    .position(|p| matches!(p.name.as_str(), "vertex_indices" | "vertex_index") && matches!(p.kind, Kind::List { .. }))
                    .ok_or_else(|| IoError::Parse("the PLY faces have no vertex_indices list".into()))?;
                let slots: Vec<Option<usize>> = el
                    .properties
                    .iter()
                    .map(|p| match (p.name.as_str(), p.kind) {
                        ("red", Kind::One(_)) => Some(0),
                        ("green", Kind::One(_)) => Some(1),
                        ("blue", Kind::One(_)) => Some(2),
                        _ => None,
                    })
                    .collect();
                let mut colours = (0..3).all(|k| slots.contains(&Some(k))).then(Vec::new);
                for _ in 0..el.count {
                    let (mut corners, mut rgb) = (Vec::new(), [0u8; 3]);
                    for (i, p) in el.properties.iter().enumerate() {
                        match (p.kind, slots[i]) {
                            (Kind::List { count, item }, _) if i == list => {
                                corners = (0..body.whole(count)?).map(|_| body.whole(item)).collect::<Result<_, _>>()?
                            }
                            (Kind::One(ty), Some(k)) => rgb[k] = channel(body.next(ty)?, ty),
                            (kind, _) => body.skip(kind)?,
                        }
                    }
                    for face in loops(&corners) {
                        faces.push(face);
                        if let Some(c) = &mut colours {
                            c.push(rgb);
                        }
                    }
                }
                face_colours = colours;
                face_records += el.count;
            }
            _ => {
                for _ in 0..el.count {
                    for p in &el.properties {
                        body.skip(p.kind)?;
                    }
                }
            }
        }
    }
    let n = cloud.positions.len();
    if let Some(&i) = faces.iter().flatten().find(|&&i| i as usize >= n) {
        return Err(IoError::Parse(format!("a face in the PLY file uses vertex {i}, but there are only {n}")));
    }
    if !cloud.positions.iter().flatten().all(|c| c.is_finite()) {
        return Err(IoError::Parse("a point in the file isn't a valid number".into()));
    }
    Ok(Parsed { cloud, faces, face_colours, face_records })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small PLY file, as text and as the numbers each line holds with their types: four vertices with a colour, a
    /// normal (two of them too long), a confidence, a flag, a quality and a list of tags the reader skips; three faces with
    /// flags it skips (the second with its last corner twice, the third with two corners only, which is no face); an edge
    /// it skips. Every type of number is in it.
    fn sample(format: &str) -> (String, Vec<Vec<(Scalar, f64)>>) {
        let header = format!(
            "ply\nformat {format} 1.0\ncomment made by hand\nelement vertex 4\nproperty float x\nproperty float y\nproperty double z\n\
             property uchar red\nproperty uchar green\nproperty uchar blue\nproperty float nx\nproperty float ny\nproperty float nz\n\
             property float confidence\nproperty char flag\nproperty ushort quality\nproperty list uchar short tags\n\
             element face 3\nproperty list ushort uint vertex_indices\nproperty uchar flags\n\
             element edge 1\nproperty int vertex1\nproperty int vertex2\nend_header\n"
        );
        use Scalar::*;
        let vertex = |p: [f64; 3], rgb: [f64; 3], n: [f64; 3], tags: &[f64]| {
            let mut v = vec![(F32, p[0]), (F32, p[1]), (F64, p[2])];
            v.extend(rgb.map(|c| (U8, c)));
            v.extend(n.map(|c| (F32, c)));
            v.extend([(F32, 0.5), (I8, -5.0), (U16, 60000.0)]);
            v.push((U8, tags.len() as f64));
            v.extend(tags.iter().map(|&t| (I16, t)));
            v
        };
        let face = |corners: &[f64]| {
            let mut f = vec![(U16, corners.len() as f64)];
            f.extend(corners.iter().map(|&c| (U32, c)));
            f.push((U8, 7.0));
            f
        };
        let lines = vec![
            vertex([0.0, 0.0, 0.0], [255.0, 0.0, 0.0], [0.0, 0.0, 2.0], &[-3.0, 4.0]),
            vertex([1.5, 0.0, 0.0], [0.0, 255.0, 0.0], [0.0, 0.0, 1.0], &[]),
            vertex([1.5, 1.0, -0.25], [0.0, 0.0, 255.0], [0.0, 3.0, 4.0], &[9.0]),
            vertex([0.0, 1.0, 0.0], [255.0, 255.0, 255.0], [0.0, 0.0, 1.0], &[]),
            face(&[0.0, 1.0, 2.0]),
            face(&[0.0, 2.0, 3.0, 3.0]),
            face(&[1.0, 1.0, 2.0]),
            vec![(I32, 0.0), (I32, 1.0)],
        ];
        (header, lines)
    }

    fn ascii() -> Vec<u8> {
        let (header, lines) = sample("ascii");
        let body: String = lines.iter().map(|l| l.iter().map(|(_, x)| x.to_string()).collect::<Vec<_>>().join(" ") + "\n").collect();
        (header + &body).into_bytes()
    }

    /// A number as the bytes of its type, in the byte order asked for.
    fn encode(ty: Scalar, x: f64, big_endian: bool) -> Vec<u8> {
        let mut b = match ty {
            Scalar::I8 => (x as i8).to_le_bytes().to_vec(),
            Scalar::U8 => (x as u8).to_le_bytes().to_vec(),
            Scalar::I16 => (x as i16).to_le_bytes().to_vec(),
            Scalar::U16 => (x as u16).to_le_bytes().to_vec(),
            Scalar::I32 => (x as i32).to_le_bytes().to_vec(),
            Scalar::U32 => (x as u32).to_le_bytes().to_vec(),
            Scalar::F32 => (x as f32).to_le_bytes().to_vec(),
            Scalar::F64 => x.to_le_bytes().to_vec(),
        };
        if big_endian {
            b.reverse();
        }
        b
    }

    fn binary(big_endian: bool) -> Vec<u8> {
        let (header, lines) = sample(if big_endian { "binary_big_endian" } else { "binary_little_endian" });
        let mut out = header.into_bytes();
        for &(ty, x) in lines.iter().flatten() {
            out.extend(encode(ty, x, big_endian));
        }
        out
    }

    #[test]
    fn a_ply_with_faces_opens_as_a_mesh_painted_its_corners_colours() {
        let mesh = Ply.import(&ascii()).unwrap();
        assert_eq!(mesh.positions, vec![[0.0, 0.0, 0.0], [1.5, 0.0, 0.0], [1.5, 1.0, -0.25], [0.0, 1.0, 0.0]]);
        assert_eq!(mesh.faces, vec![vec![0, 1, 2], vec![0, 2, 3]], "the repeated corner is one, the face of two corners none");
        // red, green and blue make grey; red, blue and white (255 + 0 + 255) / 3 = 170 red, 85 green, 170 blue
        assert_eq!(mesh.color_of(0), Some(Paint::from([85, 85, 85])));
        assert_eq!(mesh.color_of(1), Some(Paint::from([170, 85, 170])));
    }

    #[test]
    fn binary_ply_little_and_big_endian_reads_as_the_text_does() {
        let text = Ply.import(&ascii()).unwrap();
        for big_endian in [false, true] {
            let bytes = binary(big_endian);
            assert_eq!(Ply.import(&bytes).unwrap(), text, "big endian: {big_endian}");
            assert_eq!(read_points(&bytes).unwrap(), read_points(&ascii()).unwrap(), "big endian: {big_endian}");
        }
    }

    #[test]
    fn binary_numbers_of_every_type_read_in_either_byte_order() {
        use Scalar::*;
        let cases: [(&str, Scalar, [f64; 3]); 8] = [
            ("char", I8, [-100.0, 0.0, 127.0]),
            ("uchar", U8, [0.0, 1.0, 255.0]),
            ("short", I16, [-300.0, 258.0, 32767.0]),
            ("ushort", U16, [258.0, 0.0, 65535.0]),
            ("int", I32, [-70000.0, 66051.0, 2147483647.0]),
            ("uint", U32, [3e9, 66051.0, 0.0]),
            ("float", F32, [-1.25, 0.5, 1e6]),
            ("double", F64, [-1.25, 0.1, 1e300]),
        ];
        for (name, ty, p) in cases {
            for big_endian in [false, true] {
                let order = if big_endian { "binary_big_endian" } else { "binary_little_endian" };
                let mut bytes = format!(
                    "ply\nformat {order} 1.0\nelement vertex 1\nproperty {name} x\nproperty {name} y\nproperty {name} z\nend_header\n"
                )
                .into_bytes();
                for x in p {
                    bytes.extend(encode(ty, x, big_endian));
                }
                assert_eq!(read_points(&bytes).unwrap().positions, vec![p], "{name}, {order}");
            }
        }
    }

    #[test]
    fn a_byte_order_mark_before_the_header_is_skipped() {
        let mut bytes = BOM.to_vec();
        bytes.extend(ascii());
        assert_eq!(read_points(&bytes).unwrap(), read_points(&ascii()).unwrap());
        assert_eq!(Ply.import(&bytes).unwrap(), Ply.import(&ascii()).unwrap());
    }

    #[test]
    fn a_normal_of_no_length_leaves_the_cloud_without_normals() {
        let ply = |second: &str| {
            let text = format!(
                "ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\n\
                 property float nx\nproperty float ny\nproperty float nz\nend_header\n0 0 0 0 0 1\n1 0 0 {second}\n"
            );
            read_points(text.as_bytes()).unwrap()
        };
        assert_eq!(ply("0 0 2").normals, Some(vec![[0.0, 0.0, 1.0]; 2]));
        for second in ["0 0 0", "nan 0 1", "inf 0 1"] {
            let cloud = ply(second);
            assert_eq!(cloud.positions, vec![[0.0; 3], [1.0, 0.0, 0.0]], "the points are kept");
            assert_eq!(cloud.normals, None, "a normal of {second} is no normal: they are estimated when needed");
        }
    }

    #[test]
    fn a_face_that_comes_back_to_a_corner_is_cut_into_its_loops() {
        let ply = |faces: &[&str]| {
            let mut text = format!(
                "ply\nformat ascii 1.0\nelement vertex 5\nproperty float x\nproperty float y\nproperty float z\n\
                 element face {}\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n-1 0 0\n",
                faces.len()
            );
            for f in faces {
                text += f;
                text += "\n";
            }
            Ply.import(text.as_bytes())
        };
        let mesh = ply(&["6 0 1 2 0 3 4", "4 0 1 0 2", "5 1 1 2 3 1"]).unwrap();
        assert_eq!(mesh.faces, vec![vec![0, 1, 2], vec![0, 3, 4], vec![1, 2, 3]], "a spike of no area is no face");
        let Err(IoError::Parse(e)) = ply(&["3 0 0 1", "4 0 1 0 2"]) else { panic!("faces of fewer than three corners are none") };
        assert!(e.contains("the PLY file has no face with three different corners"), "{e}");
    }

    #[test]
    fn a_plys_vertices_are_a_point_cloud_with_colours_and_unit_normals() {
        let cloud = read_points(&ascii()).unwrap();
        assert_eq!(cloud.len(), 4);
        assert_eq!(cloud.positions[2], [1.5, 1.0, -0.25]);
        assert_eq!(cloud.colours, Some(vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]]));
        let normals = cloud.normals.unwrap();
        assert_eq!(normals[0], [0.0, 0.0, 1.0], "made unit length");
        assert!((normals[2][1] - 0.6).abs() < 1e-6 && (normals[2][2] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn a_ply_of_points_only_is_a_point_cloud_not_a_mesh() {
        let text = "ply\r\nformat ascii 1.0\r\nelement vertex 2\r\nproperty float x\r\nproperty float y\r\nproperty float z\r\nend_header\r\n1 2 3\r\n4 5 6\r\n";
        let cloud = read_points(text.as_bytes()).unwrap();
        assert_eq!(cloud, PointCloud::new(vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]), "no colours or normals: the file has none");
        let Err(IoError::Unsupported(e)) = Ply.import(text.as_bytes()) else { panic!("a point cloud is not a mesh") };
        assert!(e.contains("point cloud"), "{e}");
    }

    #[test]
    fn colours_of_other_types_are_scaled_to_bytes() {
        let ply = |ty: &str, values: &str| {
            let text = format!(
                "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\n\
                 property {ty} red\nproperty {ty} green\nproperty {ty} blue\nend_header\n0 0 0 {values}\n"
            );
            read_points(text.as_bytes()).unwrap().colours.unwrap()[0]
        };
        assert_eq!(ply("float", "1 0.5 0"), [255, 128, 0], "floating colours run from 0 to 1");
        assert_eq!(ply("ushort", "65535 32896 0"), [255, 128, 0], "16-bit colours run to 65535");
        assert_eq!(ply("uchar", "255 128 0"), [255, 128, 0]);
    }

    #[test]
    fn faces_with_their_own_colour_are_painted_it() {
        let text = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\n\
                    property uchar red\nproperty uchar green\nproperty uchar blue\nelement face 1\n\
                    property list uchar uint vertex_index\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n\
                    0 0 0 255 255 255\n1 0 0 255 255 255\n0 1 0 255 255 255\n3 0 1 2 10 20 30\n";
        assert_eq!(Ply.import(text.as_bytes()).unwrap().color_of(0), Some(Paint::from([10, 20, 30])));
    }

    #[test]
    fn a_broken_ply_is_refused_with_the_reason() {
        let ok = String::from_utf8(ascii()).unwrap();
        let refused = |bytes: &[u8], why: &str| {
            let e = read_points(bytes).err().unwrap_or_else(|| panic!("refused: {why}")).to_string();
            assert!(e.contains(why), "{e} does not say {why}");
        };
        refused(b"solid cube\n", "not a PLY file");
        refused(ok.split("end_header").next().unwrap().as_bytes(), "no end_header");
        refused(ok.replace("format ascii", "format utf16").as_bytes(), "unknown format");
        refused(ok.replace("property float x", "property quad x").as_bytes(), "unknown type");
        refused(ok.replace("property float x\n", "").as_bytes(), "no x, y and z");
        refused(ok.replace("element vertex 4", "element vertex 5").as_bytes(), "is cut off");
        refused(ok.replace("\n3 0 1 2 7", "\n3 0 1 9 7").as_bytes(), "uses vertex 9, but there are only 4");
        refused(ok.replace("\n0 0 0 255", "\nnan 0 0 255").as_bytes(), "isn't a valid number");
        refused(ok.replace("\n0 0 0 255", "\nzero 0 0 255").as_bytes(), "where a number should be");
        refused(ok.replace("\n3 0 1 2 7", "\n-3 0 1 2 7").as_bytes(), "where a whole number should be");
        let bytes = binary(false);
        refused(&bytes[..bytes.len() - 3], "is cut off");
    }
}
