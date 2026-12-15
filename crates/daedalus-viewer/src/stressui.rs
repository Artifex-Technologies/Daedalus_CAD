//! Stress Test (Tools > Stress Test, and its panel in the tray): will a part hold?
//!
//! Click a solid group or component, then the faces that hold it (supports, shown blue) and the faces that are pushed (loads,
//! shown orange); give the force, its direction and the material; Run. The part is filled with cubes and solved
//! (`daedalus_fea`) on a thread of its own, so the window stays live; the result paints the part from blue (no stress) to red
//! (the highest), bent by the load (exaggerated so the bend can be seen), with the highest stress, the safety factor against
//! the material's yield strength and the largest deflection in the panel.
//!
//! A test may hold several load cases (Case 1, Case 2, ...): each has its own load faces, force, direction and weight, over
//! the same supports and material. One Run solves them all; the case picker chooses which one the panel and the part show,
//! and the colours and the bend are scaled to the worst case so the cases can be compared.
//!
//! Linear and static only: the material stays springy and deflections are small. Buckling, fatigue, bolts, welds and contact
//! are not modelled; the panel says so.
//!
//! When CalculiX (`ccx`) is installed, the panel also runs the same cubes in it (Run in CalculiX, its result shown as our own)
//! and exports the study as a CalculiX input deck to run elsewhere (`daedalus_fea::calculix`), with Run's limits on the number
//! of cubes; without it the two buttons are not there. A CalculiX run or an export works on its own thread, as Run does; a
//! stress test dropped during one (the app quits) stops CalculiX and removes its files, or lets the export finish its file.

mod save;

use crate::ui::{panel_head, UiAction, UiView};
use daedalus_core::halfedge::HalfEdgeMesh;
use daedalus_core::mesh::{Mesh, Paint};
use daedalus_core::model::Model;
use daedalus_fea::calculix::Stop;
use daedalus_fea::{Load, LoadCase, Material, Part, Report, Study};
use egui::{Color32, RichText};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

pub const DIRECTIONS: [&str; 8] =
    ["Down (−Z)", "Up (+Z)", "Along +X (red)", "Along −X", "Along +Y (green)", "Along −Y", "Into the faces", "Out of the faces"];

/// Supports are drawn this blue, loads this orange.
const SUPPORT: [u8; 3] = [40, 110, 230];
const LOAD: [u8; 3] = [240, 140, 20];

/// What the panel's fields hold: the active case's force (N), its direction (index into `DIRECTIONS`) and the part's own
/// weight, and, for all cases, the material (index into `Material::presets`) and the cubes along the part's longest side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub force: f64,
    pub direction: usize,
    pub gravity: bool,
    pub material: usize,
    pub divisions: usize,
}

/// One load case as it is set up: the faces pushed, the force and its direction, and whether the part's weight is added.
#[derive(Clone, Debug, PartialEq)]
struct CaseSetup {
    name: String,
    loads: Vec<usize>,
    force: f64,
    direction: usize,
    gravity: bool,
}

impl CaseSetup {
    fn new(n: usize) -> CaseSetup {
        CaseSetup { name: format!("Case {n}"), loads: vec![], force: 100.0, direction: 0, gravity: false }
    }
}

/// A result, as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct ResultView {
    pub case: String,
    pub max_mpa: f64,
    pub yield_mpa: f64,
    pub safety: f64,
    pub max_mm: f64,
    pub mass_kg: f64,
    /// Cubes, or shell elements when the part was worked out as a plate.
    pub cubes: usize,
    pub cube_mm: f64,
    pub shells: bool,
    pub seconds: f64,
    pub converged: bool,
    pub notes: Vec<String>,
    /// The scale the bend is drawn at (1: true size).
    pub scale: f64,
    /// The highest stress over all the cases, MPa: what the colour key ends at.
    pub key_mpa: f64,
    /// Every case's name, highest stress (MPa) and safety factor, when there is more than one.
    pub cases: Vec<(String, f64, f64)>,
}

/// What the Stress Test panel shows.
#[derive(Clone, Debug, PartialEq)]
pub struct StressView {
    /// The part being tested (None: none picked yet).
    pub name: Option<String>,
    /// Clicks add supports (true) or loads.
    pub hold: bool,
    pub supports: usize,
    /// The load faces of the active case.
    pub loads: usize,
    /// The load cases' names and which one is being set up (and shown).
    pub cases: Vec<String>,
    pub active: usize,
    pub settings: Settings,
    /// A sheet-metal part's thickness (mm), and the part's longest side (mm), for the cube size.
    pub thickness_mm: Option<f64>,
    pub longest_mm: f64,
    /// The part is a flat plate: it is worked out with shell elements, not cubes.
    pub plate: bool,
    /// Running: how far, and what it is doing.
    pub running: Option<(f32, String)>,
    pub result: Option<ResultView>,
    /// How many cases the last run solved (a case made since has no result yet).
    pub solved: usize,
    pub error: Option<String>,
    pub show: bool,
    pub exaggerate: bool,
    /// The model changed since the result was worked out.
    pub stale: bool,
    /// The result was opened from a file and the part has changed since it was worked out.
    pub outdated: bool,
    /// CalculiX's solver is installed: the study can be run in it and exported for it.
    pub calculix: bool,
}

/// What a job's thread leaves when it is done: a run's report for each load case, or the file an export wrote; or why not.
enum Finished {
    Run(Result<Vec<Report>, String>),
    Export(Result<PathBuf, String>),
}

type Done = Arc<Mutex<Option<Finished>>>;

/// What a job does on its thread.
enum Work {
    /// Our own solver.
    Run,
    /// CalculiX's solver (`ccx` at this path), stopped through the `Stop` when the job is dropped.
    Calculix(PathBuf, Arc<Stop>),
    /// The study written as a CalculiX input deck to this file.
    Export(PathBuf),
}

struct Job {
    progress: Arc<Mutex<(f32, String)>>,
    done: Done,
    started: Instant,
    state: u64,
    thread: Option<JoinHandle<()>>,
    /// A CalculiX run's stop.
    stop: Option<Arc<Stop>>,
    /// An export.
    export: bool,
}

/// A job dropped before it is done (the app quits, another model is opened): our own solver's thread is left to end with the
/// app; CalculiX is stopped and, while its files are out, waited for, so `ccx` is not left running and its folder is removed;
/// an export is waited for, so its file is not left cut short.
impl Drop for Job {
    fn drop(&mut self) {
        let wait = self.export || self.stop.as_ref().is_some_and(|s| s.stop());
        if let (true, Some(thread)) = (wait, self.thread.take()) {
            let _ = thread.join();
        }
    }
}

/// A stress test under way: the part, its picks and settings, and the last result.
pub struct Stress {
    pub instance: usize,
    /// The model state the part was read at (a change to the model makes a new part to read).
    pub state: u64,
    name: String,
    /// The part in model coordinates (metres), face numbers as the display numbers the instance's faces.
    mesh: Mesh,
    part: Part,
    thickness_mm: Option<f64>,
    plate: bool,
    pub hold: bool,
    /// The part is in the model's top level (not inside an open group): only then can the study be saved with the model.
    top: bool,
    /// A fingerprint of the part as read, and of the part the result (if any) was worked out on: they differ when a saved
    /// result was kept for a part that has changed since.
    part_hash: u64,
    result_hash: u64,
    supports: Vec<usize>,
    cases: Vec<CaseSetup>,
    /// The case being set up, and the one the panel and the part show.
    active: usize,
    material: usize,
    divisions: usize,
    job: Option<Job>,
    /// A report per case (as many as the cases were when it was run), the seconds it took and the model state it was run on.
    result: Option<(Vec<Report>, f64, u64)>,
    error: Option<String>,
    pub show: bool,
    pub exaggerate: bool,
    /// The result drawn (exaggerated or not, which case), with its triangles.
    drawn: Option<(bool, usize, Mesh, crate::pieces::Tris)>,
    /// The part with its supports and loads painted, with its triangles.
    painted: Option<(Mesh, crate::pieces::Tris)>,
    /// CalculiX's solver, when it is installed (looked for when the part is read).
    calculix: Option<PathBuf>,
}

/// Instance `i` of the open context as a part: its faces in model coordinates, closed all round.
fn read_part(model: &Model, i: usize) -> Result<(String, Mesh, Part, Option<f64>), String> {
    let inst = *model.instances().get(i).ok_or("that is not a group or component here")?;
    let def = model.definition(inst.def).ok_or("that group has no definition")?;
    let (inside, _) = model.parts();
    let mut mesh = inside.into_iter().find(|(j, _)| *j == i).map(|(_, m)| m).ok_or("that group is not here")?;
    // the faces' identities, so picks can follow their faces through an edit
    mesh.face_ids = model.part_face_ids(i);
    let closed = HalfEdgeMesh::from_mesh(&mesh).map(|h| h.is_closed()).unwrap_or(false);
    if !closed || mesh.faces.is_empty() {
        return Err(format!(
            "{} is not a solid (it must be closed all round, every edge between two faces); Tools > Solid Inspector finds the gaps",
            def.name
        ));
    }
    let mut part = Part::default();
    for (f, tris) in mesh.face_triangles().iter().enumerate() {
        for t in tris {
            part.triangles.push(t.map(|v| mesh.positions[v as usize]));
            part.face_of.push(f);
        }
    }
    let thickness = def.part.as_deref().and_then(|j| daedalus_sheet::part::SheetPart::from_text(j).ok()).map(|p| p.thickness());
    Ok((def.name.clone(), mesh, part, thickness))
}

fn longest(part: &Part) -> f64 {
    let (lo, hi) = daedalus_fea::voxel::bounds(&part.triangles);
    (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max)
}

/// Cubes along the longest side: enough for two across a sheet's thickness (as many as allowed), else 0 (the solver chooses:
/// the coarsest grid that fills the part's volume).
fn suggested_divisions(longest_m: f64, thickness_mm: Option<f64>) -> usize {
    match thickness_mm {
        Some(t) if t > 0.0 => ((longest_m * 1000.0 / (t / 2.0)).ceil() as usize).clamp(40, 300),
        _ => 0,
    }
}

/// A force typed with its unit: N (the default), kN, kg or kgf (its weight), lb or lbf.
pub fn parse_force(text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e')).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let v: f64 = num.trim().parse().ok()?;
    let factor = match unit.trim() {
        "" | "n" => 1.0,
        "kn" => 1000.0,
        "kg" | "kgf" => 9.80665,
        "lb" | "lbs" | "lbf" => 4.448_222,
        _ => return None,
    };
    Some(v * factor).filter(|f| f.is_finite())
}

/// Blue (none) through cyan, green and yellow to red (`t` = 1, the highest).
fn ramp(t: f64) -> [u8; 3] {
    let stops: [[f64; 3]; 5] = [[0.15, 0.3, 0.95], [0.1, 0.8, 0.95], [0.2, 0.85, 0.3], [0.98, 0.85, 0.15], [0.92, 0.15, 0.1]];
    let x = t.clamp(0.0, 1.0) * 4.0;
    let i = (x.floor() as usize).min(3);
    let f = x - i as f64;
    std::array::from_fn(|c| ((stops[i][c] * (1.0 - f) + stops[i + 1][c] * f) * 255.0).round() as u8)
}

impl Stress {
    /// A stress test of instance `i`.
    pub fn new(model: &Model, i: usize) -> Result<Stress, String> {
        let (name, mesh, part, thickness_mm) = read_part(model, i)?;
        let divisions = suggested_divisions(longest(&part), thickness_mm);
        let plate = daedalus_fea::shell::plate(&part).is_some();
        let part_hash = save::fingerprint(&part);
        Ok(Stress {
            instance: i,
            state: model.state(),
            name,
            mesh,
            part,
            thickness_mm,
            plate,
            hold: true,
            top: model.open_depth() == 0,
            part_hash,
            result_hash: part_hash,
            supports: vec![],
            cases: vec![CaseSetup::new(1)],
            active: 0,
            material: 0,
            divisions,
            job: None,
            result: None,
            error: None,
            show: false,
            exaggerate: true,
            drawn: None,
            painted: None,
            calculix: daedalus_fea::calculix::find(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// A fingerprint of what a save keeps of the study (see `to_text`), cheap enough for every frame: it changes when a
    /// setting, a pick, a case or the result does. None when the study is not kept with the model (a part in an open group).
    pub fn saved_key(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        if !self.top {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.instance, self.part_hash, self.result_hash, self.material, self.divisions, self.active).hash(&mut h);
        (self.show, self.exaggerate, &self.supports).hash(&mut h);
        for c in &self.cases {
            (&c.name, &c.loads, c.force.to_bits(), c.direction, c.gravity).hash(&mut h);
        }
        // a new run's result took its own time to work out: its seconds tell it from the one before
        self.result.as_ref().map(|(reports, seconds, _)| (reports.len(), seconds.to_bits())).hash(&mut h);
        Some(h.finish())
    }

    /// What the panel's fields hold now.
    pub fn settings(&self) -> Settings {
        let c = &self.cases[self.active];
        Settings { force: c.force, direction: c.direction, gravity: c.gravity, material: self.material, divisions: self.divisions }
    }

    pub fn set_settings(&mut self, s: Settings) {
        let c = &mut self.cases[self.active];
        (c.force, c.direction, c.gravity) = (s.force, s.direction, s.gravity);
        (self.material, self.divisions) = (s.material, s.divisions);
    }

    /// Takes over the load cases' forces and the material of a test of the same part read before an edit, and its face picks:
    /// a face that is still in the part (by its identity, wherever its number went) stays a support or a load.
    pub fn keep_settings(&mut self, old: &Stress) {
        let at: std::collections::HashMap<daedalus_core::FaceId, usize> =
            self.mesh.face_ids.iter().enumerate().filter(|(_, &id)| id != 0).map(|(i, &id)| (id, i)).collect();
        let carry = |picks: &[usize]| -> Vec<usize> { picks.iter().filter_map(|&f| at.get(&old.mesh.face_id(f)).copied()).collect() };
        self.supports = carry(&old.supports);
        self.cases = old.cases.iter().map(|c| CaseSetup { loads: carry(&c.loads), ..c.clone() }).collect();
        self.active = old.active;
        (self.material, self.divisions) = (old.material, old.divisions);
    }

    /// Makes another load case and makes it the one being set up.
    pub fn add_case(&mut self) {
        let n = (1..).find(|n| !self.cases.iter().any(|c| c.name == format!("Case {n}"))).unwrap_or(self.cases.len() + 1);
        self.cases.push(CaseSetup::new(n));
        self.active = self.cases.len() - 1;
        self.drawn = None;
    }

    /// Drops the active case (never the last one). The results were for the cases as they were: they are dropped with it.
    pub fn remove_case(&mut self) {
        if self.cases.len() > 1 {
            self.cases.remove(self.active);
            self.active = self.active.min(self.cases.len() - 1);
            self.result = None;
            self.show = false;
            self.drawn = None;
        }
    }

    /// The case being set up, and shown, is `i`.
    pub fn select_case(&mut self, i: usize) {
        if i < self.cases.len() {
            self.active = i;
            self.drawn = None;
        }
    }

    /// A click on the part: the face under it becomes a support or a load (or stops being one). Returns a message.
    pub fn pick(&mut self, point: [f64; 3]) -> String {
        let Some(f) = daedalus_fea::nearest_face(&self.part, point) else { return "that part has no faces".into() };
        self.show = false;
        // a face holds the part or is pushed, never both: a support is no load in any case
        let (list, what) = if self.hold {
            for c in &mut self.cases {
                c.loads.retain(|x| *x != f);
            }
            (&mut self.supports, "support")
        } else {
            self.supports.retain(|x| *x != f);
            (&mut self.cases[self.active].loads, "load")
        };
        if let Some(at) = list.iter().position(|x| *x == f) {
            list.remove(at);
            format!("Stress Test: that face is no longer a {what}.")
        } else {
            list.push(f);
            format!("Stress Test: {} {what} face(s); click more, or Run in the panel.", list.len())
        }
    }

    pub fn clear(&mut self, supports: bool) {
        if supports {
            self.supports.clear()
        } else {
            self.cases[self.active].loads.clear()
        }
        self.show = false;
    }

    /// A case's load direction: one of the axes, or into (out of) its load faces (their average normal).
    fn direction(&self, case: &CaseSetup) -> [f64; 3] {
        match case.direction {
            0 => [0.0, 0.0, -1.0],
            1 => [0.0, 0.0, 1.0],
            2 => [1.0, 0.0, 0.0],
            3 => [-1.0, 0.0, 0.0],
            4 => [0.0, 1.0, 0.0],
            5 => [0.0, -1.0, 0.0],
            d => {
                let mut n = [0.0; 3];
                for &f in &case.loads {
                    let fn_ = crate::render::newell(&self.mesh, &self.mesh.faces[f]);
                    for a in 0..3 {
                        n[a] += fn_[a];
                    }
                }
                // the part's faces look outward: into the faces is against their normal
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                let s = if d == 6 { -1.0 } else { 1.0 };
                // a part wound inward is turned round by the solver; follow it here
                let turned = if daedalus_fea::voxel::mesh_volume(&self.part.triangles) < 0.0 { -1.0 } else { 1.0 };
                n.map(|c| s * turned * c / l)
            }
        }
    }

    /// The study as it is set up, or what is missing for a run.
    fn study(&self) -> Result<Study, String> {
        if self.supports.is_empty() {
            return Err("click at least one face that holds the part (a support)".into());
        }
        for c in &self.cases {
            if c.loads.is_empty() && !c.gravity {
                return Err(format!("{}: click the faces that are pushed (a load), or tick the part's own weight", c.name));
            }
        }
        let material = Material::presets().get(self.material).cloned().unwrap_or_else(|| Material::presets()[0].clone());
        let mut study = Study::new(material);
        study.fixed = self.supports.clone();
        study.divisions = self.divisions;
        study.cases = self
            .cases
            .iter()
            .map(|c| LoadCase {
                name: c.name.clone(),
                loads: if !c.loads.is_empty() && c.force != 0.0 {
                    let d = self.direction(c);
                    vec![Load { faces: c.loads.clone(), force: d.map(|x| x * c.force) }]
                } else {
                    vec![]
                },
                gravity: c.gravity.then_some([0.0, 0.0, -9.80665]),
            })
            .collect();
        Ok(study)
    }

    /// Starts our own solver on its own thread.
    pub fn run(&mut self, model_state: u64) -> Result<(), String> {
        self.start(model_state, Work::Run)
    }

    /// Starts CalculiX on the study, on a thread of its own (it waits for CalculiX there).
    pub fn run_calculix(&mut self, model_state: u64) -> Result<(), String> {
        let ccx = self.calculix.clone().ok_or("CalculiX is not installed")?;
        self.start(model_state, Work::Calculix(ccx, Arc::default()))
    }

    /// Starts writing the study as a CalculiX input deck to `path`, on a thread of its own (a fine grid's deck takes seconds).
    pub fn export_calculix(&mut self, path: PathBuf) -> Result<(), String> {
        self.start(self.state, Work::Export(path))
    }

    /// Starts a job on its own thread.
    fn start(&mut self, model_state: u64, work: Work) -> Result<(), String> {
        if self.job.is_some() {
            return Err("it is running already".into());
        }
        let study = self.study()?;
        let part = self.part.clone();
        let progress = Arc::new(Mutex::new((0.0f32, "starting".to_string())));
        let done = Arc::new(Mutex::new(None));
        let (p, d) = (progress.clone(), done.clone());
        let stop = match &work {
            Work::Calculix(_, stop) => Some(stop.clone()),
            _ => None,
        };
        let export = matches!(work, Work::Export(_));
        let thread = std::thread::Builder::new()
            .name("stress test".into())
            .spawn(move || {
                let mut report = |f: f32, what: &str| {
                    if let Ok(mut g) = p.lock() {
                        *g = (f, what.to_string());
                    }
                };
                let finished = match work {
                    Work::Run => Finished::Run(daedalus_fea::run(&part, &study, &mut report)),
                    Work::Calculix(ccx, stop) => Finished::Run(daedalus_fea::calculix::run(&part, &study, &ccx, &stop, &mut report)),
                    Work::Export(path) => Finished::Export(
                        daedalus_fea::calculix::deck(&part, &study, &mut report)
                            .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()))
                            .map(|()| path),
                    ),
                };
                if let Ok(mut g) = d.lock() {
                    *g = Some(finished);
                }
            })
            .map_err(|e| format!("could not start the solver: {e}"))?;
        if !export {
            self.error = None;
        }
        self.job = Some(Job { progress, done, started: Instant::now(), state: model_state, thread: Some(thread), stop, export });
        Ok(())
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    /// Takes what the job left when it is done: a run's result, or why not, for the panel; how an export went. The line for the
    /// status bar when something arrived.
    pub fn poll(&mut self) -> Option<String> {
        let job = self.job.as_ref()?;
        let finished = job.done.lock().ok().and_then(|mut g| g.take())?;
        let (seconds, state) = (job.started.elapsed().as_secs_f64(), job.state);
        self.job = None;
        Some(match finished {
            Finished::Run(Ok(report)) => {
                self.result = Some((report, seconds, state));
                self.result_hash = self.part_hash;
                self.show = true;
                self.drawn = None;
                "Stress Test: done.".into()
            }
            Finished::Run(Err(e)) => {
                self.error = Some(e);
                "Stress Test: done.".into()
            }
            Finished::Export(Ok(path)) => format!("Exported {}: the Stress Test as a CalculiX input deck.", crate::short(&path)),
            Finished::Export(Err(e)) => format!("Not exported: {e}."),
        })
    }

    /// How much the bend is drawn larger than it is: so the largest deflection of any case shows as a twentieth of the part's
    /// size (the same for every case, so they can be compared).
    fn scale(&self) -> f64 {
        let biggest = self.result.as_ref().map_or(0.0, |(rs, _, _)| rs.iter().map(|r| r.max_displacement).fold(0.0, f64::max));
        if self.exaggerate && biggest > 0.0 {
            (longest(&self.part) / 20.0 / biggest).max(1.0)
        } else {
            1.0
        }
    }

    /// What to draw for the instance instead of its own faces: the result (when shown), or the part with its supports and
    /// loads painted (while it is being set up). None: draw it as it is.
    pub fn display(&mut self, model_state: u64) -> Option<(&Mesh, &[Vec<[u32; 3]>])> {
        if model_state != self.state {
            return None;
        }
        let shown = self
            .result
            .as_ref()
            .and_then(|(rs, _, _)| rs.get(self.active).map(|r| (r, rs.iter().map(|r| r.max_stress).fold(0.0, f64::max))));
        if let (true, Some((r, worst))) = (self.show, shown) {
            if self.drawn.as_ref().is_none_or(|d| d.0 != self.exaggerate || d.1 != self.active) {
                let scale = self.scale();
                let top = worst.max(1e-30);
                let mut m = Mesh::new();
                for q in &r.surface {
                    let base = m.positions.len() as u32;
                    for c in 0..4 {
                        m.positions.push(std::array::from_fn(|a| q.corners[c][a] + q.displacement[c][a] * scale));
                    }
                    m.add_face(vec![base, base + 1, base + 2, base + 3]);
                    let f = m.faces.len() - 1;
                    let mean = q.stress.iter().sum::<f64>() / 4.0;
                    m.set_color(f, Some(Paint { rgb: ramp(mean / top), texture: None }));
                    // no edges drawn between the squares: a smooth colour map
                    for e in 0..4 {
                        m.seams.push([base + e, base + (e + 1) % 4]);
                    }
                }
                let t = m.face_triangles();
                self.drawn = Some((self.exaggerate, self.active, m, t));
            }
            let (_, _, m, t) = self.drawn.as_ref().unwrap();
            return Some((m, t));
        }
        let loads = &self.cases[self.active].loads;
        if self.supports.is_empty() && loads.is_empty() {
            return None;
        }
        let mut m = self.mesh.clone();
        for &f in &self.supports {
            m.set_color(f, Some(Paint { rgb: SUPPORT, texture: None }));
        }
        for &f in loads {
            m.set_color(f, Some(Paint { rgb: LOAD, texture: None }));
        }
        let t = m.face_triangles();
        self.painted = Some((m, t));
        let (m, t) = self.painted.as_ref().unwrap();
        Some((m, t))
    }

    pub fn view(&self, model_state: u64) -> StressView {
        let running = self.job.as_ref().map(|j| j.progress.lock().map(|g| g.clone()).unwrap_or((0.0, String::new())));
        let result = self.result.as_ref().and_then(|(rs, seconds, _)| {
            let r = rs.get(self.active)?;
            let yield_mpa = Material::presets().get(self.material).map_or(0.0, |m| m.yield_strength / 1e6);
            Some(ResultView {
                case: r.case.clone(),
                max_mpa: r.max_stress / 1e6,
                yield_mpa,
                safety: r.safety_factor,
                max_mm: r.max_displacement * 1000.0,
                mass_kg: r.mass,
                cubes: r.cubes,
                cube_mm: r.cube_size * 1000.0,
                shells: r.shells,
                seconds: *seconds,
                converged: r.converged,
                notes: r.notes.clone(),
                scale: self.scale(),
                key_mpa: rs.iter().map(|r| r.max_stress).fold(0.0, f64::max) / 1e6,
                cases: if rs.len() > 1 {
                    rs.iter().map(|r| (r.case.clone(), r.max_stress / 1e6, r.safety_factor)).collect()
                } else {
                    vec![]
                },
            })
        });
        StressView {
            name: Some(self.name.clone()),
            hold: self.hold,
            supports: self.supports.len(),
            loads: self.cases[self.active].loads.len(),
            cases: self.cases.iter().map(|c| c.name.clone()).collect(),
            active: self.active,
            settings: self.settings(),
            thickness_mm: self.thickness_mm,
            longest_mm: longest(&self.part) * 1000.0,
            plate: self.plate,
            running,
            result,
            solved: self.result.as_ref().map_or(0, |(rs, _, _)| rs.len()),
            error: self.error.clone(),
            show: self.show,
            exaggerate: self.exaggerate,
            stale: self.result.as_ref().is_some_and(|(_, _, s)| *s != model_state) || model_state != self.state,
            outdated: self.result.is_some() && self.result_hash != self.part_hash,
            calculix: self.calculix.is_some(),
        }
    }
}

/// The Stress Test panel.
pub fn panel(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Stress Test", UiAction::StressPanel, actions);
    let Some(s) = &v.stress else {
        ui.label("Click a solid group or component to test.");
        ui.label(
            RichText::new("Then click the faces that hold it and the faces that are pushed, give the force and the material, and Run.")
                .weak()
                .small(),
        );
        if v.tool != crate::tools::Tool::Stress && ui.button("Pick a part").clicked() {
            actions.push(UiAction::Tool(crate::tools::Tool::Stress));
        }
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(s.name.clone().unwrap_or_default()).strong());
        if ui.small_button("Another part").clicked() {
            actions.push(UiAction::StressNew);
        }
    });
    if s.outdated {
        ui.label(
            RichText::new("The part changed after this result was worked out: it shows the old shape. Click the faces again and Run.")
                .color(Color32::from_rgb(220, 140, 20))
                .small(),
        );
    } else if s.stale {
        ui.label(RichText::new("The model changed: the part is read again at the next click or Run.").weak().small());
    }
    ui.add_space(4.0);
    // the load cases: one tab each, the one chosen is set up below and shown on the part
    ui.horizontal_wrapped(|ui| {
        for (i, name) in s.cases.iter().enumerate() {
            if ui.selectable_label(i == s.active, name).on_hover_text("Show and set up this load case").clicked() {
                actions.push(UiAction::StressCase(i));
            }
        }
        if ui.small_button("+ Case").on_hover_text("Another way of loading the same part, over the same supports").clicked() {
            actions.push(UiAction::StressAddCase);
        }
        if s.cases.len() > 1 && ui.small_button("Remove").on_hover_text("Remove the case shown (its results go too)").clicked() {
            actions.push(UiAction::StressRemoveCase);
        }
    });
    ui.add_space(2.0);
    ui.label("Clicks on the part mark");
    ui.horizontal(|ui| {
        ui.label(RichText::new("■").color(Color32::from_rgb(SUPPORT[0], SUPPORT[1], SUPPORT[2])));
        if ui.selectable_label(s.hold, "Supports").on_hover_text("Faces held in place: bolted, welded or clamped").clicked() {
            actions.push(UiAction::StressPick(true));
        }
        ui.add_space(8.0);
        ui.label(RichText::new("■").color(Color32::from_rgb(LOAD[0], LOAD[1], LOAD[2])));
        if ui.selectable_label(!s.hold, "Loads").on_hover_text("Faces this case's force pushes on (spread evenly over them)").clicked() {
            actions.push(UiAction::StressPick(false));
        }
    });
    ui.horizontal(|ui| {
        ui.label(format!("{} support face(s), {} load face(s) in this case", s.supports, s.loads));
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(s.supports > 0, egui::Button::new("Clear supports").small()).clicked() {
            actions.push(UiAction::StressClear(true));
        }
        if ui.add_enabled(s.loads > 0, egui::Button::new("Clear loads").small()).clicked() {
            actions.push(UiAction::StressClear(false));
        }
    });
    ui.add_space(6.0);
    let mut set = s.settings;
    let id = egui::Id::new("stress-force");
    let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| format!("{} N", s.settings.force));
    ui.horizontal(|ui| {
        ui.label("Force");
        let r =
            ui.add(egui::TextEdit::singleline(&mut text).desired_width(90.0)).on_hover_text("The total, in N, kN, kg (its weight) or lb");
        if r.changed() {
            if let Some(f) = parse_force(&text) {
                set.force = f;
            }
        }
        if parse_force(&text).is_none() {
            ui.label(RichText::new("N, kN, kg or lb").color(Color32::from_rgb(200, 60, 40)).small());
        }
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    egui::ComboBox::from_label("direction").selected_text(DIRECTIONS[set.direction.min(DIRECTIONS.len() - 1)]).show_ui(ui, |ui| {
        for (i, d) in DIRECTIONS.iter().enumerate() {
            ui.selectable_value(&mut set.direction, i, *d);
        }
    });
    ui.checkbox(&mut set.gravity, "Add the part's own weight");
    let presets = Material::presets();
    egui::ComboBox::from_label("material").selected_text(presets.get(set.material).map_or("", |m| m.name.as_str()).to_string()).show_ui(
        ui,
        |ui| {
            for (i, m) in presets.iter().enumerate() {
                ui.selectable_value(&mut set.material, i, m.name.as_str()).on_hover_text(format!(
                    "E {:.0} GPa, yield {:.0} MPa, {:.0} kg/m³ (typical values)",
                    m.youngs_modulus / 1e9,
                    m.yield_strength / 1e6,
                    m.density
                ));
            }
        },
    );
    let mut auto = set.divisions == 0;
    if ui
        .checkbox(&mut auto, if s.plate { "Choose the element size for me" } else { "Choose the cube size for me" })
        .on_hover_text(if s.plate {
            "100 shell elements along the longest side"
        } else {
            "The coarsest cubes that fill the part to within 3% of its volume, so thin walls keep their thickness"
        })
        .changed()
    {
        set.divisions = if auto { 0 } else { 60 };
    }
    if !auto {
        ui.horizontal(|ui| {
            ui.label(if s.plate { "Elements along the longest side" } else { "Cubes along the longest side" });
            ui.add(egui::DragValue::new(&mut set.divisions).range(10..=400));
        });
        let cube = s.longest_mm / set.divisions.max(1) as f64;
        ui.label(
            RichText::new(match s.thickness_mm {
                Some(t) if s.plate => format!("Elements of {cube:.2} mm on the {t} mm sheet's mid-surface"),
                None if s.plate => format!("Elements of {cube:.2} mm on the plate's mid-surface"),
                Some(t) if cube > t / 2.0 + 1e-9 => {
                    format!("Cubes of {cube:.2} mm: fewer than two across the {t} mm sheet; raise the number for a true result")
                }
                Some(t) => format!("Cubes of {cube:.2} mm ({:.1} across the {t} mm sheet)", t / cube),
                None => format!("Cubes of {cube:.2} mm; walls want two or more across"),
            })
            .weak()
            .small(),
        );
    }
    if set != s.settings {
        actions.push(UiAction::StressSet(set));
    }
    ui.add_space(6.0);
    run_buttons(ui, s, v.editable, actions);
    if let Some(e) = &s.error {
        ui.label(RichText::new(e).color(Color32::from_rgb(200, 60, 40)));
    }
    if s.result.is_none() && s.solved > 0 {
        ui.label(RichText::new("This case has not been run yet: Run solves them all.").weak().small());
    }
    if let Some(r) = &s.result {
        ui.add_space(6.0);
        ui.separator();
        let (verdict, color) = if r.safety < 1.0 {
            ("It would bend for good (the stress passes the yield strength)", Color32::from_rgb(210, 40, 30))
        } else if r.safety < 2.0 {
            ("It holds, with little margin", Color32::from_rgb(220, 140, 20))
        } else {
            ("It holds", Color32::from_rgb(40, 150, 60))
        };
        if s.cases.len() > 1 {
            ui.label(RichText::new(r.case.clone()).strong());
        }
        ui.label(RichText::new(verdict).color(color).strong());
        egui::Grid::new("stress-result").num_columns(2).show(ui, |ui| {
            ui.label("Highest stress");
            ui.label(format!("{:.1} MPa (yield {:.0})", r.max_mpa, r.yield_mpa));
            ui.end_row();
            ui.label("Safety factor");
            ui.label(RichText::new(if r.safety.is_finite() { format!("{:.2}", r.safety) } else { "–".into() }).color(color).strong());
            ui.end_row();
            ui.label("Largest deflection");
            ui.label(format!("{:.3} mm", r.max_mm));
            ui.end_row();
            ui.label("Mass");
            ui.label(format!("{:.3} kg", r.mass_kg));
            ui.end_row();
            ui.label(if r.shells { "Shell elements" } else { "Cubes" });
            ui.label(format!("{} of {:.2} mm, {:.1} s", r.cubes, r.cube_mm, r.seconds));
            ui.end_row();
        });
        if r.cases.len() > 1 {
            ui.add_space(4.0);
            egui::Grid::new("stress-cases").num_columns(3).show(ui, |ui| {
                ui.label(RichText::new("All cases").small());
                ui.label(RichText::new("Highest stress").small());
                ui.label(RichText::new("Safety").small());
                ui.end_row();
                let worst = r.cases.iter().map(|c| c.2).fold(f64::INFINITY, f64::min);
                for (name, mpa, safety) in &r.cases {
                    let bad = *safety == worst;
                    ui.label(RichText::new(name.clone()).small().strong().color(if bad { color } else { Color32::GRAY }));
                    ui.label(RichText::new(format!("{mpa:.1} MPa")).small());
                    ui.label(RichText::new(if safety.is_finite() { format!("{safety:.2}") } else { "–".into() }).small());
                    ui.end_row();
                }
            });
        }
        // the colour key
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(300.0), 12.0), egui::Sense::hover());
        let steps = 40;
        for k in 0..steps {
            let c = ramp(k as f64 / (steps - 1) as f64);
            let x0 = rect.left() + rect.width() * k as f32 / steps as f32;
            let x1 = rect.left() + rect.width() * (k + 1) as f32 / steps as f32;
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())),
                0.0,
                Color32::from_rgb(c[0], c[1], c[2]),
            );
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("0").small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{:.1} MPa", r.key_mpa)).small());
            });
        });
        let (mut show, mut exaggerate) = (s.show, s.exaggerate);
        ui.checkbox(&mut show, "Show the result on the part");
        ui.add_enabled(show, egui::Checkbox::new(&mut exaggerate, format!("Bend drawn larger (x{:.0})", r.scale)));
        if (show, exaggerate) != (s.show, s.exaggerate) {
            actions.push(UiAction::StressShow(show, exaggerate));
        }
        if !r.converged {
            ui.label(
                RichText::new("The solver stopped before it settled: the numbers are rough.")
                    .color(Color32::from_rgb(220, 140, 20))
                    .small(),
            );
        }
        for n in &r.notes {
            ui.label(RichText::new(format!("Note: {n}.")).weak().small());
        }
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(
            "Linear and static: the material stays springy, deflections are small. Not modelled: buckling, fatigue, bolts, welds, \
             contact. Sharp inside corners and the edges of supports read high. Material values are typical, not a supplier's.",
        )
        .weak()
        .small(),
    );
}

/// Run, and, only when CalculiX is installed, Run in CalculiX and the export for it; the progress instead while a job runs.
fn run_buttons(ui: &mut egui::Ui, s: &StressView, editable: bool, actions: &mut Vec<UiAction>) {
    if let Some((f, what)) = &s.running {
        ui.add(egui::ProgressBar::new(*f).text(what.clone()));
        return;
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(editable, egui::Button::new("Run")).clicked() {
            actions.push(UiAction::StressRun);
        }
        if s.calculix
            && ui
                .add_enabled(editable, egui::Button::new("Run in CalculiX"))
                .on_hover_text(
                    "Solve the same cubes in CalculiX, the finite-element program installed here: a second solver's answer to \
                     compare with Run's (it has Run's limits on the number of cubes)",
                )
                .clicked()
        {
            actions.push(UiAction::StressCalculix);
        }
    });
    if s.calculix
        && ui
            .small_button("Export for CalculiX…")
            .on_hover_text("The study as a CalculiX input deck (.inp): the cubes, the material, the supports and a step for each load case")
            .clicked()
    {
        actions.push(UiAction::StressExportCalculix);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forces_are_typed_with_their_unit() {
        assert_eq!(parse_force("100"), Some(100.0));
        assert_eq!(parse_force("2.5 kN"), Some(2500.0));
        assert!((parse_force("10 kg").unwrap() - 98.0665).abs() < 1e-9);
        assert!((parse_force("20lb").unwrap() - 88.96444).abs() < 1e-4);
        assert_eq!(parse_force("ten"), None);
        assert_eq!(parse_force("5 parsecs"), None);
    }

    #[test]
    fn colours_run_from_blue_to_red() {
        let (lo, hi) = (ramp(0.0), ramp(1.0));
        assert!(lo[2] > 200 && lo[0] < 60);
        assert!(hi[0] > 200 && hi[2] < 60);
        assert_eq!(ramp(-1.0), lo);
        assert_eq!(ramp(2.0), hi);
    }

    #[test]
    fn a_bar_group_tested_from_the_first_click_to_the_result() {
        // a 100 x 10 x 10 mm bar as a group: held at one end, 100 N down on the other
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        m.push_pull(0, 0.01).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        assert!((hi[0] - lo[0] - 0.1).abs() < 1e-9 && (hi[2] - lo[2] - 0.01).abs() < 1e-9);
        assert!(s.pick([lo[0], mid(1), mid(2)]).contains("1 support"));
        s.hold = false;
        assert!(s.pick([hi[0], mid(1), mid(2)]).contains("1 load"));
        assert!(s.display(m.state()).is_some(), "painted while being set up");
        s.set_settings(Settings { divisions: 40, ..s.settings() });
        s.run(m.state()).unwrap();
        let t = Instant::now();
        while s.poll().is_none() {
            assert!(t.elapsed().as_secs() < 60, "the solver finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let v = s.view(m.state());
        assert_eq!(v.error, None);
        let r = v.result.unwrap();
        // PL³/3EI + shear for A36 (E 200 GPa, ν 0.26): about 0.2015 mm
        assert!((r.max_mm - 0.2015).abs() < 0.01, "tip {} mm", r.max_mm);
        assert!(r.safety > 3.0 && r.safety < 5.0, "60 MPa against 250: {}", r.safety);
        assert!(v.show && s.display(m.state()).is_some(), "the result is drawn");
        // into the end face pulls the bar shorter: direction against its outward normal (+x)
        s.set_settings(Settings { direction: 6, ..s.settings() });
        let d = s.direction(&s.cases[0]);
        assert!((d[0] + 1.0).abs() < 1e-9, "{d:?}");
        // a click away from the part's faces never panics; a second click on a support takes it off
        s.hold = true;
        assert!(s.pick([lo[0], mid(1), mid(2)]).contains("no longer"));
    }

    #[test]
    fn load_cases_are_run_together_and_shown_one_at_a_time() {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        m.push_pull(0, 0.01).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        // a second case: 300 N on the end face; the first keeps its 100 N
        s.add_case();
        assert_eq!(s.view(m.state()).cases, ["Case 1", "Case 2"]);
        assert_eq!(s.view(m.state()).active, 1);
        assert_eq!(s.view(m.state()).loads, 0, "a new case has no loads yet");
        assert!(s.run(m.state()).unwrap_err().starts_with("Case 2:"), "a case with nothing pushing is named");
        s.pick([hi[0], mid(1), mid(2)]);
        s.set_settings(Settings { force: 300.0, divisions: 40, ..s.settings() });
        s.select_case(0);
        assert_eq!(s.settings().force, 100.0, "each case keeps its own force");
        s.run(m.state()).unwrap();
        let t = Instant::now();
        while s.poll().is_none() {
            assert!(t.elapsed().as_secs() < 120, "the solver finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let one = s.view(m.state()).result.unwrap();
        assert_eq!(one.case, "Case 1");
        assert!((one.max_mm - 0.2015).abs() < 0.01, "{}", one.max_mm);
        assert_eq!(one.cases.len(), 2);
        s.select_case(1);
        let two = s.view(m.state()).result.unwrap();
        assert_eq!(two.case, "Case 2");
        assert!((two.max_mm / one.max_mm - 3.0).abs() < 1e-4, "three times the force: {} and {}", one.max_mm, two.max_mm);
        assert!((two.key_mpa - two.max_mpa).abs() < 1e-9 && one.key_mpa == two.key_mpa, "the colours run to the worst case");
        // the part shows the case chosen
        let first = s.display(m.state()).unwrap().0.positions.clone();
        s.select_case(0);
        let second = s.display(m.state()).unwrap().0.positions.clone();
        assert_ne!(first, second);
        // a case made after the run has no result yet; removing one drops the results
        s.add_case();
        assert!(s.view(m.state()).result.is_none() && s.view(m.state()).solved == 2);
        s.remove_case();
        s.remove_case();
        assert_eq!(s.view(m.state()).cases, ["Case 1"]);
        assert!(s.view(m.state()).result.is_none(), "results for cases that are gone are dropped");
        s.remove_case();
        assert_eq!(s.view(m.state()).cases.len(), 1, "the last case stays");
    }

    #[test]
    fn a_plate_group_is_worked_out_with_shell_elements() {
        // a 100 x 20 x 2 mm plate as a group: held at one end, 100 N down on the other: delta = P L^3 / 3 E I + shear = 12.5 mm
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.02, 0.0]).unwrap();
        m.push_pull(0, 0.002).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        let mut s = Stress::new(&m, g).unwrap();
        assert!(s.view(m.state()).plate);
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        s.run(m.state()).unwrap();
        let t = Instant::now();
        while s.poll().is_none() {
            assert!(t.elapsed().as_secs() < 120, "the solver finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let v = s.view(m.state());
        assert_eq!(v.error, None);
        let r = v.result.unwrap();
        assert!(r.shells);
        assert!((r.max_mm - 12.5).abs() / 12.5 < 0.04, "tip {} mm", r.max_mm);
        assert!(s.display(m.state()).is_some(), "the result is drawn on the plate");
    }

    /// A bar `len` m long, 10 x 10 mm, as a group; its model and the group's number.
    fn bar(len: f64) -> (Model, usize) {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [len, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        m.push_pull(0, 0.01).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        (m, g)
    }

    /// Waits for the job to finish; the line for the status bar.
    fn solve(s: &mut Stress) -> String {
        let t = Instant::now();
        loop {
            if let Some(said) = s.poll() {
                return said;
            }
            assert!(t.elapsed().as_secs() < 120, "the solver finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The model as a save and an open give it back: through the `.ddls` text.
    fn saved_and_opened(m: &Model, s: &Stress) -> Model {
        let mut scene = m.document();
        scene.notes.stress = s.to_text();
        let back = daedalus_io::native::read_scene(&daedalus_io::native::write_scene(&scene)).unwrap();
        assert_eq!(back.notes.stress, scene.notes.stress, "the study text comes back as written");
        Model::from_scene(back).unwrap()
    }

    #[test]
    fn a_saved_study_comes_back_with_its_result_and_without_a_run() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        s.add_case();
        s.pick([hi[0], mid(1), mid(2)]);
        s.set_settings(Settings { force: 300.0, direction: 6, gravity: true, material: 3, divisions: 40 });
        s.select_case(0);
        s.run(m.state()).unwrap();
        solve(&mut s);
        s.select_case(1);
        let before = s.view(m.state());
        let first = s.display(m.state()).unwrap().0.clone();
        assert!(before.show && !before.stale && !before.outdated);

        let m2 = saved_and_opened(&m, &s);
        let mut back = Stress::from_text(&m2, &s.to_text().unwrap()).unwrap();
        let after = back.view(m2.state());
        assert_eq!((after.supports, after.loads, after.active), (before.supports, before.loads, 1));
        assert_eq!(after.cases, ["Case 1", "Case 2"]);
        assert_eq!(after.settings, before.settings, "force, direction, own weight, material and cubes");
        back.select_case(0);
        assert_eq!(back.settings().force, 100.0);
        back.select_case(1);
        assert!(after.show && !after.stale && !after.outdated, "shown at once, current, nothing run");
        assert!(!after.running.is_some() && after.error.is_none());
        let (a, b) = (after.result.unwrap(), before.result.unwrap());
        assert_eq!((a.case.as_str(), a.cubes, a.shells, a.converged), (b.case.as_str(), b.cubes, b.shells, b.converged));
        assert_eq!(a.cases.len(), 2);
        for (x, y) in [(a.max_mpa, b.max_mpa), (a.max_mm, b.max_mm), (a.safety, b.safety), (a.key_mpa, b.key_mpa), (a.mass_kg, b.mass_kg)] {
            assert!((x - y).abs() <= y.abs() * 1e-12, "{x} against {y}");
        }
        assert_eq!(a.notes, b.notes);
        // the drawn result is the same square for square (single precision on the surface)
        let drawn = back.display(m2.state()).unwrap().0.clone();
        assert_eq!(drawn.faces.len(), first.faces.len());
        for (p, q) in drawn.positions.iter().zip(&first.positions) {
            assert!((0..3).all(|c| (p[c] - q[c]).abs() < 1e-6 * (1.0 + q[c].abs())), "{p:?} {q:?}");
        }
        // the saved text is the same again when it is written again
        assert_eq!(back.to_text(), s.to_text());
    }

    #[test]
    fn every_change_a_save_keeps_changes_the_study_s_key() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        let mut keys = vec![s.saved_key().expect("a part in the top level is kept")];
        let changed = |keys: &mut Vec<u64>, s: &Stress, what: &str| {
            let k = s.saved_key().unwrap();
            assert!(!keys.contains(&k), "{what} changes the key");
            keys.push(k);
        };
        s.pick([lo[0], mid(1), mid(2)]);
        changed(&mut keys, &s, "a support");
        s.hold = false; // which list the next click goes to: not saved
        assert_eq!(s.saved_key(), keys.last().copied());
        s.pick([hi[0], mid(1), mid(2)]);
        changed(&mut keys, &s, "a load");
        s.set_settings(Settings { force: 300.0, ..s.settings() });
        changed(&mut keys, &s, "the force");
        s.add_case();
        changed(&mut keys, &s, "a new case");
        s.set_settings(Settings { gravity: true, ..s.settings() });
        changed(&mut keys, &s, "the new case's own weight");
        s.select_case(0);
        changed(&mut keys, &s, "the case shown");
        s.run(m.state()).unwrap();
        solve(&mut s);
        changed(&mut keys, &s, "a result");
        s.run(m.state()).unwrap();
        solve(&mut s);
        changed(&mut keys, &s, "a second run's result");
        // what a save and an open give back is the same study
        let m2 = saved_and_opened(&m, &s);
        assert_eq!(Stress::from_text(&m2, &s.to_text().unwrap()).unwrap().saved_key(), s.saved_key());
    }

    #[test]
    fn a_part_read_again_after_an_edit_keeps_the_picks_of_the_faces_that_are_still_there() {
        let (mut m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        let (fixed, pushed) = (s.supports[0], s.cases[0].loads[0]);
        let ids = (s.mesh.face_id(fixed), s.mesh.face_id(pushed));
        assert!(ids.0 != 0 && ids.1 != 0 && ids.0 != ids.1, "the part's faces have identities");
        // the group is opened, the load end pulled out by 1 cm (every other face keeps its number or moves), and closed again
        m.open(g).unwrap();
        let end = (0..m.mesh().face_count()).find(|&f| m.mesh().face_id(f) == ids.1).expect("the end face");
        m.push_pull(end, 0.01).unwrap();
        m.close();
        let mut again = Stress::new(&m, g).unwrap();
        assert_eq!(again.supports.len() + again.cases[0].loads.len(), 0);
        again.keep_settings(&s);
        assert_eq!((again.supports.len(), again.cases[0].loads.len()), (1, 1));
        assert_eq!(again.mesh.face_id(again.supports[0]), ids.0, "the face that holds the part is the same face");
        assert_eq!(again.mesh.face_id(again.cases[0].loads[0]), ids.1, "and so is the one that is pushed");
    }

    #[test]
    fn a_saved_study_of_a_part_that_changed_is_marked_old_and_loses_its_picks() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        s.set_settings(Settings { divisions: 40, ..s.settings() });
        s.run(m.state()).unwrap();
        solve(&mut s);
        let text = s.to_text().unwrap();
        // the same group, 1 mm longer, in the same place of the model
        let (longer, g2) = bar(0.101);
        assert_eq!(g2, g);
        let mut back = Stress::from_text(&longer, &text).unwrap();
        let v = back.view(longer.state());
        assert!(v.outdated && v.stale, "old");
        assert_eq!((v.supports, v.loads), (0, 0), "the face numbers may not fit any more");
        assert_eq!(v.settings.force, 100.0);
        let r = v.result.expect("the result is kept");
        assert!(r.max_mm > 0.0);
        assert!(v.show && back.display(longer.state()).is_some(), "still drawn, as it was");
        assert!(back.run(longer.state()).unwrap_err().contains("support"), "picks first");
        // the old result stays old when it is saved again
        let again = Stress::from_text(&longer, &back.to_text().unwrap()).unwrap();
        assert!(again.view(longer.state()).outdated);
        // working it out again makes it current
        back.pick([0.0, 0.005, 0.005]);
        back.hold = false;
        back.pick([0.101, 0.005, 0.005]);
        back.set_settings(Settings { divisions: 40, ..back.settings() });
        back.run(longer.state()).unwrap();
        solve(&mut back);
        assert!(!back.view(longer.state()).outdated);
    }

    #[test]
    fn a_study_that_was_never_run_is_saved_too_and_a_bad_text_is_refused() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        s.pick([0.0, 0.005, 0.005]);
        let text = s.to_text().unwrap();
        assert!(!text.contains("result"));
        let back = Stress::from_text(&m, &text).unwrap();
        let v = back.view(m.state());
        assert_eq!((v.supports, v.result.is_none(), v.stale), (1, true, false));
        for bad in [
            "",
            "stress x",
            "stress 2",
            "stress 1\npart 0 zz 0",
            "stress 1\nsupports a",
            "stress 1\npart 9 0 0",
            "stress 1\nreport 1",
            "stress 1\nq 1 2",
        ] {
            assert!(Stress::from_text(&m, bad).is_err(), "{bad:?}");
        }
        // face numbers past the part's faces are dropped, not trusted
        let wild = text.replace("supports ", "supports 99999 ");
        assert_ne!(wild, text);
        let v = Stress::from_text(&m, &wild).unwrap().view(m.state());
        assert_eq!(v.supports, 1);
        // a part inside an open group is not kept
        let mut open = m.clone();
        open.open(g).unwrap();
        assert!(Stress::new(&open, 0).map(|s| s.to_text()).unwrap_or(None).is_none());
    }

    /// The texts drawn by the panel's run buttons for this view, and the actions they gave (none clicked).
    fn drawn_run_buttons(v: &StressView) -> (Vec<String>, Vec<UiAction>) {
        fn texts(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let mut actions = Vec::new();
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| run_buttons(ui, v, true, &mut actions));
        });
        let mut out = Vec::new();
        output.shapes.iter().for_each(|c| texts(&c.shape, &mut out));
        (out, actions)
    }

    #[test]
    fn the_calculix_buttons_are_there_only_when_calculix_is_installed() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        s.calculix = None;
        let without = s.view(m.state());
        assert!(!without.calculix);
        let (texts, actions) = drawn_run_buttons(&without);
        assert_eq!(texts, ["Run"], "hidden, not greyed out");
        assert!(actions.is_empty());
        assert_eq!(s.run_calculix(m.state()).unwrap_err(), "CalculiX is not installed");
        s.calculix = Some(PathBuf::from("ccx"));
        let (texts, _) = drawn_run_buttons(&s.view(m.state()));
        assert_eq!(texts, ["Run", "Run in CalculiX", "Export for CalculiX…"]);
        let busy = StressView { running: Some((0.5, "CalculiX is solving".into())), ..s.view(m.state()) };
        assert_eq!(drawn_run_buttons(&busy).0, ["CalculiX is solving"], "while a job runs, its progress instead");
    }

    /// A bar of 100 mm held at one end, 100 N down on the other: its model and the stress test set up.
    fn held_bar() -> (Model, Stress) {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        s.pick([lo[0], mid(1), mid(2)]);
        s.hold = false;
        s.pick([hi[0], mid(1), mid(2)]);
        (m, s)
    }

    #[test]
    fn the_study_set_up_in_the_panel_is_exported_for_calculix() {
        let path = std::env::temp_dir().join(format!("daedalus-calculix-export-{}.inp", std::process::id()));
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        assert!(s.export_calculix(path.clone()).unwrap_err().contains("support"), "picks first, as for a run");
        let (m, mut s) = held_bar();
        s.add_case();
        s.set_settings(Settings { gravity: true, divisions: 10, ..s.settings() });
        s.export_calculix(path.clone()).unwrap();
        assert!(s.view(m.state()).running.is_some(), "written on a thread of its own, its progress shown");
        assert_eq!(solve(&mut s), format!("Exported {}: the Stress Test as a CalculiX input deck.", crate::short(&path)));
        let v = s.view(m.state());
        assert!(v.result.is_none() && v.error.is_none(), "an export is not a result");
        let deck = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        // 10 mm cubes: 10 along the bar, 11 x 2 x 2 nodes; the held end's 4 nodes; 100 N down on the free end's 4 nodes, and in
        // the second case the part's own weight
        assert!(deck.contains("** 10 cubes of 0.01 m as C3D8I bricks, 44 nodes, 2 load cases\n"), "{deck}");
        assert!(deck
            .contains("*NSET, NSET=SUPPORTS\n1, 12, 23, 34\n** Mild steel (A36)\n*MATERIAL, NAME=MILD_STEEL_A36\n*ELASTIC\n2e11, 0.26\n"));
        assert!(deck.contains("** Case 1\n*STEP\n*STATIC\n*CLOAD\n11, 3, -25\n22, 3, -25\n33, 3, -25\n44, 3, -25\n*NODE FILE"), "{deck}");
        assert!(deck.contains("** Case 2\n*STEP\n*STATIC\n*CLOAD, OP=NEW\n*DLOAD, OP=NEW\nEALL, GRAV, 9.80665, 0, 0, -1\n"), "{deck}");
        // a file that cannot be written: said on the status line
        s.export_calculix(path.join("x.inp")).unwrap();
        let said = solve(&mut s);
        assert!(said.starts_with("Not exported: "), "{said}");
        // the stress test dropped while it writes (the app quits): the file is written whole first
        s.export_calculix(path.clone()).unwrap();
        drop(s);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), deck);
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn calculix_is_stopped_and_its_files_removed_when_the_stress_test_is_dropped_during_a_run() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("daedalus-calculix-dropped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (d, ccx) = (dir.display(), dir.join("ccx"));
        // a stand-in for ccx that says where it works and its process number, then works on for a minute
        let script = format!("#!/bin/sh\npwd > '{d}/where'\necho $$ > '{d}/pid.part'\nmv '{d}/pid.part' '{d}/pid'\nexec sleep 60\n");
        std::fs::write(&ccx, script).unwrap();
        std::fs::set_permissions(&ccx, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (m, mut s) = held_bar();
        s.calculix = Some(ccx);
        s.set_settings(Settings { divisions: 10, ..s.settings() });
        s.run_calculix(m.state()).unwrap();
        let t = Instant::now();
        while !dir.join("pid").exists() {
            assert!(t.elapsed().as_secs() < 60, "the stand-in started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pid = std::fs::read_to_string(dir.join("pid")).unwrap().trim().to_string();
        let folder = PathBuf::from(std::fs::read_to_string(dir.join("where")).unwrap().trim());
        // `kill -0` asks whether the process is there without sending anything
        let alive = || std::process::Command::new("sh").arg("-c").arg(format!("kill -0 {pid} 2>/dev/null")).status().unwrap().success();
        assert!(alive() && folder.is_dir(), "{pid} {folder:?}");
        // as quitting, or opening another model, drops it
        drop(s);
        assert!(!alive(), "ccx is not left running");
        assert!(!folder.exists(), "its folder is removed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_sheet_gets_two_cubes_across() {
        // 200 mm long, 2 mm sheet: 1 mm cubes = 200 along it
        assert_eq!(suggested_divisions(0.2, Some(2.0)), 200);
        assert_eq!(suggested_divisions(0.2, None), 0, "chosen by the solver");
        assert_eq!(suggested_divisions(2.0, Some(1.0)), 300, "capped");
    }
}
