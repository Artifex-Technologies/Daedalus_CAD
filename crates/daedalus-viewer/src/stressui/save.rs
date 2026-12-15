//! A Stress Test study as text, kept in the `.ddls` (`Notes::stress`): the part, its supports, load cases and settings, and the
//! last result of every case, so the model opens with its result drawn and nothing is solved again.
//!
//! One line each, the first word naming it:
//!
//! ```text
//! stress 3                       the text's own version
//! part 1/3 9f2c1d0a7b4e5a60 9f2c...  where the part is: the numbers of the groups and components it is inside, from the top
//!                                level down, and its own (`3`: instance 3 of the top level; `1/3`: instance 3 inside instance
//!                                1); a fingerprint of the part's shape when the picks were made, and of the shape the saved
//!                                result belongs to
//! material Mild steel (A36)      the material's name
//! settings 60 0 1 1              cubes along the longest side, the case shown, the result shown, the bend drawn larger
//! supports 4 7                   faces held, each by its identity (`@` and its number for a face without one of its own: a
//!                                face of a group or component placed more than once in the part)
//! case 100 0 0 12,13 Case 1      force (N), direction, own weight, load faces as above ("-": none), name
//! result 1.5                     the seconds the run took; the surfaces and reports follow
//! surface 2402 2400              the surface the reports after it are drawn on: its corners and squares, on the lines after it
//! p 0.0125 0 0.01                a corner (single precision)
//! s 0 1 2 3 4                    a square: its corners' numbers (from 0) and the face it lies on ("-": none)
//! report 640 40 0.0025 0 ...     one per case: numbers, then the case's name
//! note text                      a note of the report before it
//! v -1.235e-6 0 3.2e-5 5.988e7   the report's displacement (m) and stress (Pa) at each corner of its surface, in the corners'
//!                                order (four significant digits)
//! ```
//!
//! The cases of a run are drawn on the same squares, so the corners and squares are written once and each case adds only its
//! values. Version 1 (still read) named a part in the top level only (`part 3`) and wrote each square on a line of its own:
//! `q`, its corners, their displacements and stresses (single precision) and its face, 29 words. Versions 1 and 2 (still read)
//! wrote the picked faces by their numbers. A study is written in the oldest version that holds it, so an earlier Daedalus
//! reads it: version 1 for a part in the top level with no picks and no result, version 2 for one with no picks.
//!
//! When the part's shape has changed since, a face picked by its identity is found again wherever its number went (a face
//! that is gone is left behind), a face picked by its number is left behind (that number may not fit any more), and the
//! result is kept, marked as out of date.

use super::{CaseSetup, Stress, DIRECTIONS};
use daedalus_core::model::Model;
use daedalus_core::FaceId;
use daedalus_fea::{Material, Report, SurfaceQuad};
use std::collections::HashMap;

const VERSION: u32 = 3;

/// A fingerprint of a part's shape (FNV-1a over its triangles' corners to a nanometre): the same part reads the same, an
/// edit that moves anything changes it.
pub(super) fn fingerprint(part: &daedalus_fea::Part) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |v: i64| {
        for b in v.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(part.triangles.len() as i64);
    for t in &part.triangles {
        for p in t {
            for c in p {
                eat((c * 1e9).round() as i64);
            }
        }
    }
    h
}

fn flag(b: bool) -> u8 {
    u8::from(b)
}

fn list(v: &[usize]) -> String {
    v.iter().map(usize::to_string).collect::<Vec<_>>().join(" ")
}

/// A picked face as it is read: by its identity, or by its number (versions 1 and 2, and a face without an identity of its
/// own).
enum Pick {
    Id(FaceId),
    Number(usize),
}

impl Pick {
    /// A pick as `version` wrote it.
    fn read(w: &str, version: u32) -> Option<Pick> {
        match (w.strip_prefix('@'), version >= 3) {
            (Some(n), true) => n.parse().ok().map(Pick::Number),
            (None, true) => w.parse().ok().filter(|&id| id != 0).map(Pick::Id),
            (None, false) => w.parse().ok().map(Pick::Number),
            (Some(_), false) => None,
        }
    }
}

/// `x` to four significant digits, as short as that is written: "5.988e7", "-1.2e-6", "3.5", "0".
fn four(x: f64) -> String {
    let e = format!("{x:.3e}");
    // NaN and the infinities have no exponent (and are not read back)
    let Some((m, exp)) = e.split_once('e') else { return e };
    let m = m.trim_end_matches('0').trim_end_matches('.');
    if exp == "0" {
        m.to_string()
    } else {
        format!("{m}e{exp}")
    }
}

/// Whether two surfaces are the same squares: the same corners, on the same faces.
fn same_squares(a: &[SurfaceQuad], b: &[SurfaceQuad]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.corners == q.corners && p.face == q.face)
}

/// The reports with their surfaces: a surface for each run of reports drawn on the same squares, then those reports, each
/// with its values at the surface's corners.
fn write_result(s: &mut String, reports: &[Report]) {
    let mut first = 0;
    while first < reports.len() {
        let end =
            (first + 1..reports.len()).find(|&r| !same_squares(&reports[r].surface, &reports[first].surface)).unwrap_or(reports.len());
        let run = &reports[first..end];
        // a corner for each place with its values in every one of these reports (the squares that meet there share it), as the
        // square and the corner of it where it was met first
        let mut at: HashMap<Vec<u64>, usize> = HashMap::new();
        let mut corners: Vec<(usize, usize)> = Vec::new();
        let squares: Vec<[usize; 4]> = (0..run[0].surface.len())
            .map(|q| {
                std::array::from_fn(|c| {
                    let mut key: Vec<u64> = run[0].surface[q].corners[c].iter().map(|x| x.to_bits()).collect();
                    for r in run {
                        let sq = &r.surface[q];
                        key.extend(sq.displacement[c].iter().chain([&sq.stress[c]]).map(|x| x.to_bits()));
                    }
                    *at.entry(key).or_insert_with(|| {
                        corners.push((q, c));
                        corners.len() - 1
                    })
                })
            })
            .collect();
        s.push_str(&format!("surface {} {}\n", corners.len(), squares.len()));
        for &(q, c) in &corners {
            let p = run[0].surface[q].corners[c];
            s.push_str(&format!("p {} {} {}\n", p[0] as f32, p[1] as f32, p[2] as f32));
        }
        for (ids, q) in squares.iter().zip(&run[0].surface) {
            s.push_str(&format!("s {} {}\n", list(ids), q.face.map_or("-".to_string(), |f| f.to_string())));
        }
        for r in run {
            write_report(s, r);
            for &(q, c) in &corners {
                let (d, stress) = (r.surface[q].displacement[c], r.surface[q].stress[c]);
                s.push_str(&format!("v {} {} {} {}\n", four(d[0]), four(d[1]), four(d[2]), four(stress)));
            }
        }
        first = end;
    }
}

fn write_report(s: &mut String, r: &Report) {
    s.push_str(&format!(
        "report {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}\n",
        r.cubes,
        r.divisions,
        r.cube_size,
        flag(r.shells),
        r.max_stress,
        v3(r.max_stress_at),
        r.max_displacement,
        v3(r.max_displacement_at),
        r.safety_factor,
        r.mass,
        r.volume_error,
        r.iterations,
        flag(r.converged),
        v3(r.reaction),
        one_line(&r.case)
    ));
    for n in &r.notes {
        s.push_str(&format!("note {}\n", one_line(n)));
    }
}

/// A surface as it is read: how many corners and squares its `surface` line gives it, and those read so far.
struct Surface {
    size: (usize, usize),
    corners: Vec<[f64; 3]>,
    squares: Vec<([usize; 4], Option<usize>)>,
}

impl Stress {
    /// The study as text for the `.ddls`.
    pub fn to_text(&self) -> String {
        // the oldest version that holds the study, so an earlier Daedalus reads it: picks by identity need this one, a part
        // inside a group or a result version 2
        let picks = !self.supports.is_empty() || self.cases.iter().any(|c| !c.loads.is_empty());
        let version = if picks {
            VERSION
        } else if self.open.is_empty() && self.result.is_none() {
            1
        } else {
            2
        };
        // a face by its identity, so an edit that renumbers the part's faces finds it again
        let pick = |&f: &usize| match self.mesh.face_id(f) {
            0 => format!("@{f}"),
            id => id.to_string(),
        };
        let mut s = format!("stress {version}\n");
        let place = self.open.iter().chain([&self.instance]).map(usize::to_string).collect::<Vec<_>>().join("/");
        s.push_str(&format!("part {place} {:016x} {:016x}\n", self.part_hash, self.result_hash));
        s.push_str(&format!("material {}\n", Material::presets().get(self.material).map_or("", |m| m.name.as_str())));
        s.push_str(&format!("settings {} {} {} {}\n", self.divisions, self.active, flag(self.show), flag(self.exaggerate)));
        s.push_str(&format!("supports {}\n", self.supports.iter().map(pick).collect::<Vec<_>>().join(" ")));
        for c in &self.cases {
            let loads = if c.loads.is_empty() { "-".to_string() } else { c.loads.iter().map(pick).collect::<Vec<_>>().join(",") };
            s.push_str(&format!("case {} {} {} {} {}\n", c.force, c.direction, flag(c.gravity), loads, one_line(&c.name)));
        }
        if let Some((reports, seconds, _)) = &self.result {
            s.push_str(&format!("result {seconds}\n"));
            write_result(&mut s, reports);
        }
        s.trim_end().to_string()
    }

    /// A study read back from `text` (what [`Stress::to_text`] wrote) for the instance it names, whichever groups are open.
    /// Its result is as the file had it; when the part's shape is not the one it was made on, the result is out of date and
    /// only the picks found by their faces' identities are kept.
    pub fn from_text(model: &Model, text: &str) -> Result<Stress, String> {
        let bad = |what: &str| format!("the saved Stress Test is not readable ({what})");
        let mut lines = text.lines();
        let version = match lines.next().and_then(|l| l.strip_prefix("stress ")).and_then(|v| v.trim().parse::<u32>().ok()) {
            Some(v) if v <= VERSION => v,
            Some(_) => return Err("the saved Stress Test is from a newer Daedalus".into()),
            None => return Err(bad("no version")),
        };
        let mut place: Vec<usize> = Vec::new();
        let (mut saved_part, mut saved_result) = (0u64, 0u64);
        let mut material = String::new();
        let (mut divisions, mut active, mut show, mut exaggerate) = (0usize, 0usize, false, true);
        let mut supports: Vec<Pick> = Vec::new();
        let mut cases: Vec<CaseSetup> = Vec::new();
        // each case's load faces, as they were saved
        let mut loads: Vec<Vec<Pick>> = Vec::new();
        let mut seconds = None;
        let mut reports: Vec<Report> = Vec::new();
        let mut surfaces: Vec<Surface> = Vec::new();
        // for each report: the surface it is drawn on (the last one before it), and its values at that surface's corners
        let mut values: Vec<(Option<usize>, Vec<[f64; 4]>)> = Vec::new();
        for line in lines {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let num = |w: Option<&str>| w.and_then(|w| w.parse::<f64>().ok()).filter(|x| !x.is_nan());
            match key {
                "part" => {
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    let [p, a, b] = w[..] else { return Err(bad("part")) };
                    place = p.split('/').map(|i| i.parse::<usize>().map_err(|_| bad("part"))).collect::<Result<_, _>>()?;
                    saved_part = u64::from_str_radix(a, 16).map_err(|_| bad("part"))?;
                    saved_result = u64::from_str_radix(b, 16).map_err(|_| bad("part"))?;
                }
                "material" => material = rest.to_string(),
                "settings" => {
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    let [d, a, s, e] = w[..] else { return Err(bad("settings")) };
                    let p = |x: &str| x.parse::<usize>().map_err(|_| bad("settings"));
                    (divisions, active, show, exaggerate) = (p(d)?, p(a)?, p(s)? != 0, p(e)? != 0);
                }
                "supports" => {
                    supports =
                        rest.split_whitespace().map(|w| Pick::read(w, version).ok_or_else(|| bad("supports"))).collect::<Result<_, _>>()?
                }
                "case" => {
                    let mut w = rest.splitn(5, ' ');
                    let force = num(w.next()).ok_or_else(|| bad("case"))?;
                    let direction = w.next().and_then(|d| d.parse::<usize>().ok()).ok_or_else(|| bad("case"))?;
                    let gravity = w.next() == Some("1");
                    loads.push(match w.next() {
                        Some("-") => vec![],
                        Some(l) => l.split(',').map(|f| Pick::read(f, version).ok_or_else(|| bad("case"))).collect::<Result<_, _>>()?,
                        None => return Err(bad("case")),
                    });
                    let name = w.next().ok_or_else(|| bad("case"))?.to_string();
                    cases.push(CaseSetup { name, loads: vec![], force, direction: direction.min(DIRECTIONS.len() - 1), gravity });
                }
                "result" => seconds = Some(num(Some(rest.trim())).ok_or_else(|| bad("result"))?),
                "report" => {
                    reports.push(read_report(rest).ok_or_else(|| bad("report"))?);
                    values.push((surfaces.len().checked_sub(1), Vec::new()));
                }
                "note" => reports.last_mut().ok_or_else(|| bad("note"))?.notes.push(rest.to_string()),
                "q" if version < 2 => {
                    reports.last_mut().ok_or_else(|| bad("surface"))?.surface.push(read_quad(rest).ok_or_else(|| bad("surface"))?)
                }
                "surface" if version >= 2 => {
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    let [corners, squares] = w[..] else { return Err(bad("surface")) };
                    let n = |x: &str| x.parse::<usize>().map_err(|_| bad("surface"));
                    surfaces.push(Surface { size: (n(corners)?, n(squares)?), corners: Vec::new(), squares: Vec::new() });
                }
                "p" if version >= 2 => {
                    let s = surfaces.last_mut().filter(|s| s.corners.len() < s.size.0).ok_or_else(|| bad("surface"))?;
                    s.corners.push(finite::<3>(rest).ok_or_else(|| bad("surface"))?);
                }
                "s" if version >= 2 => {
                    let s = surfaces.last_mut().filter(|s| s.squares.len() < s.size.1).ok_or_else(|| bad("surface"))?;
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    let [a, b, c, d, face] = w[..] else { return Err(bad("surface")) };
                    let corner = |x: &str| x.parse::<usize>().ok().filter(|&i| i < s.size.0).ok_or_else(|| bad("surface"));
                    let face = if face == "-" { None } else { Some(face.parse::<usize>().map_err(|_| bad("surface"))?) };
                    s.squares.push(([corner(a)?, corner(b)?, corner(c)?, corner(d)?], face));
                }
                "v" if version >= 2 => {
                    values.last_mut().ok_or_else(|| bad("surface"))?.1.push(finite::<4>(rest).ok_or_else(|| bad("surface"))?)
                }
                _ => return Err(bad("unknown line")),
            }
        }
        if surfaces.iter().any(|s| (s.corners.len(), s.squares.len()) != s.size) {
            return Err(bad("surface"));
        }
        for (r, (on, vals)) in reports.iter_mut().zip(&values) {
            let Some(s) = on.map(|k| &surfaces[k]) else {
                if vals.is_empty() {
                    continue;
                }
                return Err(bad("surface"));
            };
            if vals.len() != s.corners.len() {
                return Err(bad("surface"));
            }
            r.surface = s
                .squares
                .iter()
                .map(|&(ids, face)| SurfaceQuad {
                    corners: ids.map(|i| s.corners[i]),
                    displacement: ids.map(|i| [vals[i][0], vals[i][1], vals[i][2]]),
                    stress: ids.map(|i| vals[i][3]),
                    face,
                })
                .collect();
        }
        let instance = place.pop().ok_or_else(|| bad("no part"))?;
        let mut s = Stress::at(model, &place, instance)?;
        let same = saved_part == s.part_hash;
        let faces = s.mesh.faces.len();
        let at = s.faces_by_id();
        // a face by its identity wherever its number went, one by its number only on the shape it was picked on
        let find = |p: &Pick| match *p {
            Pick::Id(id) => at.get(&id).copied(),
            Pick::Number(f) => (same && f < faces).then_some(f),
        };
        s.supports = supports.iter().filter_map(find).collect();
        for (c, l) in cases.iter_mut().zip(&loads) {
            c.loads = l.iter().filter_map(find).collect();
        }
        if cases.is_empty() {
            cases.push(CaseSetup::new(1));
        }
        s.active = active.min(cases.len() - 1);
        s.cases = cases;
        s.material = Material::presets().iter().position(|m| m.name == material).unwrap_or(0);
        s.divisions = divisions;
        s.exaggerate = exaggerate;
        if let (Some(seconds), false) = (seconds, reports.is_empty() || reports.len() > s.cases.len()) {
            s.result_hash = saved_result;
            // a result of another shape is kept, but not as this model's: a state no model state is
            let state = if saved_result == s.part_hash { s.state } else { u64::MAX };
            s.result = Some((reports, seconds, state));
            s.show = show;
        }
        Ok(s)
    }
}

fn one_line(t: &str) -> String {
    t.replace(['\n', '\r'], " ")
}

fn v3(p: [f64; 3]) -> String {
    format!("{} {} {}", p[0], p[1], p[2])
}

/// The `N` numbers `rest` holds, when it holds that many and no more, all finite.
fn finite<const N: usize>(rest: &str) -> Option<[f64; N]> {
    let w: Vec<&str> = rest.split_whitespace().collect();
    if w.len() != N {
        return None;
    }
    let mut n = [0.0; N];
    for (x, w) in n.iter_mut().zip(w) {
        *x = w.parse::<f64>().ok().filter(|v| v.is_finite())?;
    }
    Some(n)
}

fn read_report(rest: &str) -> Option<Report> {
    // 20 numbers, then the case's name (which may hold spaces)
    let mut w = rest.splitn(21, ' ');
    let mut f = || w.next()?.parse::<f64>().ok();
    let cubes = f()? as usize;
    let divisions = f()? as usize;
    let cube_size = f()?;
    let shells = f()? != 0.0;
    let max_stress = f()?;
    let max_stress_at = [f()?, f()?, f()?];
    let max_displacement = f()?;
    let max_displacement_at = [f()?, f()?, f()?];
    let safety_factor = f()?;
    let mass = f()?;
    let volume_error = f()?;
    let iterations = f()? as usize;
    let converged = f()? != 0.0;
    let reaction = [f()?, f()?, f()?];
    let case = w.next()?.to_string();
    Some(Report {
        case,
        cubes,
        divisions,
        cube_size,
        shells,
        max_stress,
        max_stress_at,
        max_displacement,
        max_displacement_at,
        safety_factor,
        mass,
        volume_error,
        iterations,
        converged,
        reaction,
        surface: vec![],
        notes: vec![],
    })
}

/// A square as version 1 wrote it (`q`): its corners, their displacements and stresses (single precision) and its face.
fn read_quad(rest: &str) -> Option<SurfaceQuad> {
    let w: Vec<&str> = rest.split_whitespace().collect();
    if w.len() != 29 {
        return None;
    }
    let mut n = [0.0f64; 28];
    for (k, x) in n.iter_mut().enumerate() {
        *x = f64::from(w[k].parse::<f32>().ok().filter(|v| v.is_finite())?);
    }
    let face = match w[28] {
        "-" => None,
        f => Some(f.parse::<usize>().ok()?),
    };
    Some(SurfaceQuad {
        corners: std::array::from_fn(|c| [n[c * 3], n[c * 3 + 1], n[c * 3 + 2]]),
        displacement: std::array::from_fn(|c| [n[12 + c * 3], n[13 + c * 3], n[14 + c * 3]]),
        stress: [n[24], n[25], n[26], n[27]],
        face,
    })
}
