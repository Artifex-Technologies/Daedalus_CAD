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
use daedalus_core::scene::Scene;
use daedalus_fea::calculix::Stop;
use daedalus_fea::{Load, LoadCase, Material, Part, Report, Study};
use daedalus_io::formats::count;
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
    /// When the part is not in the group open now (it is drawn painted, and its faces are clicked, only there): the groups and
    /// components to close and to open to get to it.
    pub elsewhere: Option<String>,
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
    /// The part: instance `instance` of the context inside the groups and components `open` (instance numbers from the top),
    /// and the names of those groups.
    open: Vec<usize>,
    instance: usize,
    within: Vec<String>,
    /// The model state the part was read at (a change to the model makes a new part to read).
    pub state: u64,
    name: String,
    /// The part in model coordinates (metres), every face of it (one hidden, or on a layer that is off, still hidden here, so
    /// that it is not drawn): the supports and loads are its face numbers, as the part's `face_of` are.
    mesh: Mesh,
    part: Part,
    thickness_mm: Option<f64>,
    plate: bool,
    pub hold: bool,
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

/// What a part is read as: its name, the names of the groups and components it is inside, its faces, the part and a sheet's
/// thickness.
type ReadPart = (String, Vec<String>, Mesh, Part, Option<f64>);

/// Instance `i` of the context inside the groups and components `open` (instance numbers from the top) as a part: its faces in
/// model coordinates, closed all round. A face hidden, or on a layer that is off, is still part of the solid (as the Solid
/// Tools have it): it is tested, and kept hidden for drawing.
fn read_part(model: &Model, open: &[usize], i: usize) -> Result<ReadPart, String> {
    let doc = model.document();
    let inst = *doc.ctx(open).and_then(|c| c.instances.get(i)).ok_or("it isn't a group or component")?;
    let def = doc.defs.get(inst.def).ok_or("its geometry is missing")?;
    let within =
        (0..open.len()).filter_map(|k| Some(doc.defs.get(doc.ctx(&open[..k])?.instances.get(open[k])?.def)?.name.clone())).collect();
    let (inside, _) = doc.part_pieces(open);
    let pieces = inside.into_iter().find(|(j, _)| *j == i).map(|(_, p)| p).ok_or("it isn't in the model anymore")?;
    let mut mesh = Mesh::new();
    for p in &pieces {
        mesh.append(&p.placed_whole());
    }
    mesh.layers_off = doc.layers_off();
    // the faces' identities, so picks can follow their faces through an edit
    mesh.face_ids = Scene::part_face_ids(&pieces);
    let closed = HalfEdgeMesh::from_mesh(&mesh).map(|h| h.is_closed()).unwrap_or(false);
    if !closed || mesh.faces.is_empty() {
        return Err(format!("{} isn't a closed solid. To find the gaps, use Tools > Solid Inspector", def.name));
    }
    let mut part = Part::default();
    for f in 0..mesh.faces.len() {
        for t in mesh.triangulate_face(f) {
            part.triangles.push(t.map(|v| mesh.positions[v as usize]));
            part.face_of.push(f);
        }
    }
    let thickness = def.part.as_deref().and_then(|j| daedalus_sheet::part::SheetPart::from_text(j).ok()).map(|p| p.thickness());
    Ok((def.name.clone(), within, mesh, part, thickness))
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
    /// A stress test of instance `i` of the group open now (or the top level).
    pub fn new(model: &Model, i: usize) -> Result<Stress, String> {
        Stress::at(model, model.open_path(), i)
    }

    /// A stress test of instance `i` of the context inside the groups and components `open`, whichever are open now.
    fn at(model: &Model, open: &[usize], i: usize) -> Result<Stress, String> {
        let (name, within, mesh, part, thickness_mm) = read_part(model, open, i)?;
        let divisions = suggested_divisions(longest(&part), thickness_mm);
        let plate = daedalus_fea::shell::plate(&part).is_some();
        let part_hash = save::fingerprint(&part);
        Ok(Stress {
            open: open.to_vec(),
            instance: i,
            within,
            state: model.state(),
            name,
            mesh,
            part,
            thickness_mm,
            plate,
            hold: true,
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

    /// Whether instance `i` of the context inside the groups and components `open` (the model's open path) is the part.
    pub fn is_part(&self, open: &[usize], i: usize) -> bool {
        self.open == open && self.instance == i
    }

    /// A fingerprint of what a save keeps of the study (see `to_text`), cheap enough for every frame: it changes when a
    /// setting, a pick, a case or the result does.
    pub fn saved_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&self.open, self.instance, self.part_hash, self.result_hash, self.material, self.divisions, self.active).hash(&mut h);
        (self.show, self.exaggerate, &self.supports).hash(&mut h);
        for c in &self.cases {
            (&c.name, &c.loads, c.force.to_bits(), c.direction, c.gravity).hash(&mut h);
        }
        // a new run's result took its own time to work out: its seconds tell it from the one before
        self.result.as_ref().map(|(reports, seconds, _)| (reports.len(), seconds.to_bits())).hash(&mut h);
        h.finish()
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
    /// a face that is still in the part (by its identity, wherever its number went) stays a support or a load, and so does a
    /// face without an identity of its own ([`Scene::part_face_ids`]) while the part's shape is the same, by its number.
    pub fn keep_settings(&mut self, old: &Stress) {
        let at = self.faces_by_id();
        let (same, faces) = (old.part_hash == self.part_hash, self.mesh.faces.len());
        let carry = |picks: &[usize]| -> Vec<usize> {
            picks
                .iter()
                .filter_map(|&f| match old.mesh.face_id(f) {
                    0 => (same && f < faces).then_some(f),
                    id => at.get(&id).copied(),
                })
                .collect()
        };
        self.supports = carry(&old.supports);
        self.cases = old.cases.iter().map(|c| CaseSetup { loads: carry(&c.loads), ..c.clone() }).collect();
        self.active = old.active;
        (self.material, self.divisions) = (old.material, old.divisions);
    }

    /// The number of each face of the part that has an identity, by that identity.
    fn faces_by_id(&self) -> std::collections::HashMap<daedalus_core::FaceId, usize> {
        self.mesh.face_ids.iter().enumerate().filter(|(_, &id)| id != 0).map(|(i, &id)| (id, i)).collect()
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
        let Some(f) = daedalus_fea::nearest_face(&self.part, point) else { return "This part has no faces.".into() };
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
            format!("That face is no longer a {what}.")
        } else {
            list.push(f);
            format!(
                "{}. Click more faces, or click Run in the panel.",
                count(list.len(), &format!("{what} face"), &format!("{what} faces"))
            )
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
            return Err("choose at least one face that holds the part (a support)".into());
        }
        for c in &self.cases {
            if c.loads.is_empty() && !c.gravity {
                return Err(format!("{}: choose the faces that get pushed (loads), or include the part's own weight", c.name));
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
                temperature: None,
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
        let ccx = self.calculix.clone().ok_or("CalculiX isn't installed")?;
        self.start(model_state, Work::Calculix(ccx, Arc::default()))
    }

    /// Starts writing the study as a CalculiX input deck to `path`, on a thread of its own (a fine grid's deck takes seconds).
    pub fn export_calculix(&mut self, path: PathBuf) -> Result<(), String> {
        self.start(self.state, Work::Export(path))
    }

    /// Starts a job on its own thread.
    fn start(&mut self, model_state: u64, work: Work) -> Result<(), String> {
        if self.job.is_some() {
            return Err("a test is already running".into());
        }
        let study = self.study()?;
        let part = self.part.clone();
        let progress = Arc::new(Mutex::new((0.0f32, "Starting".to_string())));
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
                            .and_then(|text| std::fs::write(&path, text).map_err(|e| daedalus_io::io_reason(&e)))
                            .map(|()| path),
                    ),
                };
                if let Ok(mut g) = d.lock() {
                    *g = Some(finished);
                }
            })
            .map_err(|e| format!("the solver didn't start ({e})"))?;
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
                "Stress test finished.".into()
            }
            Finished::Run(Err(e)) => {
                self.error = Some(crate::sentence(&e));
                "Couldn't finish the stress test.".into()
            }
            Finished::Export(Ok(path)) => format!("Exported the stress test to {}.", crate::short(&path)),
            Finished::Export(Err(e)) => format!("Couldn't export the stress test: {e}."),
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
        // drawn as it is shown: without what is hidden
        if m.has_hidden() {
            m = m.without_hidden();
        }
        let t = m.face_triangles();
        self.painted = Some((m, t));
        let (m, t) = self.painted.as_ref().unwrap();
        Some((m, t))
    }

    pub fn view(&self, model: &Model) -> StressView {
        let model_state = model.state();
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
            elsewhere: self.way_to(model),
        }
    }

    /// When the part is not in the context open in `model`: the groups and components to close and to open to get to it.
    fn way_to(&self, model: &Model) -> Option<String> {
        let now = model.open_path();
        if self.open == now {
            return None;
        }
        // the groups on the way to both stay open
        let common = self.open.iter().zip(now).take_while(|(a, b)| a == b).count();
        let mut steps = Vec::new();
        if now.len() > common {
            let mut close = model.open_names().get(common..).unwrap_or_default().to_vec();
            close.reverse();
            steps.push(format!("close {}", and_list(&close)));
        }
        if self.open.len() > common {
            steps.push(format!("open {}", and_list(self.within.get(common..).unwrap_or_default())));
        }
        Some(format!("To see the part painted and click its faces, {}.", steps.join(", then ")))
    }
}

/// Names as a sentence lists them: "A", "A and B", "A, B, and C".
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first, last] => format!("{first} and {last}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// The Stress Test panel.
pub fn panel(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Stress Test", UiAction::StressPanel, actions);
    let Some(s) = &v.stress else {
        ui.label("Click a solid group or component to test.");
        ui.label(
            RichText::new(
                "Then click the faces that hold it and the faces that get pushed, set the force and the material, and click Run.",
            )
            .weak()
            .small(),
        );
        if v.tool != crate::tools::Tool::Stress && ui.button("Choose a part").clicked() {
            actions.push(UiAction::Tool(crate::tools::Tool::Stress));
        }
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(s.name.clone().unwrap_or_default()).strong());
        if ui.small_button("Test another part").clicked() {
            actions.push(UiAction::StressNew);
        }
    });
    if let Some(way) = &s.elsewhere {
        ui.label(RichText::new(way).weak().small());
    }
    if s.outdated {
        ui.label(
            RichText::new("The part has changed, so this result shows its old shape. Check the supports and loads, then click Run.")
                .color(Color32::from_rgb(220, 140, 20))
                .small(),
        );
    } else if s.stale {
        ui.label(RichText::new("The model has changed. Click the part again to update it here.").weak().small());
    }
    ui.add_space(4.0);
    // the load cases: one tab each, the one chosen is set up below and shown on the part
    ui.horizontal_wrapped(|ui| {
        for (i, name) in s.cases.iter().enumerate() {
            if ui.selectable_label(i == s.active, name).on_hover_text("Show this load case and its settings").clicked() {
                actions.push(UiAction::StressCase(i));
            }
        }
        if ui.small_button("+ Case").on_hover_text("Add another set of loads for the same part and supports").clicked() {
            actions.push(UiAction::StressAddCase);
        }
        if s.cases.len() > 1 && ui.small_button("Remove").on_hover_text("Remove this case and its results").clicked() {
            actions.push(UiAction::StressRemoveCase);
        }
    });
    ui.add_space(2.0);
    ui.label("Clicking the part marks");
    ui.horizontal(|ui| {
        ui.label(RichText::new("■").color(Color32::from_rgb(SUPPORT[0], SUPPORT[1], SUPPORT[2])));
        if ui.selectable_label(s.hold, "Supports").on_hover_text("Faces held in place, such as bolted, welded, or clamped ones").clicked() {
            actions.push(UiAction::StressPick(true));
        }
        ui.add_space(8.0);
        ui.label(RichText::new("■").color(Color32::from_rgb(LOAD[0], LOAD[1], LOAD[2])));
        if ui.selectable_label(!s.hold, "Loads").on_hover_text("Faces this case's force pushes on, spread evenly across them").clicked() {
            actions.push(UiAction::StressPick(false));
        }
    });
    ui.horizontal(|ui| {
        ui.label(format!(
            "{} and {} in this case",
            count(s.supports, "support face", "support faces"),
            count(s.loads, "load face", "load faces")
        ));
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
        let r = ui
            .add(egui::TextEdit::singleline(&mut text).desired_width(90.0))
            .on_hover_text("Total force in N, kN, kg (as a weight), or lb");
        if r.changed() {
            if let Some(f) = parse_force(&text) {
                set.force = f;
            }
        }
        if parse_force(&text).is_none() {
            ui.label(RichText::new("Use N, kN, kg, or lb").color(Color32::from_rgb(200, 60, 40)).small());
        }
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    egui::ComboBox::from_label("Direction").selected_text(DIRECTIONS[set.direction.min(DIRECTIONS.len() - 1)]).show_ui(ui, |ui| {
        for (i, d) in DIRECTIONS.iter().enumerate() {
            ui.selectable_value(&mut set.direction, i, *d);
        }
    });
    ui.checkbox(&mut set.gravity, "Include the part's own weight");
    let presets = Material::presets();
    egui::ComboBox::from_label("Material").selected_text(presets.get(set.material).map_or("", |m| m.name.as_str()).to_string()).show_ui(
        ui,
        |ui| {
            for (i, m) in presets.iter().enumerate() {
                ui.selectable_value(&mut set.material, i, m.name.as_str()).on_hover_text(format!(
                    "Stiffness {:.0} GPa, yield {:.0} MPa, {:.0} kg/m³ (typical values)",
                    m.youngs_modulus / 1e9,
                    m.yield_strength / 1e6,
                    m.density
                ));
            }
        },
    );
    let mut auto = set.divisions == 0;
    if ui
        .checkbox(&mut auto, if s.plate { "Automatic element size" } else { "Automatic cube size" })
        .on_hover_text(if s.plate {
            "Uses 100 shell elements along the longest side"
        } else {
            "Uses the largest cubes that fill the part to within 3% of its volume, so thin walls keep their thickness"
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
                Some(t) if s.plate => format!("{cube:.2} mm elements through the middle of the {t} mm sheet"),
                None if s.plate => format!("{cube:.2} mm elements through the middle of the plate"),
                Some(t) if cube > t / 2.0 + 1e-9 => {
                    format!("{cube:.2} mm cubes. That's fewer than two across the {t} mm sheet, so use more cubes for an accurate result.")
                }
                Some(t) => format!("{cube:.2} mm cubes ({:.1} across the {t} mm sheet)", t / cube),
                None => format!("{cube:.2} mm cubes. Walls should be at least two cubes thick."),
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
        ui.label(RichText::new("This case hasn't been run yet. Run solves every case.").weak().small());
    }
    if let Some(r) = &s.result {
        ui.add_space(6.0);
        ui.separator();
        let (verdict, color) = if r.safety < 1.0 {
            ("It would bend permanently. The stress is above the yield strength.", Color32::from_rgb(210, 40, 30))
        } else if r.safety < 2.0 {
            ("It holds, but with little margin", Color32::from_rgb(220, 140, 20))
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
        ui.add_enabled(show, egui::Checkbox::new(&mut exaggerate, format!("Exaggerate the bend (x{:.0})", r.scale)));
        if (show, exaggerate) != (s.show, s.exaggerate) {
            actions.push(UiAction::StressShow(show, exaggerate));
        }
        if !r.converged {
            ui.label(RichText::new("The solver stopped early, so these numbers are rough.").color(Color32::from_rgb(220, 140, 20)).small());
        }
        for n in &r.notes {
            ui.label(RichText::new(crate::sentence(n)).weak().small());
        }
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(
            "This is a linear, static test. It assumes that the part bends only a little and springs back. It doesn't cover buckling, \
             fatigue, bolts, welds, or contact. Results are too high at sharp inside corners and at the edges of supports. Material \
             values are typical, not from a supplier.",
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
                    "Solves the same cubes in CalculiX, so you can compare its result with Run's. The same limits on the number of cubes \
                     apply.",
                )
                .clicked()
        {
            actions.push(UiAction::StressCalculix);
        }
    });
    if s.calculix
        && ui
            .small_button("Export for CalculiX…")
            .on_hover_text(
                "Saves the study as a CalculiX input file (.inp) with the cubes, the material, the supports, and a step for each load case",
            )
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

    /// DAE-91: a part with a hidden face, and one on a layer that is off, is tested whole, as the Solid Tools read a solid,
    /// and drawn as it is shown.
    #[test]
    fn a_part_with_a_hidden_face_is_tested_whole() {
        // the bar of the test above with its top hidden and a side on a layer that is off
        let (mut m, g) = bar(0.1);
        m.open(g).unwrap();
        let facing = |m: &Model, axis: usize| (0..m.mesh().face_count()).find(|&f| m.mesh().face_normal(f)[axis] > 0.9).unwrap();
        let top = facing(&m, 2);
        m.hide(&[top], &[], &[]).unwrap();
        let side = facing(&m, 1);
        let off = m.add_layer("Off").unwrap();
        m.assign_layer(&[side], &[], &[], off).unwrap();
        m.set_layer_visible(off, false).unwrap();
        m.close_all();
        let mut s = Stress::new(&m, g).unwrap();
        assert_eq!(s.mesh.faces.len(), 6, "every face, the hidden ones too");
        let volume = daedalus_fea::voxel::mesh_volume(&s.part.triangles);
        assert!((volume - 1e-5).abs() < 1e-12, "closed all round: {volume}");
        let (lo, hi) = daedalus_fea::voxel::bounds(&s.part.triangles);
        let mid = |a: usize| (lo[a] + hi[a]) / 2.0;
        assert!(s.pick([lo[0], mid(1), mid(2)]).contains("1 support"));
        s.hold = false;
        assert!(s.pick([hi[0], mid(1), mid(2)]).contains("1 load"));
        let (drawn, _) = s.display(m.state()).expect("painted while being set up");
        assert_eq!(drawn.faces.len(), 4, "the hidden face and the one on the layer that is off are not drawn");
        s.set_settings(Settings { divisions: 40, ..s.settings() });
        s.run(m.state()).unwrap();
        solve(&mut s);
        let v = s.view(&m);
        assert_eq!(v.error, None);
        let r = v.result.unwrap();
        assert!((r.max_mm - 0.2015).abs() < 0.01, "as the bar with nothing hidden: tip {} mm", r.max_mm);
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
        let v = s.view(&m);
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
        assert_eq!(s.view(&m).cases, ["Case 1", "Case 2"]);
        assert_eq!(s.view(&m).active, 1);
        assert_eq!(s.view(&m).loads, 0, "a new case has no loads yet");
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
        let one = s.view(&m).result.unwrap();
        assert_eq!(one.case, "Case 1");
        assert!((one.max_mm - 0.2015).abs() < 0.01, "{}", one.max_mm);
        assert_eq!(one.cases.len(), 2);
        s.select_case(1);
        let two = s.view(&m).result.unwrap();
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
        assert!(s.view(&m).result.is_none() && s.view(&m).solved == 2);
        s.remove_case();
        s.remove_case();
        assert_eq!(s.view(&m).cases, ["Case 1"]);
        assert!(s.view(&m).result.is_none(), "results for cases that are gone are dropped");
        s.remove_case();
        assert_eq!(s.view(&m).cases.len(), 1, "the last case stays");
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
        assert!(s.view(&m).plate);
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
        let v = s.view(&m);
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
        scene.notes.stress = Some(s.to_text());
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
        let before = s.view(&m);
        let first = s.display(m.state()).unwrap().0.clone();
        assert!(before.show && !before.stale && !before.outdated);

        let m2 = saved_and_opened(&m, &s);
        let mut back = Stress::from_text(&m2, &s.to_text()).unwrap();
        let after = back.view(&m2);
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
        let mut keys = vec![s.saved_key()];
        let changed = |keys: &mut Vec<u64>, s: &Stress, what: &str| {
            let k = s.saved_key();
            assert!(!keys.contains(&k), "{what} changes the key");
            keys.push(k);
        };
        s.pick([lo[0], mid(1), mid(2)]);
        changed(&mut keys, &s, "a support");
        s.hold = false; // which list the next click goes to: not saved
        assert_eq!(Some(s.saved_key()), keys.last().copied());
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
        assert_eq!(Stress::from_text(&m2, &s.to_text()).unwrap().saved_key(), s.saved_key());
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
    fn a_saved_study_of_a_part_that_changed_is_marked_old_and_loses_the_picks_of_faces_that_are_gone() {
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
        let text = s.to_text();
        // the same group, 1 mm longer, in the same place of another model: none of its faces is one of those picked
        let (longer, g2) = bar(0.101);
        assert_eq!(g2, g);
        let mut back = Stress::from_text(&longer, &text).unwrap();
        let v = back.view(&longer);
        assert!(v.outdated && v.stale, "old");
        assert_eq!((v.supports, v.loads), (0, 0), "the faces picked are not there");
        assert_eq!(v.settings.force, 100.0);
        let r = v.result.expect("the result is kept");
        assert!(r.max_mm > 0.0);
        assert!(v.show && back.display(longer.state()).is_some(), "still drawn, as it was");
        assert!(back.run(longer.state()).unwrap_err().contains("support"), "picks first");
        // the old result stays old when it is saved again
        let again = Stress::from_text(&longer, &back.to_text()).unwrap();
        assert!(again.view(&longer).outdated);
        // working it out again makes it current
        back.pick([0.0, 0.005, 0.005]);
        back.hold = false;
        back.pick([0.101, 0.005, 0.005]);
        back.set_settings(Settings { divisions: 40, ..back.settings() });
        back.run(longer.state()).unwrap();
        solve(&mut back);
        assert!(!back.view(&longer).outdated);
    }

    #[test]
    fn a_saved_study_finds_its_picked_faces_again_after_the_part_is_edited() {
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
        let ids = (s.mesh.face_id(s.supports[0]), s.mesh.face_id(s.cases[0].loads[0]));
        let text = s.to_text();
        assert!(text.starts_with("stress 3\n") && text.contains(&format!("\nsupports {}\n", ids.0)), "picks by identity: {text}");
        // saved and opened, then the group is opened, its load end pulled out by 1 cm, and closed again
        let mut m = saved_and_opened(&m, &s);
        m.open(g).unwrap();
        let end = (0..m.mesh().face_count()).find(|&f| m.mesh().face_id(f) == ids.1).expect("the end face");
        m.push_pull(end, 0.01).unwrap();
        m.close();
        let mut back = Stress::from_text(&m, &text).unwrap();
        let v = back.view(&m);
        assert!(v.outdated, "the result was worked out on the shorter bar");
        assert_eq!((v.supports, v.loads), (1, 1), "the faces picked are still there");
        assert_eq!(back.mesh.face_id(back.supports[0]), ids.0, "the face that holds the part is the same face");
        assert_eq!(back.mesh.face_id(back.cases[0].loads[0]), ids.1, "and so is the one that is pushed");
        back.run(m.state()).unwrap();
        solve(&mut back);
        assert!(!back.view(&m).outdated, "run again on the picks it kept");
    }

    #[test]
    fn a_face_of_a_component_placed_twice_in_the_part_is_kept_by_its_number_only_while_the_shape_is_the_same() {
        // a group of two copies of a 10 mm cube component, 1 cm apart
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        m.push_pull(f, 0.01).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let cube = m.make_group(&all, &[], true).unwrap();
        let copy = m.copy_instances(&[cube], &daedalus_core::scene::Xform::translation([0.02, 0.0, 0.0])).unwrap()[0];
        let g = m.make_group(&[], &[cube, copy], false).unwrap();
        let mut s = Stress::new(&m, g).unwrap();
        s.pick([0.0, 0.005, 0.005]);
        s.hold = false;
        s.pick([0.03, 0.005, 0.005]);
        let picked = [s.supports[0], s.cases[0].loads[0]];
        // each face of the component is on both copies: its identity names neither, so both are saved by their numbers
        assert!(picked.iter().all(|&f| s.mesh.face_id(f) == 0));
        let text = s.to_text();
        assert_eq!(text.matches('@').count(), 2, "{text}");
        let back = Stress::from_text(&m, &text).unwrap();
        assert_eq!([back.supports[0], back.cases[0].loads[0]], picked, "the same faces on the same shape");
        let mut again = Stress::new(&m, g).unwrap();
        again.keep_settings(&s);
        assert_eq!([again.supports[0], again.cases[0].loads[0]], picked, "and when the part is read again in the session");
        // the first copy erased: the other copy's faces have the component's identities now, and none of them was picked
        m.open(g).unwrap();
        m.erase_instances(&[0]).unwrap();
        m.close();
        let v = Stress::from_text(&m, &text).unwrap().view(&m);
        assert_eq!((v.supports, v.loads), (0, 0), "saved, no face is held or pushed");
        let mut again = Stress::new(&m, g).unwrap();
        again.keep_settings(&s);
        assert_eq!((again.supports.len(), again.cases[0].loads.len()), (0, 0), "nor in the session");
    }

    #[test]
    fn a_study_that_was_never_run_is_saved_too_and_a_bad_text_is_refused() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        s.pick([0.0, 0.005, 0.005]);
        let text = s.to_text();
        assert!(!text.contains("result"));
        let back = Stress::from_text(&m, &text).unwrap();
        let v = back.view(&m);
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
        // face numbers past the part's faces, and faces no face of the part is, are dropped, not trusted
        for wild in ["supports @99999 ", "supports 99999 "] {
            let wild = text.replace("supports ", wild);
            assert_ne!(wild, text);
            let v = Stress::from_text(&m, &wild).unwrap().view(&m);
            assert_eq!(v.supports, 1, "{wild}");
        }
        // a face is written by its number in versions 1 and 2, by its identity (never 0) or `@` and its number in this one
        for bad in ["supports 0 ", "supports @-1 ", "supports @x ", "supports x "] {
            assert!(Stress::from_text(&m, &text.replace("supports ", bad)).is_err(), "{bad}");
        }
        assert!(Stress::from_text(&m, &text.replace("stress 3", "stress 2").replace("supports ", "supports @0 ")).is_err());
        // a result's surface of one square, and the ways it can be broken
        let report = "report 1 40 0.0025 0 2 0 0 0 1e-6 0 0 0 1 1 0 1 1 0 0 0 Case 1";
        let surface = "surface 4 1\np 0 0 0\np 0.01 0 0\np 0.01 0.01 0\np 0 0.01 0\ns 0 1 2 3 -\n";
        let good = format!("stress 2\npart {g} 0 0\nresult 1\n{surface}{report}\nv 0 0 0 1\nv 0 0 -1e-6 2\nv 0 0 -1e-6 2\nv 0 0 0 1");
        let back = Stress::from_text(&m, &good).unwrap();
        let q = &back.result.as_ref().unwrap().0[0].surface;
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].corners[2], q[0].displacement[2], q[0].stress[2], q[0].face), ([0.01, 0.01, 0.0], [0.0, 0.0, -1e-6], 2.0, None));
        for (what, from, to) in [
            ("a newer version", "stress 2", "stress 4"),
            ("a corner past the surface's", "s 0 1 2 3", "s 0 1 2 4"),
            ("fewer corners than it says", "surface 4 1", "surface 5 1"),
            ("fewer squares than it says", "surface 4 1", "surface 4 2"),
            ("more corners than it says", "surface 4 1", "surface 3 1"),
            ("a value short", "\nv 0 0 0 1", ""),
            ("a value too many", "\nv 0 0 0 1", "\nv 0 0 0 1\nv 0 0 0 1"),
            ("a value that is no number", "v 0 0 0 1", "v 0 0 NaN 1"),
            ("values with no surface", surface, ""),
            // after the report it would be read as a square of it, were it not refused in this version
            ("a square as version 1 wrote it", "\nv 0 0 0 1", "\nq 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 1 1 1 -\nv 0 0 0 1"),
            ("a surface in a version 1 text", "stress 2", "stress 1"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good);
            assert!(Stress::from_text(&m, &bad).is_err(), "{what}");
        }
    }

    #[test]
    fn a_study_saved_by_an_earlier_daedalus_is_still_read() {
        // version 1: the part by its number in the top level, each square of a surface on a line of its own
        let (m, g) = bar(0.1);
        let h = Stress::new(&m, g).unwrap().part_hash;
        let text = format!(
            "stress 1\npart {g} {h:016x} {h:016x}\nmaterial Mild steel (A36)\nsettings 40 0 1 1\nsupports 0\ncase 100 0 0 1 Case 1\n\
             result 0.5\nreport 640 40 0.0025 0 60000000 0 0 0.01 0.0002 0.1 0 0.01 4.1 0.078 0 120 1 0 0 100 Case 1\n\
             q 0 0 0 0.0025 0 0 0.0025 0.0025 0 0 0.0025 0 0 0 0 0 0 -0.000001 0 0 -0.000001 0 0 0 1000000 2000000 2000000 1000000 4"
        );
        let back = Stress::from_text(&m, &text).unwrap();
        let v = back.view(&m);
        assert_eq!((v.supports, v.loads, v.outdated, v.stale, v.show), (1, 1, false, false, true));
        let (reports, seconds, _) = back.result.as_ref().unwrap();
        assert_eq!((*seconds, reports.len(), reports[0].max_stress), (0.5, 1, 6e7));
        let q = &reports[0].surface;
        assert_eq!(q.len(), 1);
        let single = |x: f32| f64::from(x);
        assert_eq!(q[0].corners[2], [single(0.0025), single(0.0025), 0.0]);
        assert_eq!(q[0].displacement[1], [0.0, 0.0, single(-0.000001)]);
        assert_eq!((q[0].stress, q[0].face), ([1e6, 2e6, 2e6, 1e6], Some(4)));
        // saved again, it is written as this version
        let again = back.to_text();
        assert!(again.starts_with("stress 3\n") && again.contains("\nsurface 4 1\n"), "{again}");
        let q2 = &Stress::from_text(&m, &again).unwrap().result.unwrap().0[0].surface;
        assert_eq!((q2[0].stress, q2[0].face), (q[0].stress, q[0].face));
        for (p2, p) in q2[0].corners.iter().flatten().zip(q[0].corners.iter().flatten()) {
            assert!((p2 - p).abs() <= 1e-7 * p.abs(), "single precision: {p2} {p}");
        }
        assert!((q2[0].displacement[1][2] / q[0].displacement[1][2] - 1.0).abs() < 5e-4);
        // and its picks, by their faces' numbers then, by their identities now
        let picked = Stress::from_text(&m, &again).unwrap();
        assert_eq!((picked.supports.as_slice(), picked.cases[0].loads.as_slice()), (&[0][..], &[1][..]));
        // version 2 wrote the picks by their numbers too: kept on the shape they were picked on, left behind on another
        let two = |hash: u64| format!("stress 2\npart {g} {hash:016x} {hash:016x}\nsettings 40 0 0 1\nsupports 0\ncase 100 0 0 1 Case 1");
        let v = Stress::from_text(&m, &two(h)).unwrap().view(&m);
        assert_eq!((v.supports, v.loads), (1, 1));
        let v = Stress::from_text(&m, &two(!h)).unwrap().view(&m);
        assert_eq!((v.supports, v.loads), (0, 0));
    }

    /// A model with a 10 mm cube as a group at the top level and a group beside it that holds another such cube and the bar of
    /// [`bar`]: the outer group's number in the top level and the bar's inside it.
    fn bar_in_a_group() -> (Model, usize, usize) {
        let mut m = Model::new();
        let solid = |m: &mut Model, at: [f64; 3], len: f64| {
            let f = m.add_rectangle(at, [len, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
            m.push_pull(f, 0.01).unwrap();
            let all: Vec<usize> = (0..m.mesh().face_count()).collect();
            m.make_group(&all, &[], false).unwrap()
        };
        solid(&mut m, [0.5, 0.0, 0.0], 0.01);
        let cube = solid(&mut m, [0.3, 0.0, 0.0], 0.01);
        let bar = solid(&mut m, [0.0; 3], 0.1);
        let outer = m.make_group(&[], &[cube, bar], false).unwrap();
        m.open(outer).unwrap();
        let bar = (0..m.instances().len()).find(|&i| Stress::new(&m, i).is_ok_and(|s| (longest(&s.part) - 0.1).abs() < 1e-9)).unwrap();
        m.close();
        (m, outer, bar)
    }

    #[test]
    fn a_study_of_a_part_inside_an_open_group_is_saved_and_comes_back_in_that_group() {
        let (mut m, outer, bar) = bar_in_a_group();
        m.open(outer).unwrap();
        let within = m.open_names();
        let mut s = Stress::new(&m, bar).unwrap();
        s.pick([0.0, 0.005, 0.005]);
        s.hold = false;
        s.pick([0.1, 0.005, 0.005]);
        s.set_settings(Settings { divisions: 40, ..s.settings() });
        s.run(m.state()).unwrap();
        solve(&mut s);
        let before = s.view(&m);
        assert!(before.elsewhere.is_none() && s.is_part(m.open_path(), bar));
        let text = s.to_text();
        assert!(text.contains(&format!("\npart {outer}/{bar} ")), "found by the group it is in");
        // a saved model opens at its top level
        let m2 = saved_and_opened(&m, &s);
        assert_eq!(m2.open_depth(), 0);
        let mut back = Stress::from_text(&m2, &text).unwrap();
        let after = back.view(&m2);
        assert_eq!(after.name, before.name);
        assert_eq!((after.supports, after.loads), (1, 1), "the picks are found in the group");
        assert_eq!(back.mesh.face_id(back.supports[0]), s.mesh.face_id(s.supports[0]));
        assert_eq!(back.mesh.face_id(back.cases[0].loads[0]), s.mesh.face_id(s.cases[0].loads[0]));
        assert!(!after.outdated && !after.stale && after.show, "its result is current");
        assert_eq!(after.result.unwrap().max_mm, before.result.unwrap().max_mm);
        // drawn and clicked in its group, not on the top level's instance of its number
        assert_eq!(after.elsewhere, Some(format!("To see the part painted and click its faces, open {}.", within[0])));
        assert!(!back.is_part(m2.open_path(), bar));
        let mut inside = m2.clone();
        inside.open(outer).unwrap();
        assert!(back.is_part(inside.open_path(), bar) && back.view(&inside).elsewhere.is_none());
        assert!(back.display(inside.state()).is_some());
        // run again from the top level, it reads the same part
        back.run(m2.state()).unwrap();
        solve(&mut back);
        assert!(!back.view(&m2).outdated);
        assert_eq!(back.to_text().lines().nth(1), text.lines().nth(1));
    }

    #[test]
    fn the_panel_says_which_groups_to_close_and_open_to_get_to_the_part() {
        let (mut m, outer, bar) = bar_in_a_group();
        let beside = (0..m.instances().len()).find(|&i| i != outer).unwrap();
        m.open(outer).unwrap();
        let s = Stress::new(&m, bar).unwrap();
        let outer_name = m.open_names()[0].clone();
        assert_eq!(s.view(&m).elsewhere, None);
        let way = |m: &Model| s.view(m).elsewhere.unwrap_or_default();
        // from a group inside the part's group: close that one only, the part's group is open already
        let cube = (0..m.instances().len()).find(|&i| i != bar).unwrap();
        m.open(cube).unwrap();
        let cube_name = m.open_names()[1].clone();
        assert_ne!(cube_name, outer_name);
        assert_eq!(way(&m), format!("To see the part painted and click its faces, close {cube_name}."));
        // from the top level: open the part's group
        m.close();
        m.close();
        assert_eq!(way(&m), format!("To see the part painted and click its faces, open {outer_name}."));
        // from a group beside it: close that one, then open the part's group
        m.open(beside).unwrap();
        let beside_name = m.open_names()[0].clone();
        assert_eq!(way(&m), format!("To see the part painted and click its faces, close {beside_name}, then open {outer_name}."));
        // a part in the top level, seen from two groups deep: close both, the inner one first
        m.close();
        let top = Stress::new(&m, beside).unwrap();
        m.open(outer).unwrap();
        m.open(cube).unwrap();
        assert_eq!(
            top.view(&m).elsewhere.unwrap_or_default(),
            format!("To see the part painted and click its faces, close {cube_name} and {outer_name}.")
        );
    }

    #[test]
    fn a_study_an_earlier_daedalus_can_hold_is_written_in_its_version() {
        // a part in the top level with no picks and no result: version 1 holds all of it, so an earlier Daedalus keeps it too
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        s.set_settings(Settings { force: 250.0, ..s.settings() });
        let text = s.to_text();
        assert!(text.starts_with("stress 1\n") && text.contains(&format!("\npart {g} ")), "{text}");
        assert_eq!(Stress::from_text(&m, &text).unwrap().saved_key(), s.saved_key());
        // picks are written by their faces' identities, which only this version holds
        s.pick([0.0, 0.005, 0.005]);
        s.hold = false;
        s.pick([0.1, 0.005, 0.005]);
        let text = s.to_text();
        assert!(text.starts_with("stress 3\n"), "{text}");
        assert_eq!(Stress::from_text(&m, &text).unwrap().saved_key(), s.saved_key());
        // a part inside a group needs version 2 (and so does a result, see the test of an earlier Daedalus's study)
        let (mut m, outer, bar) = bar_in_a_group();
        m.open(outer).unwrap();
        let text = Stress::new(&m, bar).unwrap().to_text();
        assert!(text.starts_with("stress 2\n") && text.contains(&format!("\npart {outer}/{bar} ")), "{text}");
    }

    /// What a study's result adds to its model's `.ddls` file (the `stress` lines from `result` on), in bytes for each of the
    /// `squares` squares of its surface.
    fn bytes_per_square(m: &Model, text: &str, squares: usize) -> f64 {
        let file = |t: &str| {
            let mut scene = m.document();
            scene.notes.stress = Some(t.to_string());
            daedalus_io::native::write_scene(&scene).len()
        };
        let bare = text.split("\nresult ").next().unwrap();
        (file(text) - file(bare)) as f64 / squares as f64
    }

    #[test]
    fn a_result_surface_is_saved_in_less_than_half_the_room_and_comes_back_to_four_digits() {
        let (m, g) = bar(0.1);
        let mut s = Stress::new(&m, g).unwrap();
        s.pick([0.0, 0.005, 0.005]);
        s.hold = false;
        s.pick([0.1, 0.005, 0.005]);
        s.set_settings(Settings { divisions: 40, ..s.settings() });
        s.run(m.state()).unwrap();
        solve(&mut s);
        let text = s.to_text();
        let saved = s.result.as_ref().unwrap().0[0].clone();
        let squares = saved.surface.len();
        // version 1 of the text wrote this result in 313 bytes a square: a line of 29 numbers each
        let one = bytes_per_square(&m, &text, squares);
        assert!(one < 313.0 / 2.0, "{one:.1} bytes a square");
        // the corners in single precision as before, the displacements and stresses to four significant digits
        let back = Stress::from_text(&saved_and_opened(&m, &s), &text).unwrap();
        let got = &back.result.as_ref().unwrap().0[0];
        assert_eq!(got.surface.len(), squares);
        let near = |a: f64, b: f64, rel: f64| (a - b).abs() <= rel * b.abs();
        for (q, p) in got.surface.iter().zip(&saved.surface) {
            assert_eq!(q.face, p.face);
            for c in 0..4 {
                for a in 0..3 {
                    assert!(near(q.corners[c][a], p.corners[c][a], 1e-7), "{:?} {:?}", q.corners, p.corners);
                    assert!(near(q.displacement[c][a], p.displacement[c][a], 5e-4), "{:?} {:?}", q.displacement, p.displacement);
                }
                assert!(near(q.stress[c], p.stress[c], 5e-4), "{:?} {:?}", q.stress, p.stress);
            }
        }
        // a second case is drawn on the same squares: it adds its values alone
        s.add_case();
        s.pick([0.1, 0.005, 0.005]);
        s.set_settings(Settings { force: 300.0, direction: 2, ..s.settings() });
        s.run(m.state()).unwrap();
        solve(&mut s);
        let two = bytes_per_square(&m, &s.to_text(), squares);
        assert!(two - one < one / 2.0, "{one:.1} bytes a square for one case, {two:.1} for two");
        let back = Stress::from_text(&m, &s.to_text()).unwrap();
        let (a, b) = (&back.result.as_ref().unwrap().0[1], &s.result.as_ref().unwrap().0[1]);
        assert_eq!(a.surface.len(), b.surface.len());
        assert!(a.surface.iter().zip(&b.surface).all(|(q, p)| q.face == p.face && (0..4).all(|c| near(q.stress[c], p.stress[c], 5e-4))));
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
        let without = s.view(&m);
        assert!(!without.calculix);
        let (texts, actions) = drawn_run_buttons(&without);
        assert_eq!(texts, ["Run"], "hidden, not greyed out");
        assert!(actions.is_empty());
        assert_eq!(s.run_calculix(m.state()).unwrap_err(), "CalculiX isn't installed");
        s.calculix = Some(PathBuf::from("ccx"));
        let (texts, _) = drawn_run_buttons(&s.view(&m));
        assert_eq!(texts, ["Run", "Run in CalculiX", "Export for CalculiX…"]);
        let busy = StressView { running: Some((0.5, "Solving with CalculiX".into())), ..s.view(&m) };
        assert_eq!(drawn_run_buttons(&busy).0, ["Solving with CalculiX"], "while a job runs, its progress instead");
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
    fn a_run_that_fails_says_so_and_why() {
        let (m, mut s) = held_bar();
        s.calculix = Some(std::env::temp_dir().join(format!("daedalus-no-ccx-{}", std::process::id())));
        s.run_calculix(m.state()).unwrap();
        assert_eq!(solve(&mut s), "Couldn't finish the stress test.");
        let why = s.view(&m).error.unwrap_or_default();
        assert!(why.starts_with("Couldn't start CalculiX (") && why.ends_with('.'), "{why}");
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
        assert!(s.view(&m).running.is_some(), "written on a thread of its own, its progress shown");
        assert_eq!(solve(&mut s), format!("Exported the stress test to {}.", crate::short(&path)));
        let v = s.view(&m);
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
        assert!(said.starts_with("Couldn't export the stress test: "), "{said}");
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
