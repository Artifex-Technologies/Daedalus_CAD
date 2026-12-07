//! A Stress Test study as text, kept in the `.ddls` (`Notes::stress`): the part, its supports, load cases and settings, and the
//! last result of every case, so the model opens with its result drawn and nothing is solved again.
//!
//! One line each, the first word naming it:
//!
//! ```text
//! stress 1                       the text's own version
//! part 3 9f2c1d0a7b4e5a60 9f2c...  the part's instance number, a fingerprint of the part's shape when the picks were made,
//!                                and of the shape the saved result belongs to
//! material Mild steel (A36)      the material's name
//! settings 60 0 1 1              cubes along the longest side, the case shown, the result shown, the bend drawn larger
//! supports 4 7                   faces held
//! case 100 0 0 12,13 Case 1      force (N), direction, own weight, load faces ("-": none), name
//! result 1.5                     the seconds the run took; the reports follow
//! report 640 40 0.0025 0 ...     one per case: numbers, then the case's name
//! note text                      a note of the report before it
//! q ...                          a square of its surface: corners, displacements, stresses, face (single precision)
//! ```
//!
//! The picks of a part whose shape has changed since are left behind (their face numbers may not fit any more) and the result
//! is kept, marked as out of date.

use super::{CaseSetup, Stress, DIRECTIONS};
use daedalus_core::model::Model;
use daedalus_fea::{Material, Report, SurfaceQuad};

const VERSION: u32 = 1;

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

impl Stress {
    /// The study as text for the `.ddls`, or None when it cannot be kept: a part inside an open group is found by its number in
    /// the model's top level only.
    pub fn to_text(&self) -> Option<String> {
        if !self.top {
            return None;
        }
        let mut s = format!("stress {VERSION}\n");
        s.push_str(&format!("part {} {:016x} {:016x}\n", self.instance, self.part_hash, self.result_hash));
        s.push_str(&format!("material {}\n", Material::presets().get(self.material).map_or("", |m| m.name.as_str())));
        s.push_str(&format!("settings {} {} {} {}\n", self.divisions, self.active, flag(self.show), flag(self.exaggerate)));
        s.push_str(&format!("supports {}\n", list(&self.supports)));
        for c in &self.cases {
            let loads =
                if c.loads.is_empty() { "-".to_string() } else { c.loads.iter().map(usize::to_string).collect::<Vec<_>>().join(",") };
            s.push_str(&format!("case {} {} {} {} {}\n", c.force, c.direction, flag(c.gravity), loads, one_line(&c.name)));
        }
        if let Some((reports, seconds, _)) = &self.result {
            s.push_str(&format!("result {seconds}\n"));
            for r in reports {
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
                for q in &r.surface {
                    s.push('q');
                    for p in q.corners.iter().chain(&q.displacement) {
                        for c in p {
                            s.push_str(&format!(" {}", *c as f32));
                        }
                    }
                    for c in q.stress {
                        s.push_str(&format!(" {}", c as f32));
                    }
                    s.push_str(&format!(" {}\n", q.face.map_or("-".to_string(), |f| f.to_string())));
                }
            }
        }
        Some(s.trim_end().to_string())
    }

    /// A study read back from `text` (what [`Stress::to_text`] wrote) for the model's top-level instance it names. Its result
    /// is as the file had it; when the part's shape is not the one it was made on, the picks are left out and the result is
    /// out of date.
    pub fn from_text(model: &Model, text: &str) -> Result<Stress, String> {
        let bad = |what: &str| format!("the saved Stress Test is not readable ({what})");
        let mut lines = text.lines();
        match lines.next().and_then(|l| l.strip_prefix("stress ")).and_then(|v| v.trim().parse::<u32>().ok()) {
            Some(v) if v <= VERSION => {}
            Some(_) => return Err("the saved Stress Test is from a newer Daedalus".into()),
            None => return Err(bad("no version")),
        }
        let mut instance = None;
        let (mut saved_part, mut saved_result) = (0u64, 0u64);
        let mut material = String::new();
        let (mut divisions, mut active, mut show, mut exaggerate) = (0usize, 0usize, false, true);
        let mut supports = Vec::new();
        let mut cases: Vec<CaseSetup> = Vec::new();
        let mut seconds = None;
        let mut reports: Vec<Report> = Vec::new();
        for line in lines {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let num = |w: Option<&str>| w.and_then(|w| w.parse::<f64>().ok()).filter(|x| !x.is_nan());
            match key {
                "part" => {
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    let [i, a, b] = w[..] else { return Err(bad("part")) };
                    instance = Some(i.parse::<usize>().map_err(|_| bad("part"))?);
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
                    supports = rest.split_whitespace().map(|w| w.parse::<usize>().map_err(|_| bad("supports"))).collect::<Result<_, _>>()?
                }
                "case" => {
                    let mut w = rest.splitn(5, ' ');
                    let force = num(w.next()).ok_or_else(|| bad("case"))?;
                    let direction = w.next().and_then(|d| d.parse::<usize>().ok()).ok_or_else(|| bad("case"))?;
                    let gravity = w.next() == Some("1");
                    let loads = match w.next() {
                        Some("-") => vec![],
                        Some(l) => l.split(',').map(|f| f.parse::<usize>().map_err(|_| bad("case"))).collect::<Result<_, _>>()?,
                        None => return Err(bad("case")),
                    };
                    let name = w.next().ok_or_else(|| bad("case"))?.to_string();
                    cases.push(CaseSetup { name, loads, force, direction: direction.min(DIRECTIONS.len() - 1), gravity });
                }
                "result" => seconds = Some(num(Some(rest.trim())).ok_or_else(|| bad("result"))?),
                "report" => reports.push(read_report(rest).ok_or_else(|| bad("report"))?),
                "note" => reports.last_mut().ok_or_else(|| bad("note"))?.notes.push(rest.to_string()),
                "q" => reports.last_mut().ok_or_else(|| bad("surface"))?.surface.push(read_quad(rest).ok_or_else(|| bad("surface"))?),
                _ => return Err(bad("unknown line")),
            }
        }
        let instance = instance.ok_or_else(|| bad("no part"))?;
        let mut s = Stress::new(model, instance)?;
        let same = saved_part == s.part_hash;
        let faces = s.mesh.faces.len();
        if cases.is_empty() {
            cases.push(CaseSetup::new(1));
        }
        s.supports = if same { supports.into_iter().filter(|f| *f < faces).collect() } else { vec![] };
        for c in &mut cases {
            c.loads = if same { c.loads.iter().copied().filter(|f| *f < faces).collect() } else { vec![] };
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
