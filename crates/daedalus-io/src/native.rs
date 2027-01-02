//! `.ddls` (named `.daedalus` until 2026-11-08; those still open, and save back to their own name): Daedalus's own file, the
//! one format that keeps everything. Plain UTF-8 text, so it is readable, diffable and survives a version-control merge:
//!
//! ```text
//! daedalus 5
//! # anything after # is a comment (outside "quotes")
//! v 0 0 0          one line per vertex: x y z (metres)
//! f 0 1 2 3        one line per face: vertex indices, counter-clockwise seen from outside
//! h 4 7 6 5        a hole in the face above (a window in a wall): its vertices the other way round (version 4)
//! c 2 200 80 40 0   ... and a texture's number after the colour (version 4)
//! texture "Brick" "/path/brick.jpg" 1.2 0.8   a texture: name, image file, a tile's width and height in metres (version 4)
//! l 0 4            a loose line (version 2)
//! s 0 1            a hidden seam: a face edge not drawn (version 2)
//! c 2 200 80 40    face 2 painted red, green, blue (version 2)
//! i 0 1 0 0 2  0 1 0 0  0 0 1 0     an instance of definition 0: three rows of its transform (version 3); "hidden" after the
//!                                   twelve numbers when it is hidden (version 8)
//! fid 2 4071                        face 2's identity, which stays with the face through edits (version 12; a file without
//!                                   them gets new ones on opening)
//! hf 2                              face 2 is hidden (version 8)
//! he 0 1                            the edge or loose line between vertices 0 and 1 is hidden (version 8)
//! layer "Walls" [off] [R G B]       the top of the file: a layer after Layer0, and "off" when it's turned off (version 11);
//!                                   the layers are numbered from 1 in the order they appear; "layer0 off" switches Layer0 off;
//!                                   red, green, blue: its colour with Colour by Layer, written when it is not the one a layer
//!                                   made in its place gets (version 13; "layer0 200 80 40" for Layer0's)
//! lf 2 1                            face 2 is on layer 1 (version 11; faces not listed are on Layer0)
//! le 0 1 1                          the edge or loose line between vertices 0 and 1 is on layer 1 (version 11)
//!                                   an instance may end with "layer 1" after its "hidden" (version 11), then with
//!                                   "paint 200 80 40", its paint (Paint Bucket on a group or component), and a texture's
//!                                   number when it has one (version 15)
//! ce 0 1 200 80 40                  the edge or loose line between vertices 0 and 1 has its own colour: red, green, blue
//!                                   (version 14; edges not listed have the default edge colour)
//! page "Front" shaded 0 0 0 10 0.3 0.7 0 1 2   a saved scene (version 11): name, face style, the camera's target x y z,
//!                                   distance, yaw, pitch, 1 when parallel, 1 when back edges are drawn, then the layers it
//!                                   switches off
//! def "Group#1" group               a definition: its own v, f, l, s, c, i lines up to "end" (version 3); a component
//!                                   may add "glue" and "cut" (glued to faces, cutting an opening in the one it is on)
//! attr "LenX" "=Width*2" "Width"    inside a definition: a Dynamic Components attribute, its value or formula, and (for one
//!                                   the user may change) its label in Component Options (version 5)
//! part "{...}"                      inside a definition: the exact part it stands for (a sheet-metal part), as its own text
//!                                   (version 6); the definition's v and f lines are that part's faces
//! end
//! units in                          the units its lengths are shown in, when not metres (version 7; a file of version 7 or later
//!                                   without the line is in metres; an older one keeps the units already shown)
//! guide line 0 0 0 1 0 0            notes (version 3): guide point x y z, guide line x y z dx dy dz,
//! dim 0 0 0 1 0 0 0 -0.3 0          dim a b offset, text point at "words", section point normal on|off (one line each, one on at most;
//!                                   inside a definition, before its "end", a section plane placed in it, in its coordinates,
//!                                   cutting only what is inside it: version 16),
//! axes 0 0 0 1 0 0 0 1 0 0 0 1      axes origin red green blue
//! screentext 0.5 0.1 "words"       screen text: fixed to the view, its centre as fractions of its width and height from the top left,
//!                                   tied to no point of the model (version 10)
//! stress "text"                    one line of a saved Stress Test study and its results, in the order written (version 9);
//!                                   the viewer writes and reads what the lines say, this format only keeps them
//! ```
//!
//! The first line names the format and its version. A reader refuses a newer version instead of guessing, and keeps working for
//! every older one. Coordinates are written with enough digits to come back bit-identical (Rust's shortest round-trip form).
//! Vertex numbers count from 0 in each block (the top level, each definition). Definitions are numbered in the order they
//! appear. A file is written in the oldest version that holds everything in it.

use crate::{IoError, MeshExporter, MeshImporter};
use daedalus_core::scene::{
    layer_color, Axes, Context, Definition, Dimension, Guide, Instance, Label, Layer, Page, PageCamera, Scene, ScreenText, Section,
    Texture, Xform,
};
use daedalus_core::units::Units;
use daedalus_core::{Mesh, Paint};

/// Version 2 added loose lines, seams and colours; version 3 groups and components (`def`, `i`) and notes; 7 the units; 8 what is
/// hidden (`hf`, `he`, an instance's `hidden`); 9 the Stress Test (`stress`); 10 screen text (`screentext`); 11 layers and saved
/// scenes (`layer`, `lf`, `le`, `page`); 12 the faces' identities (`fid`); 13 the layers' colours; 14 the edges' colours
/// (`ce`); 15 an instance's paint; 16 section planes inside a definition.
pub const VERSION: u32 = 16;
const MAGIC: &str = "daedalus";

pub struct Native;

/// A line's words, with "quoted text" as one word (`\"` and `\\` inside); `#` outside quotes ends the line.
fn words(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' {
            break;
        } else if c == '"' {
            chars.next();
            let mut w = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some('n') => w.push('\n'),
                        Some(e) => w.push(e),
                        None => return Err("a \\ at the end of the line".into()),
                    },
                    Some(ch) => w.push(ch),
                    None => return Err("text in quotes isn't closed".into()),
                }
            }
            out.push(w);
        } else {
            let mut w = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '#' {
                    break;
                }
                w.push(ch);
                chars.next();
            }
            out.push(w);
        }
    }
    Ok(out)
}

fn quote(t: &str) -> String {
    let mut s = String::from("\"");
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn numbers(parts: &[String], n: usize, what: &str, line: usize) -> Result<Vec<f64>, IoError> {
    let c: Vec<f64> =
        parts.iter().map(|p| p.parse::<f64>()).collect::<Result<_, _>>().map_err(|_| IoError::Parse(format!("line {line}: {what}")))?;
    if c.len() != n {
        return Err(IoError::Parse(format!("line {line}: {what}")));
    }
    if c.iter().any(|x| !x.is_finite()) {
        return Err(IoError::Parse(format!("line {line}: not a valid number")));
    }
    Ok(c)
}

fn indices(parts: &[String], what: &str, line: usize) -> Result<Vec<u32>, IoError> {
    parts.iter().map(|p| p.parse::<u32>()).collect::<Result<_, _>>().map_err(|_| IoError::Parse(format!("line {line}: {what}")))
}

fn p3(c: &[f64]) -> [f64; 3] {
    [c[0], c[1], c[2]]
}

/// What a `layer` or `layer0` line says after the name: whether the layer is shown ("off" when not), and its colour (red,
/// green, blue since version 13; the colour layer number `i` is given when the line has none).
fn layer_words(rest: &[String], version: u32, i: usize, line: usize, what: &str) -> Result<(bool, [u8; 3]), IoError> {
    let (visible, rgb) = match rest.split_first() {
        Some((w, more)) if w == "off" => (false, more),
        _ => (true, rest),
    };
    let color = match rgb {
        [] => layer_color(i),
        [_, _, _] if version >= 13 => match indices(rgb, what, line)?[..] {
            [r, g, b] if r.max(g).max(b) <= 255 => [r as u8, g as u8, b as u8],
            _ => return Err(IoError::Parse(format!("line {line}: a color is over 255"))),
        },
        _ => return Err(IoError::Parse(format!("line {line}: {what}"))),
    };
    Ok((visible, color))
}

/// Reads a whole `.daedalus` file: geometry, groups and components, notes.
pub fn read_scene(bytes: &[u8]) -> Result<Scene, IoError> {
    read_scene_units(bytes).map(|(s, _)| s)
}

/// [`read_scene`], and the units the file was saved in (None for a file older than version 7, which does not say).
pub fn read_scene_units(bytes: &[u8]) -> Result<(Scene, Option<Units>), IoError> {
    let text = std::str::from_utf8(bytes).map_err(|_| IoError::Parse("the file isn't UTF-8 text".into()))?;
    let mut lines = Vec::new();
    for (i, l) in text.lines().enumerate() {
        let w = words(l).map_err(|e| IoError::Parse(format!("line {}: {e}", i + 1)))?;
        if !w.is_empty() {
            lines.push((i + 1, w));
        }
    }
    let mut lines = lines.into_iter();
    let (_, head) = lines.next().ok_or_else(|| IoError::Parse("the file is empty".into()))?;
    if head.first().map(String::as_str) != Some(MAGIC) {
        return Err(IoError::Parse("it isn't a Daedalus model".into()));
    }
    let version: u32 = head.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| IoError::Parse("the first line has no version".into()))?;
    if version > VERSION {
        return Err(IoError::Unsupported(format!(
            "it was made by a newer version of Daedalus (file version {version}, and this one opens up to {VERSION})"
        )));
    }
    let mut scene = Scene::default();
    let mut units = None;
    // the block being read: None the top level, Some(d) definition d
    let mut block: Option<usize> = None;
    for (n, w) in lines {
        let kind = w[0].as_str();
        let rest = &w[1..];
        let v2 = version >= 2;
        let v3 = version >= 3;
        let v4 = version >= 4;
        let ctx: &mut Context = match block {
            None => &mut scene.root,
            Some(d) => &mut scene.defs[d].ctx,
        };
        let mesh = &mut ctx.mesh;
        match kind {
            "v" => {
                let c = numbers(rest, 3, "a vertex needs three numbers", n)?;
                mesh.add_vertex(p3(&c));
            }
            "f" => {
                let idx = indices(rest, "a face lists vertex numbers", n)?;
                if idx.len() < 3 {
                    return Err(IoError::Parse(format!("line {n}: a face needs at least three vertices")));
                }
                if let Some(bad) = idx.iter().find(|&&i| i as usize >= mesh.positions.len()) {
                    return Err(IoError::Parse(format!("line {n}: vertex {bad} isn't defined above")));
                }
                mesh.add_face(idx);
            }
            "h" if v4 => {
                let idx = indices(rest, "a hole lists vertex numbers", n)?;
                if idx.len() < 3 || mesh.faces.is_empty() {
                    return Err(IoError::Parse(format!("line {n}: a hole needs three vertices and a face above it")));
                }
                if let Some(bad) = idx.iter().find(|&&i| i as usize >= mesh.positions.len()) {
                    return Err(IoError::Parse(format!("line {n}: vertex {bad} isn't defined above")));
                }
                let f = mesh.faces.len() - 1;
                let mut holes = mesh.holes_of(f).to_vec();
                holes.push(idx);
                mesh.set_holes(f, holes);
            }
            "l" | "s" if v2 => {
                let idx = indices(rest, "a line lists two vertex numbers", n)?;
                let [a, b] = idx[..] else { return Err(IoError::Parse(format!("line {n}: a line lists two vertex numbers"))) };
                if a.max(b) as usize >= mesh.positions.len() {
                    return Err(IoError::Parse(format!("line {n}: vertex {} isn't defined above", a.max(b))));
                }
                if kind == "l" {
                    mesh.lines.push([a, b])
                } else {
                    mesh.seams.push([a, b])
                }
            }
            "c" if v2 => {
                let v = indices(rest, "a color is a face number and red, green, blue", n)?;
                // a texture's number may follow (version 4)
                let (f, r, g, b, t) = match v[..] {
                    [f, r, g, b] => (f, r, g, b, None),
                    [f, r, g, b, t] if version >= 4 => (f, r, g, b, Some(t)),
                    _ => return Err(IoError::Parse(format!("line {n}: a color is a face number and red, green, blue"))),
                };
                if f as usize >= mesh.faces.len() || r.max(g).max(b) > 255 || t.is_some_and(|t| t > u16::MAX as u32) {
                    return Err(IoError::Parse(format!("line {n}: face {f} isn't defined above, or a color is over 255")));
                }
                mesh.set_color(f as usize, Some(Paint { rgb: [r as u8, g as u8, b as u8], texture: t.map(|t| t as u16) }));
            }
            "hf" if version >= 8 => {
                let idx = indices(rest, "a hidden face is a face number", n)?;
                let [f] = idx[..] else { return Err(IoError::Parse(format!("line {n}: a hidden face is a face number"))) };
                if f as usize >= mesh.faces.len() {
                    return Err(IoError::Parse(format!("line {n}: face {f} isn't defined above")));
                }
                mesh.set_hidden(f as usize, true);
            }
            "fid" if version >= 12 => {
                let bad = || IoError::Parse(format!("line {n}: a face's identity is a face number and a number"));
                let [f, id] = rest else { return Err(bad()) };
                let (f, id): (usize, u64) = (f.parse().map_err(|_| bad())?, id.parse().map_err(|_| bad())?);
                if f >= mesh.faces.len() || id == 0 {
                    return Err(IoError::Parse(format!("line {n}: face {f} isn't defined above, or its identity is 0")));
                }
                mesh.set_face_id(f, id);
            }
            "he" if version >= 8 => {
                let idx = indices(rest, "a hidden edge lists two vertex numbers", n)?;
                let [a, b] = idx[..] else { return Err(IoError::Parse(format!("line {n}: a hidden edge lists two vertex numbers"))) };
                if a.max(b) as usize >= mesh.positions.len() {
                    return Err(IoError::Parse(format!("line {n}: vertex {} isn't defined above", a.max(b))));
                }
                mesh.set_edge_hidden(a, b, true);
            }
            "layer" if version >= 11 && block.is_none() => {
                let (name, more) = rest.split_first().ok_or_else(|| IoError::Parse(format!("line {n}: a layer needs a name")))?;
                let what = "a layer is a name, \"off\" when it's turned off, and its color";
                let (visible, color) = layer_words(more, version, scene.layers.len(), n, what)?;
                scene.layers.push(Layer { name: name.clone(), visible, color });
            }
            "layer0" if version >= 11 && block.is_none() => {
                if rest.is_empty() {
                    return Err(IoError::Parse(format!("line {n}: layer0 is \"off\", its color, or both")));
                }
                let (visible, color) = layer_words(rest, version, 0, n, "layer0 is \"off\", its color, or both")?;
                scene.layers[0].visible = visible;
                scene.layers[0].color = color;
            }
            "lf" if version >= 11 => {
                let idx = indices(rest, "a face's layer is a face number and a layer number", n)?;
                let [f, l] = idx[..] else {
                    return Err(IoError::Parse(format!("line {n}: a face's layer is a face number and a layer number")));
                };
                if f as usize >= mesh.faces.len() || l > u16::MAX as u32 {
                    return Err(IoError::Parse(format!("line {n}: face {f} isn't defined above")));
                }
                mesh.set_layer(f as usize, l as u16);
            }
            "le" if version >= 11 => {
                let idx = indices(rest, "an edge's layer is two vertex numbers and a layer number", n)?;
                let [a, b, l] = idx[..] else {
                    return Err(IoError::Parse(format!("line {n}: an edge's layer is two vertex numbers and a layer number")));
                };
                if a.max(b) as usize >= mesh.positions.len() || l > u16::MAX as u32 {
                    return Err(IoError::Parse(format!("line {n}: vertex {} isn't defined above", a.max(b))));
                }
                mesh.set_edge_layer(a, b, l as u16);
            }
            "ce" if version >= 14 => {
                let what = "an edge's color is two vertex numbers and red, green, blue";
                let idx = indices(rest, what, n)?;
                let [a, b, r, g, bl] = idx[..] else { return Err(IoError::Parse(format!("line {n}: {what}"))) };
                if a.max(b) as usize >= mesh.positions.len() || r.max(g).max(bl) > 255 {
                    return Err(IoError::Parse(format!("line {n}: vertex {} isn't defined above, or a color is over 255", a.max(b))));
                }
                // listed as read (a file may list thousands); an edge listed twice takes its last colour, below
                mesh.edge_colors.push(([a.min(b), a.max(b)], [r as u8, g as u8, bl as u8]));
            }
            "page" if version >= 11 && block.is_none() => {
                let what = "a scene is a name, a style, the camera and the layers it switches off";
                if rest.len() < 10 {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(&rest[2..8], 6, what, n)?;
                let flag = |w: &str| match w {
                    "0" => Ok(false),
                    "1" => Ok(true),
                    _ => Err(IoError::Parse(format!("line {n}: {what}"))),
                };
                let layers_off = indices(&rest[10..], what, n)?
                    .into_iter()
                    .map(|l| u16::try_from(l).map_err(|_| IoError::Parse(format!("line {n}: {what}"))))
                    .collect::<Result<Vec<_>, _>>()?;
                scene.pages.push(Page {
                    name: rest[0].clone(),
                    style: rest[1].clone(),
                    camera: PageCamera { target: p3(&c), distance: c[3], yaw: c[4], pitch: c[5], ortho: flag(&rest[8])? },
                    back_edges: flag(&rest[9])?,
                    layers_off,
                });
            }
            "i" if v3 => {
                let what = "an instance is a definition number and twelve numbers";
                let def: usize = rest.first().and_then(|d| d.parse().ok()).ok_or_else(|| IoError::Parse(format!("line {n}: {what}")))?;
                let (nums, extra) = rest[1..].split_at(rest.len().saturating_sub(1).min(12));
                let mut hidden = false;
                let mut layer = 0u16;
                let mut paint = None;
                if version >= 8 {
                    let mut it = extra.iter().peekable();
                    while let Some(w) = it.next() {
                        match w.as_str() {
                            "hidden" => hidden = true,
                            "layer" if version >= 11 => {
                                layer = it
                                    .next()
                                    .and_then(|l| l.parse().ok())
                                    .ok_or_else(|| IoError::Parse(format!("line {n}: a layer is a number")))?;
                            }
                            "paint" if version >= 15 => {
                                // red, green, blue, and a texture's number when one follows
                                let said = "an instance's paint is red, green, blue and maybe a texture's number";
                                let rgb: Vec<u32> = (0..3).map_while(|_| it.next().and_then(|c| c.parse().ok())).collect();
                                let [r, g, b] = rgb[..] else { return Err(IoError::Parse(format!("line {n}: {said}"))) };
                                let texture = it.next_if(|t| t.parse::<u32>().is_ok()).and_then(|t| t.parse::<u32>().ok());
                                if r.max(g).max(b) > 255 || texture.is_some_and(|t| t > u16::MAX as u32) {
                                    return Err(IoError::Parse(format!("line {n}: a color is over 255, or a texture's number too large")));
                                }
                                paint = Some(Paint { rgb: [r as u8, g as u8, b as u8], texture: texture.map(|t| t as u16) });
                            }
                            _ => return Err(IoError::Parse(format!("line {n}: {what}"))),
                        }
                    }
                } else if !extra.is_empty() {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(nums, 12, what, n)?;
                let xf = Xform([[c[0], c[1], c[2], c[3]], [c[4], c[5], c[6], c[7]], [c[8], c[9], c[10], c[11]]]);
                ctx.instances.push(Instance { def, xf, hidden, layer, paint, id: 0 });
            }
            "def" if v3 => {
                if block.is_some() {
                    return Err(IoError::Parse(format!("line {n}: a group or component starts inside another one (\"end\" is missing)")));
                }
                let name = rest.first().cloned().unwrap_or_default();
                let component = match rest.get(1).map(String::as_str) {
                    Some("component") => true,
                    Some("group") | None => false,
                    Some(o) => return Err(IoError::Parse(format!("line {n}: a definition has to be a group or a component, not \"{o}\""))),
                };
                // after the kind: "glue" and "cut" (a component glued to faces, cutting an opening in the one it is on)
                let flag = |f: &str| rest.iter().skip(2).any(|w| w == f);
                scene.defs.push(Definition {
                    name,
                    component,
                    glue: flag("glue"),
                    cut: flag("cut"),
                    attributes: Vec::new(),
                    part: None,
                    sections: Vec::new(),
                    ctx: Context::default(),
                });
                block = Some(scene.defs.len() - 1);
            }
            "end" if v3 => {
                if block.take().is_none() {
                    return Err(IoError::Parse(format!("line {n}: there's an \"end\" without a group or component")));
                }
            }
            "guide" if v3 => match rest.first().map(String::as_str) {
                Some("point") => scene.notes.guides.push(Guide::Point(p3(&numbers(&rest[1..], 3, "a guide point is x y z", n)?))),
                Some("line") => {
                    let c = numbers(&rest[1..], 6, "a guide line is a point and a direction", n)?;
                    scene.notes.guides.push(Guide::Line(p3(&c), p3(&c[3..])));
                }
                _ => return Err(IoError::Parse(format!("line {n}: a guide is a point or a line"))),
            },
            "dim" if v3 => {
                let c = numbers(rest, 9, "a dimension is two points and an offset", n)?;
                scene.notes.dims.push(Dimension { a: p3(&c), b: p3(&c[3..]), offset: p3(&c[6..]) });
            }
            "text" if v3 => {
                let what = "text is a point, where it is shown, and the words in quotes";
                if rest.len() != 7 {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(&rest[..6], 6, what, n)?;
                scene.notes.labels.push(Label { point: p3(&c), at: p3(&c[3..]), text: rest[6].clone() });
            }
            "section" if v3 => {
                let what = "a section is a point, a normal and on or off";
                if rest.len() != 7 {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(&rest[..6], 6, what, n)?;
                let plane = Section { point: p3(&c), normal: p3(&c[3..]), active: rest[6] != "off" };
                // inside a definition: one placed in it (version 16); before that a section line was always the model's
                match block {
                    Some(d) if version >= 16 => scene.defs[d].sections.push(plane),
                    _ => scene.notes.sections.push(plane),
                }
            }
            "attr" if version >= 5 => {
                let Some(d) = block else { return Err(IoError::Parse(format!("line {n}: an attribute belongs inside a definition"))) };
                if rest.len() < 2 || rest.len() > 3 {
                    return Err(IoError::Parse(format!("line {n}: an attribute is a name, a value or formula, and maybe a label")));
                }
                scene.defs[d].attributes.push(daedalus_core::dynamic::Attribute {
                    name: rest[0].clone(),
                    formula: rest[1].clone(),
                    label: rest.get(2).cloned(),
                });
            }
            "part" if version >= 6 => {
                let Some(d) = block else { return Err(IoError::Parse(format!("line {n}: a part belongs inside a definition"))) };
                if rest.len() != 1 {
                    return Err(IoError::Parse(format!("line {n}: a part is one quoted text")));
                }
                scene.defs[d].part = Some(rest[0].clone());
            }
            "texture" if version >= 4 => {
                let what = "a texture is a name, an image file and its width and height";
                if rest.len() != 4 {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(&rest[2..], 2, what, n)?;
                scene.textures.push(Texture { name: rest[0].clone(), path: rest[1].clone(), size: [c[0], c[1]] });
            }
            "axes" if v3 => {
                let c = numbers(rest, 12, "axes are an origin and three directions", n)?;
                scene.notes.axes = Axes { origin: p3(&c), dirs: [p3(&c[3..]), p3(&c[6..]), p3(&c[9..])] };
            }
            "screentext" if version >= 10 => {
                let what = "screen text is its place across and down the view, and its words";
                if rest.len() != 3 {
                    return Err(IoError::Parse(format!("line {n}: {what}")));
                }
                let c = numbers(&rest[..2], 2, what, n)?;
                scene.notes.screen_texts.push(ScreenText { x: c[0], y: c[1], text: rest[2].clone() });
            }
            "stress" if version >= 9 => {
                if rest.len() != 1 {
                    return Err(IoError::Parse(format!("line {n}: a stress line is one quoted text")));
                }
                let t = scene.notes.stress.get_or_insert_with(String::new);
                if !t.is_empty() {
                    t.push('\n');
                }
                t.push_str(&rest[0]);
            }
            "units" if version >= 7 => {
                let u = rest.first().and_then(|k| Units::from_key(k));
                units = Some(u.ok_or_else(|| IoError::Parse(format!("line {n}: units have to be mm, cm, m, in, or ft-in")))?);
            }
            other => return Err(IoError::Parse(format!("line {n}: unknown entry \"{other}\""))),
        }
    }
    if block.is_some() {
        return Err(IoError::Parse("the last group or component has no \"end\", so the file may be cut off".into()));
    }
    // saved before faces had holes: a face with a hole was two faces joined by seams; one face with its hole again
    if version < 4 {
        scene.root.mesh.join_seamed_faces();
        for d in &mut scene.defs {
            d.ctx.mesh.join_seamed_faces();
        }
    }
    // an edge given two colours (a file edited by hand) has the last
    for c in std::iter::once(&mut scene.root).chain(scene.defs.iter_mut().map(|d| &mut d.ctx)) {
        let mut seen = std::collections::HashSet::new();
        let mut kept: Vec<([u32; 2], [u8; 3])> = c.mesh.edge_colors.drain(..).rev().filter(|&(e, _)| seen.insert(e)).collect();
        kept.reverse();
        c.mesh.edge_colors = kept;
    }
    // an identity used twice in one mesh (a file edited by hand) stays with the first face; the later faces get new ones
    for c in std::iter::once(&mut scene.root).chain(scene.defs.iter_mut().map(|d| &mut d.ctx)) {
        let mut seen = std::collections::HashSet::new();
        for id in c.mesh.face_ids.iter_mut().filter(|id| **id != 0) {
            if !seen.insert(*id) {
                *id = 0;
            }
        }
        while c.mesh.face_ids.last() == Some(&0) {
            c.mesh.face_ids.pop();
        }
        daedalus_core::mesh::reserve_face_ids(seen.into_iter().max().unwrap_or(0));
    }
    // every layer named is there
    let layers = scene.layers.len();
    let on = |l: u16| (l as usize) < layers;
    let all = std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx));
    if all
        .flat_map(|c| {
            c.mesh.face_layers.iter().copied().chain(c.mesh.edge_layers.iter().map(|&(_, l)| l)).chain(c.instances.iter().map(|i| i.layer))
        })
        .any(|l| !on(l))
        || scene.pages.iter().flat_map(|p| &p.layers_off).any(|&l| !on(l))
    {
        return Err(IoError::Parse("something is on a layer that isn't in the file".into()));
    }
    scene.sync_layers();
    // every instance names a definition that is there, and no definition holds itself
    let count = scene.defs.len();
    let all = std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx));
    if all.flat_map(|c| &c.instances).any(|i| i.def >= count) {
        return Err(IoError::Parse("a group or component is missing from the file".into()));
    }
    for d in 0..count {
        let mut seen = vec![false; count];
        let mut todo = vec![d];
        while let Some(x) = todo.pop() {
            for i in &scene.defs[x].ctx.instances {
                if i.def == d {
                    return Err(IoError::Parse(format!("group or component {d} contains itself")));
                }
                if !seen[i.def] {
                    seen[i.def] = true;
                    todo.push(i.def);
                }
            }
        }
    }
    // copies inside copies multiply: refused past the budget rather than left to hang whatever puts them in place
    scene.check_placed().map_err(IoError::Parse)?;
    let units = if version >= 7 { Some(units.unwrap_or(Units::Metres)) } else { None };
    Ok((scene, units))
}

/// `layers`: how many layers the file lists; a face or edge on one the scene does not have is written as on Layer0.
/// `layers` and `textures`: how many the scene has; a face's layer or texture number past them is not written (a mesh on its
/// own, from the exporter, has none: its paint keeps its colour, and the file stays in a version that reads it).
fn write_mesh(s: &mut String, mesh: &Mesh, layers: usize, textures: usize) {
    for p in &mesh.positions {
        s.push_str(&format!("v {} {} {}\n", p[0], p[1], p[2]));
    }
    for (fi, f) in mesh.faces.iter().enumerate() {
        s.push('f');
        for i in f {
            s.push_str(&format!(" {i}"));
        }
        s.push('\n');
        for h in mesh.holes_of(fi) {
            s.push('h');
            for i in h {
                s.push_str(&format!(" {i}"));
            }
            s.push('\n');
        }
    }
    for (f, &id) in mesh.face_ids.iter().enumerate().filter(|(_, &id)| id != 0) {
        s.push_str(&format!("fid {f} {id}\n"));
    }
    for [a, b] in &mesh.lines {
        s.push_str(&format!("l {a} {b}\n"));
    }
    for [a, b] in &mesh.seams {
        s.push_str(&format!("s {a} {b}\n"));
    }
    for (f, _) in mesh.hidden.iter().enumerate().filter(|(_, &h)| h) {
        s.push_str(&format!("hf {f}\n"));
    }
    for (f, &l) in mesh.face_layers.iter().enumerate().filter(|(_, &l)| l != 0 && (l as usize) < layers) {
        s.push_str(&format!("lf {f} {l}\n"));
    }
    for ([a, b], l) in mesh.edge_layers.iter().filter(|(_, l)| (*l as usize) < layers) {
        s.push_str(&format!("le {a} {b} {l}\n"));
    }
    for [a, b] in &mesh.hidden_edges {
        s.push_str(&format!("he {a} {b}\n"));
    }
    for ([a, b], [r, g, bl]) in &mesh.edge_colors {
        s.push_str(&format!("ce {a} {b} {r} {g} {bl}\n"));
    }
    for (f, c) in mesh.colors.iter().enumerate() {
        if let Some(Paint { rgb: [r, g, b], texture }) = c {
            match texture {
                Some(t) if (*t as usize) < textures => s.push_str(&format!("c {f} {r} {g} {b} {t}\n")),
                _ => s.push_str(&format!("c {f} {r} {g} {b}\n")),
            }
        }
    }
}

/// `layers` and `textures`: how many the scene has; a layer or texture number past them is not written (see [`write_mesh`]).
fn write_instances(s: &mut String, instances: &[Instance], layers: usize, textures: usize) {
    for i in instances {
        s.push_str(&format!("i {}", i.def));
        for row in &i.xf.0 {
            for c in row {
                s.push_str(&format!(" {c}"));
            }
        }
        if i.hidden {
            s.push_str(" hidden");
        }
        if i.layer != 0 && (i.layer as usize) < layers {
            s.push_str(&format!(" layer {}", i.layer));
        }
        if let Some(Paint { rgb: [r, g, b], texture }) = i.paint {
            match texture {
                Some(t) if (t as usize) < textures => s.push_str(&format!(" paint {r} {g} {b} {t}")),
                _ => s.push_str(&format!(" paint {r} {g} {b}")),
            }
        }
        s.push('\n');
    }
}

/// A `section` line for each plane.
fn write_sections(s: &mut String, sections: &[Section]) {
    for sec in sections {
        s.push_str(&format!("section {} {} {}\n", v3(sec.point), v3(sec.normal), if sec.active { "on" } else { "off" }));
    }
}

fn v3(p: [f64; 3]) -> String {
    format!("{} {} {}", p[0], p[1], p[2])
}

/// Writes a whole scene, in the oldest version that holds it.
pub fn write_scene(scene: &Scene) -> Vec<u8> {
    write_scene_units(scene, Units::Metres)
}

/// [`write_scene`], with the units its lengths are shown in (a `units` line and version 7 when they are not metres).
pub fn write_scene_units(scene: &Scene, units: Units) -> Vec<u8> {
    let extras = |m: &Mesh| !m.lines.is_empty() || !m.seams.is_empty() || m.colors.iter().any(|c| c.is_some());
    let holes = std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).any(|c| c.mesh.holes.iter().any(|h| !h.is_empty()));
    // seams (soft edges) mean "join these faces" when a file before version 4 is read (rings saved before faces had holes), so a
    // model with soft edges of its own (SketchUp's, between faces that stay apart) is written as version 4 at least
    let seams = std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).any(|c| !c.mesh.seams.is_empty());
    let holes = holes || !scene.textures.is_empty() || seams;
    let hidden = std::iter::once(&scene.root)
        .chain(scene.defs.iter().map(|d| &d.ctx))
        .any(|c| c.mesh.has_hide_flags() || c.instances.iter().any(|i| i.hidden));
    let identities =
        std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).any(|c| c.mesh.face_ids.iter().any(|&id| id != 0));
    let colors = scene.layers.iter().enumerate().any(|(i, l)| l.color != layer_color(i));
    let edge_colors = std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).any(|c| !c.mesh.edge_colors.is_empty());
    let painted =
        std::iter::once(&scene.root).chain(scene.defs.iter().map(|d| &d.ctx)).any(|c| c.instances.iter().any(|i| i.paint.is_some()));
    let inner_sections = scene.defs.iter().any(|d| !d.sections.is_empty());
    let version = if inner_sections {
        16
    } else if painted {
        15
    } else if edge_colors {
        14
    } else if colors {
        13
    } else if identities {
        12
    } else if scene.has_layers() || !scene.pages.is_empty() {
        11
    } else if !scene.notes.screen_texts.is_empty() {
        10
    } else if scene.notes.stress.is_some() {
        9
    } else if hidden {
        8
    } else if units != Units::Metres {
        7
    } else if scene.defs.iter().any(|d| d.part.is_some()) {
        6
    } else if scene.defs.iter().any(|d| !d.attributes.is_empty()) {
        5
    } else if holes {
        4
    } else if !scene.is_plain() || !scene.defs.is_empty() {
        3
    } else if extras(&scene.root.mesh) {
        2
    } else {
        1
    };
    let mut s = format!(
        "{MAGIC} {version}\n# Daedalus CAD model: v x y z (metres), f vertex numbers counter-clockwise from outside, l a loose line\n"
    );
    if units != Units::Metres {
        s.push_str(&format!("units {}\n", units.key()));
    }
    // "off" when a layer is, and its colour when it is not the one it would be given
    let said = |i: usize, l: &Layer| {
        let off = if l.visible { "" } else { " off" };
        let [r, g, b] = l.color;
        if l.color == layer_color(i) {
            off.to_string()
        } else {
            format!("{off} {r} {g} {b}")
        }
    };
    if let Some(l) = scene.layers.first().filter(|l| !said(0, l).is_empty()) {
        s.push_str(&format!("layer0{}\n", said(0, l)));
    }
    for (i, l) in scene.layers.iter().enumerate().skip(1) {
        s.push_str(&format!("layer {}{}\n", quote(&l.name), said(i, l)));
    }
    write_mesh(&mut s, &scene.root.mesh, scene.layers.len(), scene.textures.len());
    write_instances(&mut s, &scene.root.instances, scene.layers.len(), scene.textures.len());
    for d in &scene.defs {
        s.push_str(&format!(
            "def {} {}{}{}\n",
            quote(&d.name),
            if d.component { "component" } else { "group" },
            if d.glue { " glue" } else { "" },
            if d.cut { " cut" } else { "" }
        ));
        write_mesh(&mut s, &d.ctx.mesh, scene.layers.len(), scene.textures.len());
        write_instances(&mut s, &d.ctx.instances, scene.layers.len(), scene.textures.len());
        for a in &d.attributes {
            match &a.label {
                Some(l) => s.push_str(&format!("attr {} {} {}\n", quote(&a.name), quote(&a.formula), quote(l))),
                None => s.push_str(&format!("attr {} {}\n", quote(&a.name), quote(&a.formula))),
            }
        }
        if let Some(p) = &d.part {
            s.push_str(&format!("part {}\n", quote(p)));
        }
        write_sections(&mut s, &d.sections);
        s.push_str("end\n");
    }
    let n = &scene.notes;
    for g in &n.guides {
        match g {
            Guide::Point(p) => s.push_str(&format!("guide point {}\n", v3(*p))),
            Guide::Line(p, d) => s.push_str(&format!("guide line {} {}\n", v3(*p), v3(*d))),
        }
    }
    for d in &n.dims {
        s.push_str(&format!("dim {} {} {}\n", v3(d.a), v3(d.b), v3(d.offset)));
    }
    for l in &n.labels {
        s.push_str(&format!("text {} {} {}\n", v3(l.point), v3(l.at), quote(&l.text)));
    }
    for t in &n.screen_texts {
        s.push_str(&format!("screentext {} {} {}\n", t.x, t.y, quote(&t.text)));
    }
    write_sections(&mut s, &n.sections);
    for t in &scene.textures {
        s.push_str(&format!("texture {} {} {} {}\n", quote(&t.name), quote(&t.path), t.size[0], t.size[1]));
    }
    for p in &scene.pages {
        let c = p.camera;
        s.push_str(&format!(
            "page {} {} {} {} {} {} {} {}",
            quote(&p.name),
            quote(&p.style),
            v3(c.target),
            c.distance,
            c.yaw,
            c.pitch,
            u8::from(c.ortho),
            u8::from(p.back_edges),
        ));
        for l in &p.layers_off {
            s.push_str(&format!(" {l}"));
        }
        s.push('\n');
    }
    if let Some(t) = &n.stress {
        for line in t.split('\n') {
            s.push_str(&format!("stress {}\n", quote(line)));
        }
    }
    if !n.axes.is_default() {
        let a = n.axes;
        s.push_str(&format!("axes {} {} {} {}\n", v3(a.origin), v3(a.dirs[0]), v3(a.dirs[1]), v3(a.dirs[2])));
    }
    s.into_bytes()
}

impl MeshImporter for Native {
    fn extensions(&self) -> &'static [&'static str] {
        &["ddls", "daedalus"]
    }

    /// The file's geometry as one mesh (groups and components put in place).
    fn import(&self, bytes: &[u8]) -> Result<Mesh, IoError> {
        Ok(read_scene(bytes)?.flatten())
    }
}

impl MeshExporter for Native {
    fn extensions(&self) -> &'static [&'static str] {
        &["ddls", "daedalus"]
    }

    fn export(&self, mesh: &Mesh) -> Result<Vec<u8>, IoError> {
        let scene = Scene::from_mesh(mesh.clone());
        crate::finite_write(&scene)?;
        Ok(write_scene(&scene))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mesh_painted_with_a_texture_is_exported_in_a_version_that_reads_back() {
        let mut m = cube();
        m.set_color(0, Some(Paint { rgb: [150, 70, 50], texture: Some(3) }));
        let bytes = Native.export(&m).unwrap();
        let back = read_scene(&bytes).expect("the file reads back").flatten();
        assert_eq!(back.colors[0], Some(Paint { rgb: [150, 70, 50], texture: None }), "the colour is kept; no texture is in the file");
    }

    fn cube() -> Mesh {
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ] {
            m.add_vertex(p);
        }
        for f in [vec![0, 3, 2, 1], vec![4, 5, 6, 7], vec![0, 1, 5, 4], vec![1, 2, 6, 5], vec![2, 3, 7, 6], vec![3, 0, 4, 7]] {
            m.add_face(f);
        }
        m
    }

    #[test]
    fn a_model_comes_back_exactly() {
        let mut m = cube();
        m.positions[6] = [0.1 + 0.2, 1.0 / 3.0, -2.5e-7];
        let bytes = Native.export(&m).unwrap();
        let back = Native.import(&bytes).unwrap();
        assert_eq!(back.positions, m.positions, "every coordinate bit-identical");
        assert_eq!(back.faces, m.faces);
        assert!(String::from_utf8(bytes).unwrap().starts_with("daedalus 1\n"));
    }

    #[test]
    fn lines_come_back_in_a_version_2_file() {
        let mut m = cube();
        m.add_vertex([5.0, 0.0, 0.0]);
        m.lines.push([0, 8]);
        m.set_color(2, Some([10, 200, 30].into()));
        let bytes = Native.export(&m).unwrap();
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 2\n"));
        let back = Native.import(&bytes).unwrap();
        assert_eq!(back, m);
    }

    /// Soft edges between faces in one plane (a SketchUp model's triangulated flats) stay soft edges: before version 4 a seam
    /// meant "join these faces" (rings saved before faces had holes), so such a model is written as version 4.
    #[test]
    fn soft_edges_between_flat_faces_keep_the_faces_apart() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        m.add_face(vec![0, 2, 3]);
        m.seams.push([0, 2]);
        let bytes = Native.export(&m).unwrap();
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 4\n"));
        let back = Native.import(&bytes).unwrap();
        assert_eq!((back.faces.len(), back.seams.len()), (2, 1), "two triangles and the soft edge between them");
    }

    /// The units a model is shown in come back with it (DAE-14): a file saved in inches reopens in inches; one saved in metres
    /// is written as before (no units line, the oldest version that holds it) and an old file says nothing about units.
    #[test]
    fn a_file_saved_in_inches_reopens_in_inches() {
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2]);
        let s = Scene::from_mesh(m);
        let inches = write_scene_units(&s, Units::Inches);
        let text = String::from_utf8(inches.clone()).unwrap();
        assert!(text.starts_with("daedalus 7\n") && text.contains("\nunits in\n"), "{text}");
        assert_eq!(read_scene_units(&inches).unwrap(), (s.clone(), Some(Units::Inches)));
        let metres = write_scene(&s);
        assert!(String::from_utf8(metres.clone()).unwrap().starts_with("daedalus 1\n"));
        assert_eq!(read_scene_units(&metres).unwrap(), (s.clone(), None));
        assert_eq!(read_scene_units(b"daedalus 7\n").unwrap().1, Some(Units::Metres), "version 7 without the line: metres");
        for u in daedalus_core::units::ALL {
            assert_eq!(read_scene_units(&write_scene_units(&s, u)).unwrap().1.unwrap_or(Units::Metres), u);
        }
        let e = |t: &str| read_scene_units(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 6\nunits in\n").contains("unknown entry"), "units need version 7");
        assert!(e("daedalus 7\nunits furlongs\n").contains("units have to be mm"));
    }

    #[test]
    fn face_identities_are_saved_as_version_12_and_come_back() {
        let mut s = Scene::default();
        let m = &mut s.root.mesh;
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.add_face(vec![3, 2, 1, 0]);
        m.set_face_id(0, 4_000_000_001);
        m.set_face_id(1, 7);
        let bytes = write_scene(&s);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("daedalus 12\n"), "{text}");
        assert!(text.contains("fid 0 4000000001\n") && text.contains("fid 1 7\n"));
        let back = read_scene(&bytes).unwrap();
        assert_eq!(back.root.mesh.face_ids, vec![4_000_000_001, 7]);
        // and a model opened from it never gives a new face one of those numbers
        let h = daedalus_core::HalfEdgeMesh::from_mesh(&back.root.mesh).unwrap();
        let fresh = daedalus_core::HalfEdgeMesh::from_mesh(&Mesh {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            faces: vec![vec![0, 1, 2]],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(h.face_ids(), &[4_000_000_001, 7]);
        assert!(fresh.face_id(0) > 4_000_000_001);
        // the definitions keep theirs too
        let mut g = Scene::default();
        g.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: s.root.mesh.clone(), instances: Vec::new() },
        });
        g.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        let again = read_scene(&write_scene(&g)).unwrap();
        assert_eq!(again.defs[0].ctx.mesh.face_ids, vec![4_000_000_001, 7]);
    }

    #[test]
    fn a_file_without_identities_is_written_as_before_and_opens_with_new_ones() {
        let old = "daedalus 4\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n";
        let s = read_scene(old.as_bytes()).unwrap();
        assert!(s.root.mesh.face_ids.is_empty());
        assert!(String::from_utf8(write_scene(&s)).unwrap().starts_with("daedalus 1\n"), "nothing to keep: the oldest version");
        let h = daedalus_core::HalfEdgeMesh::from_mesh(&s.root.mesh).unwrap();
        assert_ne!(h.face_id(0), 0, "a face has one once it is being edited");
    }

    #[test]
    fn an_identity_used_twice_stays_with_the_first_face_and_a_bad_one_is_refused() {
        let twice = "daedalus 12\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nf 2 1 0\nfid 0 9\nfid 1 9\n";
        assert_eq!(read_scene(twice.as_bytes()).unwrap().root.mesh.face_ids, vec![9]);
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 12\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nfid 1 9\n").contains("face 1 isn't defined"));
        assert!(e("daedalus 12\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nfid 0 0\n").contains("identity is 0"));
        assert!(e("daedalus 11\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nfid 0 5\n").contains("unknown entry"), "identities need version 12");
    }

    #[test]
    fn bad_files_are_refused_with_the_line() {
        let e = |t: &str| Native.import(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 17\n").contains("newer version of Daedalus"), "{}", e("daedalus 17\n"));
        assert!(e("daedalus 6\npart \"x\"\n").contains("inside a definition"));
        assert!(e("daedalus 5\ndef \"a\" component\npart \"x\"\nend\n").contains("unknown entry"), "parts need version 6");
        assert!(e("hello\n").contains("it isn't a Daedalus model"));
        assert!(e("daedalus 3\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nh 0 1 2\n").contains("unknown entry"), "holes need version 4");
        assert!(e("daedalus 1\nv 0 0 0\nv 1 0 0\nl 0 1\n").contains("unknown entry"), "lines need version 2");
        assert!(e("daedalus 2\nv 0 0 0\nl 0 1\n").contains("vertex 1 isn't defined"));
        assert!(e("daedalus 1\nv 0 0\n").contains("line 2"));
        assert!(e("daedalus 1\nv 0 0 0\nf 0 1 2\n").contains("vertex 1 isn't defined"));
        assert!(e("daedalus 1\nv 0 0 NaN\n").contains("valid number"));
        assert!(e("daedalus 1\nx 1\n").contains("unknown entry"));
        assert!(Native.import(b"daedalus 1\n# a comment\n\nv 0 0 0 # here too\n").is_ok());
    }

    #[test]
    fn groups_components_and_notes_come_back() {
        let mut s = Scene::from_mesh(cube());
        s.defs.push(Definition {
            name: "Shelf \"A\"".into(),
            component: true,
            glue: true,
            cut: true,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: cube(), instances: vec![] },
        });
        let turn = Xform::from_fn(|p| [-p[1] + 2.0, p[0], p[2] + 0.5]);
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: Mesh::new(), instances: vec![Instance { def: 0, xf: turn, hidden: false, layer: 0, paint: None, id: 0 }] },
        });
        s.root.instances.push(Instance { def: 1, xf: Xform::translation([3.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        s.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        s.notes.guides = vec![Guide::Point([1.0, 2.0, 3.0]), Guide::Line([0.0; 3], [0.0, 1.0, 0.0])];
        s.notes.dims.push(Dimension { a: [0.0; 3], b: [1.0, 0.0, 0.0], offset: [0.0, -0.3, 0.0] });
        s.notes.labels.push(Label { point: [1.0; 3], at: [1.5, 1.5, 2.0], text: "Area # 1\nsecond \\ line".into() });
        s.notes.sections.push(Section { point: [0.5, 0.0, 0.0], normal: [1.0, 0.0, 0.0], active: false });
        s.notes.sections.push(Section { point: [0.0, 0.0, 1.0], normal: [0.0, 0.0, 1.0], active: true });
        s.notes.axes = Axes { origin: [1.0, 1.0, 0.0], dirs: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]] };
        let bytes = write_scene(&s);
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 3\n"));
        assert_eq!(read_scene(&bytes).unwrap(), s);
        // a texture, and a face painted with it: version 4
        s.textures.push(Texture { name: "Brick \"red\"".into(), path: "/tmp/brick 1.png".into(), size: [1.2, 0.8] });
        s.defs[0].ctx.mesh.set_color(1, Some(Paint { rgb: [150, 70, 50], texture: Some(0) }));
        let bytes = write_scene(&s);
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 4\n"));
        assert_eq!(read_scene(&bytes).unwrap(), s);
        // Dynamic Components attributes: version 5
        s.defs[0].attributes.push(daedalus_core::dynamic::Attribute {
            name: "Width".into(),
            formula: "600mm".into(),
            label: Some("Width \"W\"".into()),
        });
        s.defs[0].attributes.push(daedalus_core::dynamic::Attribute { name: "LenX".into(), formula: "=Width*2".into(), label: None });
        let bytes = write_scene(&s);
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 5\n"));
        assert_eq!(read_scene(&bytes).unwrap(), s);
        // an exact part (its text has quotes, backslashes and a line break): version 6
        s.defs[0].part = Some("{\"sheet\": {\"t\": 2.0}, \"note\": \"a\\\\b\\nc\"}".into());
        let bytes = write_scene(&s);
        assert!(String::from_utf8(bytes.clone()).unwrap().starts_with("daedalus 6\n"));
        assert_eq!(read_scene(&bytes).unwrap(), s);
        // read as a plain mesh, the instances are put in place
        assert_eq!(Native.import(&bytes).unwrap().faces.len(), 6 * 3);
    }

    /// DAE-16: layers and saved scenes are written as version 11 and read back whole.
    #[test]
    fn layers_and_scenes_are_saved_as_version_11_and_read_back() {
        let mut s = Scene::from_mesh(cube());
        s.layers.push(Layer::new("Walls \"outer\"", true, 1));
        s.layers.push(Layer::new("Roof", false, 2));
        s.root.mesh.set_layer(1, 1);
        s.root.mesh.set_layer(4, 2);
        s.root.mesh.set_edge_layer(0, 1, 2);
        s.root.mesh.lines.push([0, 6]);
        s.root.mesh.set_edge_layer(0, 6, 1);
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: cube(), instances: vec![] },
        });
        s.defs[0].ctx.mesh.set_layer(2, 2);
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([4.0, 0.0, 0.0]), hidden: false, layer: 2, paint: None, id: 0 });
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([6.0, 0.0, 0.0]), hidden: true, layer: 1, paint: None, id: 0 });
        s.pages.push(Page {
            name: "Front \"view\"".into(),
            camera: PageCamera { target: [1.5, -2.0, 0.25], distance: 12.5, yaw: -std::f64::consts::FRAC_PI_2, pitch: 0.3, ortho: true },
            layers_off: vec![2],
            style: "hidden-line".into(),
            back_edges: false,
        });
        s.pages.push(Page {
            name: "All".into(),
            camera: PageCamera { target: [0.0; 3], distance: 1.0, yaw: 0.0, pitch: 0.0, ortho: false },
            layers_off: vec![],
            style: "shaded".into(),
            back_edges: true,
        });
        s.sync_layers();
        let bytes = write_scene(&s);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("daedalus 11\n"), "{text}");
        assert!(text.contains("\nlayer \"Roof\" off\n") && text.contains("\nlf 1 1\n") && text.contains("\nle 0 1 2\n"), "{text}");
        let back = read_scene(&bytes).unwrap();
        assert_eq!(back, s);
        assert!(back.root.mesh.is_hidden(4) && !back.root.mesh.is_hidden(1), "what is on a layer that is off comes back hidden");
        // Layer0 switched off, too
        s.layers[0].visible = false;
        s.sync_layers();
        assert_eq!(read_scene(&write_scene(&s)).unwrap(), s);
        // a model without layers is written as before, and read as all on Layer0
        let plain = Scene::from_mesh(cube());
        let old = write_scene(&plain);
        assert!(String::from_utf8(old.clone()).unwrap().starts_with("daedalus 1\n"));
        let r = read_scene(&old).unwrap();
        assert_eq!((r.layers.len(), r.pages.len(), r.root.mesh.face_layers.len()), (1, 0, 0));
        let hidden_only = {
            let mut h = Scene::from_mesh(cube());
            h.root.mesh.set_hidden(0, true);
            write_scene(&h)
        };
        assert!(String::from_utf8(hidden_only).unwrap().starts_with("daedalus 8\n"), "no layers: still version 8");
    }

    /// DAE-46: a layer whose colour is not the one it was given is saved with it as version 13, Layer0's too; a file from
    /// before gives each layer the colour a layer made in its place gets, and an older file cannot have colours.
    #[test]
    fn layer_colours_are_saved_as_version_13_and_older_files_get_the_given_ones() {
        let mut s = Scene::from_mesh(cube());
        s.layers.push(Layer::new("Walls", false, 1));
        s.layers.push(Layer::new("Roof", true, 2));
        s.root.mesh.set_layer(1, 1);
        s.sync_layers();
        let old = String::from_utf8(write_scene(&s)).unwrap();
        assert!(old.starts_with("daedalus 11\n") && old.contains("\nlayer \"Walls\" off\nlayer \"Roof\"\n"), "{old}");
        assert_eq!(read_scene(old.as_bytes()).unwrap().layers.iter().map(|l| l.color).collect::<Vec<_>>(), [0, 1, 2].map(layer_color));
        s.layers[2].color = [10, 20, 30];
        s.layers[0].color = [200, 80, 40];
        let text = String::from_utf8(write_scene(&s)).unwrap();
        assert!(text.starts_with("daedalus 13\n"), "{text}");
        assert!(text.contains("\nlayer0 200 80 40\nlayer \"Walls\" off\nlayer \"Roof\" 10 20 30\n"), "{text}");
        assert_eq!(read_scene(text.as_bytes()).unwrap(), s);
        s.layers[1].color = [1, 2, 3];
        assert!(String::from_utf8(write_scene(&s)).unwrap().contains("\nlayer \"Walls\" off 1 2 3\n"));
        assert_eq!(read_scene(&write_scene(&s)).unwrap(), s);
        // a colour in a file before version 13 is not read as one, nor is one over 255
        assert!(read_scene(old.replace("layer \"Roof\"", "layer \"Roof\" 1 2 3").as_bytes()).is_err());
        assert!(read_scene(text.replace("10 20 30", "10 20 300").as_bytes()).is_err());
        assert!(read_scene(text.replace("layer0 200 80 40", "layer0").as_bytes()).is_err());
    }

    /// DAE-90: the colours of lines and edges are saved as version 14 and come back, in a definition too; a model without
    /// them is written as before, and an older file cannot have them.
    #[test]
    fn edge_colours_are_saved_as_version_14_and_read_back() {
        let mut m = cube();
        let far = m.add_vertex([5.0, 0.0, 0.0]);
        m.lines.push([0, far]);
        let mut s = Scene::from_mesh(m);
        let plain = String::from_utf8(write_scene(&s)).unwrap();
        assert!(plain.starts_with("daedalus 2\n"), "{plain}");
        s.root.mesh.set_edge_color(far, 0, Some([200, 80, 40]));
        s.root.mesh.set_edge_color(1, 3, Some([0, 0, 255]));
        let mut group = cube();
        group.set_edge_color(4, 5, Some([1, 2, 3]));
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: group, instances: Vec::new() },
        });
        s.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        let text = String::from_utf8(write_scene(&s)).unwrap();
        assert!(text.starts_with("daedalus 14\n"), "{text}");
        assert!(text.contains("\nce 0 8 200 80 40\nce 1 3 0 0 255\n") && text.contains("\nce 4 5 1 2 3\n"), "{text}");
        let back = read_scene(text.as_bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.root.mesh.edge_color(8, 0), Some([200, 80, 40]));
        // an edge listed twice takes its last colour; a colour needs version 14, its vertices and numbers up to 255
        let twice = text.replace("\nce 1 3 0 0 255\n", "\nce 1 3 0 0 255\nce 3 1 9 9 9\n");
        assert_eq!(read_scene(twice.as_bytes()).unwrap().root.mesh.edge_color(1, 3), Some([9, 9, 9]));
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e(&text.replace("daedalus 14", "daedalus 13")).contains("unknown entry"));
        assert!(e(&text.replace("ce 0 8 200", "ce 0 9 200")).contains("isn't defined above"));
        assert!(e(&text.replace("ce 0 8 200 80 40", "ce 0 8 200 80 400")).contains("over 255"));
        assert!(e(&text.replace("ce 0 8 200 80 40", "ce 0 8 200 80")).contains("an edge's color"));
    }

    /// DAE-96: a group's or component's paint is saved as version 15 and comes back, with its texture, inside a definition
    /// too; a model whose instances have none is written as before, and an older file cannot have one.
    #[test]
    fn an_instance_s_paint_is_saved_as_version_15_and_read_back() {
        let mut s = Scene::from_mesh(cube());
        s.textures.push(Texture { name: "Brick".into(), path: "brick.jpg".into(), size: [1.0, 1.0] });
        s.defs.push(Definition {
            name: "Leaf".into(),
            component: true,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: cube(), instances: Vec::new() },
        });
        let leaf = |x: f64, paint: Option<Paint>| Instance {
            def: 0,
            xf: Xform::translation([x, 0.0, 0.0]),
            hidden: false,
            layer: 0,
            paint,
            id: 0,
        };
        s.defs.push(Definition {
            name: "Box".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: Mesh::new(), instances: vec![leaf(0.0, None), leaf(2.0, Some([0, 0, 255].into()))] },
        });
        s.root.instances.push(leaf(4.0, None));
        s.root.instances.push(Instance {
            def: 1,
            paint: Some(Paint { rgb: [200, 80, 40], texture: Some(0) }),
            hidden: true,
            ..leaf(6.0, None)
        });
        let plain = String::from_utf8(write_scene(&s)).unwrap();
        let mut unpainted = s.clone();
        unpainted.root.instances[1].paint = None;
        unpainted.defs[1].ctx.instances[1].paint = None;
        assert!(String::from_utf8(write_scene(&unpainted)).unwrap().starts_with("daedalus 8\n"), "no paint: as before");
        assert!(plain.starts_with("daedalus 15\n"), "{plain}");
        assert!(plain.contains(" 6 0 1 0 0 0 0 1 0 hidden paint 200 80 40 0\n"), "{plain}");
        assert!(plain.contains(" 2 0 1 0 0 0 0 1 0 paint 0 0 255\n"), "{plain}");
        let back = read_scene(plain.as_bytes()).unwrap();
        assert_eq!(back, s);
        // a texture the model does not have is not written, the colour is
        let mut gone = s.clone();
        gone.textures.clear();
        let text = String::from_utf8(write_scene(&gone)).unwrap();
        assert_eq!(read_scene(text.as_bytes()).unwrap().root.instances[1].paint, Some([200, 80, 40].into()));
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e(&plain.replace("daedalus 15", "daedalus 14")).contains("an instance is"), "paint needs version 15");
        assert!(e(&plain.replace("paint 0 0 255", "paint 0 0 256")).contains("over 255"));
        assert!(e(&plain.replace("paint 0 0 255", "paint 0 0")).contains("an instance's paint"));
    }

    #[test]
    fn a_section_plane_inside_a_group_is_saved_as_version_16_and_read_back_in_its_group() {
        let mut s = Scene::from_mesh(cube());
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: cube(), instances: Vec::new() },
        });
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([3.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 });
        s.notes.sections.push(Section { point: [0.5, 0.0, 0.0], normal: [1.0, 0.0, 0.0], active: true });
        assert!(String::from_utf8(write_scene(&s)).unwrap().starts_with("daedalus 3\n"), "the model's own plane: as before");
        s.defs[0].sections.push(Section { point: [0.0, 0.0, 0.25], normal: [0.0, 0.0, 1.0], active: true });
        s.defs[0].sections.push(Section { point: [0.0, 0.5, 0.0], normal: [0.0, -1.0, 0.0], active: false });
        let text = String::from_utf8(write_scene(&s)).unwrap();
        assert!(text.starts_with("daedalus 16\n"), "{text}");
        let back = read_scene(text.as_bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.defs[0].sections.len(), 2);
        assert_eq!(back.notes.sections.len(), 1, "the group's planes are not the model's");
        // an older version's section line inside a definition was the model's own
        let old = "daedalus 15\nv 0 0 0\ndef \"G\" group\nsection 0 0 0 0 0 1 on\nend\n";
        let back = read_scene(old.as_bytes()).unwrap();
        assert_eq!((back.notes.sections.len(), back.defs[0].sections.len()), (1, 0));
    }

    #[test]
    fn a_layer_the_file_does_not_list_is_refused_and_one_a_scene_lacks_is_written_on_layer0() {
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 11\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nlf 0 3\n").contains("a layer that isn't in the file"));
        assert!(e("daedalus 11\nlayer \"A\"\npage \"P\" shaded 0 0 0 1 0 0 0 1 4\n").contains("a layer that isn't in the file"));
        assert!(e("daedalus 8\nlayer \"A\"\n").contains("unknown entry"), "layers need version 11");
        assert!(e("daedalus 11\nlayer \"A\" maybe\n").contains("\"off\""));
        assert!(e("daedalus 11\npage \"P\" shaded 0 0 0\n").contains("scene is a name"));
        // a mesh that was flattened from a layered model has layer numbers and no names: written on Layer0
        let mut m = cube();
        m.set_layer(0, 3);
        let back = Native.import(&Native.export(&m).unwrap()).unwrap();
        assert_eq!(back.layer_of(0), 0);
    }

    #[test]
    fn what_is_hidden_is_saved_as_version_8_and_read_back() {
        let mut s = Scene::from_mesh(cube());
        s.root.mesh.set_hidden(1, true);
        s.root.mesh.set_hidden(4, true);
        s.root.mesh.set_edge_hidden(1, 0, true);
        s.root.mesh.lines.push([2, 6]);
        s.root.mesh.set_edge_hidden(2, 6, true);
        s.defs.push(Definition {
            name: "Group#1".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context {
                mesh: cube(),
                instances: vec![Instance { def: 1, xf: Xform::IDENTITY, hidden: true, layer: 0, paint: None, id: 0 }],
            },
        });
        s.defs.push(Definition {
            name: "Group#2".into(),
            component: false,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part: None,
            sections: Vec::new(),
            ctx: Context { mesh: cube(), instances: Vec::new() },
        });
        s.defs[0].ctx.mesh.set_hidden(0, true);
        s.root.instances.push(Instance { def: 0, xf: Xform::translation([1.0, 0.0, 0.0]), hidden: true, layer: 0, paint: None, id: 0 });
        s.root.instances.push(Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 });
        let bytes = write_scene(&s);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("daedalus 8\n"), "{text}");
        assert!(text.contains("hf 1\n") && text.contains("he 0 1\n") && text.contains(" hidden\n"));
        assert_eq!(read_scene(&bytes).unwrap(), s, "every flag comes back, in the top level and in a definition");
        // a model with nothing hidden is still written in the oldest version that holds it
        let mut plain = s.clone();
        plain.root.mesh.show_all();
        plain.defs[0].ctx.mesh.show_all();
        plain.root.instances.iter_mut().for_each(|i| i.hidden = false);
        plain.defs[0].ctx.instances.iter_mut().for_each(|i| i.hidden = false);
        assert!(String::from_utf8(write_scene(&plain)).unwrap().starts_with("daedalus 3\n"));
        // an older file still reads (version 7 has no hidden entries), and does not know them
        assert!(read_scene(b"daedalus 7\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n").is_ok());
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 7\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\nhf 0\n").contains("unknown entry"));
        assert!(e("daedalus 8\nv 0 0 0\nhf 3\n").contains("face 3 isn't defined"));
        assert!(e("daedalus 8\nv 0 0 0\nhe 0 4\n").contains("vertex 4 isn't defined"));
        // read as a plain mesh, what is hidden is left out: the top level's 6 - 2 faces, and the shown copy's 6 - 1
        assert_eq!(Native.import(&bytes).unwrap().faces.len(), 4 + 5);
    }

    #[test]
    fn a_stress_study_is_saved_as_version_9_and_read_back() {
        let mut s = Scene::from_mesh(cube());
        assert!(s.is_plain());
        s.notes.stress = Some("stress 1\ncase \"Case #1\" 100\n\\ back \"quoted\"\nlast line".into());
        assert!(!s.is_plain(), "a study is a note of the model");
        let bytes = write_scene(&s);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("daedalus 9\n"), "{text}");
        assert_eq!(text.matches("\nstress \"").count(), 4, "one line each");
        assert_eq!(read_scene(&bytes).unwrap(), s, "the lines come back as they were written");
        // a model without a study is still written in the oldest version that holds it, and an older file reads without one
        s.notes.stress = None;
        assert!(String::from_utf8(write_scene(&s)).unwrap().starts_with("daedalus 1\n"));
        let old = read_scene(b"daedalus 8\nv 0 0 0\n").unwrap();
        assert_eq!(old.notes.stress, None);
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 8\nv 0 0 0\nstress \"x\"\n").contains("unknown entry"), "the study needs version 9");
        assert!(e("daedalus 9\nv 0 0 0\nstress a b\n").contains("one quoted text"));
    }

    #[test]
    fn screen_text_is_saved_as_version_10_and_read_back() {
        let mut s = Scene::from_mesh(cube());
        let flat = s.flatten();
        s.notes.screen_texts.push(ScreenText { x: 0.25, y: 0.1, text: "Front \"view\"\nsecond # line".into() });
        s.notes.screen_texts.push(ScreenText { x: 0.5, y: 1.0 / 3.0, text: "Title".into() });
        assert!(!s.is_plain());
        let bytes = write_scene(&s);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("daedalus 10\n"), "{text}");
        assert_eq!(read_scene(&bytes).unwrap(), s, "place and words come back exactly");
        // it is a note, not geometry: nothing of it is in the model's faces, and a plain mesh reading keeps the cube alone
        assert_eq!(s.flatten(), flat);
        assert_eq!(Native.import(&bytes).unwrap().faces.len(), 6);
        // an older file reads without any, and does not know the entry
        assert!(read_scene(b"daedalus 9\nv 0 0 0\n").unwrap().notes.screen_texts.is_empty());
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 9\nv 0 0 0\nscreentext 0.5 0.5 \"x\"\n").contains("unknown entry"));
        assert!(e("daedalus 10\nv 0 0 0\nscreentext 0.5 \"x\"\n").contains("screen text is"));
        assert!(e("daedalus 10\nv 0 0 0\nscreentext a b \"x\"\n").contains("screen text is"));
    }

    #[test]
    fn text_of_several_lines_is_one_line_of_the_file_and_comes_back_whole() {
        // what the Text tool's box makes: lines, an empty one between, a line ending in a backslash, quotes, a # and a tab
        let words = "First line\n\n  indented \\\n\"quoted\" # not a comment\tand a tab";
        let mut s = Scene::from_mesh(cube());
        s.notes.labels.push(Label { point: [0.0; 3], at: [1.0, 1.0, 1.0], text: words.into() });
        s.notes.screen_texts.push(ScreenText { x: 0.5, y: 0.5, text: words.into() });
        let bytes = write_scene(&s);
        let file = String::from_utf8(bytes.clone()).unwrap();
        let notes: Vec<&str> = file.lines().filter(|l| l.starts_with("text ") || l.starts_with("screentext ")).collect();
        assert_eq!(notes.len(), 2, "{file}");
        assert!(notes.iter().all(|l| l.contains("\"First line\\n\\n  indented \\\\\\n\\\"quoted") && l.ends_with("tab\"")), "{file}");
        assert!(!file.lines().any(|l| l.trim_start().starts_with("indented")), "no line of the words is a line of the file");
        assert_eq!(read_scene(&bytes).unwrap(), s, "the lines come back as typed");
    }

    #[test]
    fn only_a_ddls_file_keeps_what_is_hidden() {
        let dir = std::env::temp_dir().join(format!("daedalus-hide-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Scene::from_mesh(cube());
        s.root.mesh.set_hidden(0, true);
        crate::save_scene(&s, &dir.join("m.obj")).unwrap();
        assert_eq!(crate::open_scene(&dir.join("m.obj")).unwrap().root.mesh.faces.len(), 5, "an OBJ has no hidden face");
        crate::save_scene(&s, &dir.join("m.ddls")).unwrap();
        let back = crate::open_scene(&dir.join("m.ddls")).unwrap().root.mesh;
        assert!(back.faces.len() == 6 && back.is_hidden(0), "a .ddls keeps it, hidden");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What is on a layer that is switched off is left out of every other format, as what is hidden is; a .ddls keeps it.
    #[test]
    fn only_a_ddls_file_keeps_what_is_on_a_layer_that_is_off() {
        let dir = std::env::temp_dir().join(format!("daedalus-layer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Scene::from_mesh(cube());
        s.layers.push(Layer::new("Lid", false, 1));
        s.root.mesh.set_layer(0, 1);
        s.sync_layers();
        crate::save_scene(&s, &dir.join("m.obj")).unwrap();
        assert_eq!(crate::open_scene(&dir.join("m.obj")).unwrap().root.mesh.faces.len(), 5);
        crate::save_scene(&s, &dir.join("m.ddls")).unwrap();
        let back = crate::open_scene(&dir.join("m.ddls")).unwrap();
        assert!(back.root.mesh.faces.len() == 6 && back.root.mesh.is_hidden(0) && back.layers == s.layers);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// DAE-22: Save as DXF writes the model's layers, and opening that file puts each face back on its layer.
    #[test]
    fn a_dxf_saved_from_a_layered_model_opens_with_its_layers() {
        let dir = std::env::temp_dir().join(format!("daedalus-dxf-layer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Scene::from_mesh(cube());
        s.layers.push(Layer::new("Roof", true, 1));
        s.root.mesh.set_layer(0, 1);
        s.root.mesh.set_layer(1, 1);
        crate::save_scene(&s, &dir.join("m.dxf")).unwrap();
        let back = crate::open_scene(&dir.join("m.dxf")).unwrap();
        assert_eq!(back.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Layer0", "Roof"]);
        let m = &back.root.mesh;
        assert_eq!((0..m.faces.len()).filter(|&f| m.layer_of(f) == 1).count(), 2, "two quads, each one face again (DAE-84)");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_definitions_are_refused() {
        let e = |t: &str| read_scene(t.as_bytes()).unwrap_err().to_string();
        assert!(e("daedalus 3\ni 4 1 0 0 0 0 1 0 0 0 0 1 0\n").contains("missing from the file"));
        assert!(e("daedalus 3\ndef \"a\" group\ni 0 1 0 0 0 0 1 0 0 0 0 1 0\nend\n").contains("contains itself"));
        assert!(e("daedalus 3\ndef \"a\" group\n").contains("no \"end\""));
        assert!(e("daedalus 2\ndef \"a\" group\nend\n").contains("unknown entry"), "definitions need version 3");
        assert!(e("daedalus 3\ntext 0 0 0 0 0 0 \"open\n").contains("isn't closed"));
    }

    #[test]
    fn a_face_with_a_hole_is_saved_and_read_back() {
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 0.0],
            [0.0, 4.0, 0.0],
            [1.0, 1.0, 0.0],
            [3.0, 1.0, 0.0],
            [3.0, 3.0, 0.0],
            [1.0, 3.0, 0.0],
        ] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        m.set_holes(0, vec![vec![4, 7, 6, 5]]);
        m.add_face(vec![4, 5, 6, 7]);
        let bytes = write_scene(&Scene::from_mesh(m.clone()));
        assert!(std::str::from_utf8(&bytes).unwrap().starts_with("daedalus 4\n"));
        let back = read_scene(&bytes).unwrap().root.mesh;
        assert_eq!(back.faces, m.faces);
        assert_eq!(back.holes_of(0), m.holes_of(0));
        assert!(back.holes_of(1).is_empty());
    }

    #[test]
    fn an_older_file_with_a_seamed_ring_opens_with_a_true_hole() {
        // version 2: the ring as two faces and two seams, as Daedalus saved it before faces had holes
        let old = "daedalus 2\nv 0 0 0\nv 9 0 0\nv 9 9 0\nv 0 9 0\nv 2 2 0\nv 7 2 0\nv 7 7 0\nv 2 7 0\n";
        let mut m = Mesh::new();
        for p in [
            [0.0, 0.0, 0.0],
            [9.0, 0.0, 0.0],
            [9.0, 9.0, 0.0],
            [0.0, 9.0, 0.0],
            [2.0, 2.0, 0.0],
            [7.0, 2.0, 0.0],
            [7.0, 7.0, 0.0],
            [2.0, 7.0, 0.0],
        ] {
            m.add_vertex(p);
        }
        m.add_face(vec![0, 1, 2, 3]);
        daedalus_core::imprint::cut_hole_avoiding(&mut m, 0, &[4, 5, 6, 7], &[]).unwrap();
        let mut text = old.to_string();
        for f in &m.faces {
            text.push_str(&format!("f {}\n", f.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ")));
        }
        for [a, b] in &m.seams {
            text.push_str(&format!("s {a} {b}\n"));
        }
        let back = read_scene(text.as_bytes()).unwrap().root.mesh;
        assert_eq!(back.faces.len(), 2);
        assert!(back.seams.is_empty());
        assert_eq!(back.holes.iter().map(Vec::len).sum::<usize>(), 1);
    }
}
