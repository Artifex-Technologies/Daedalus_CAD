//! Stress Test studies for CalculiX, the free finite-element program, a second solver for the same cubes (direct by default,
//! where our own conjugate gradients may stop before they settle; the cube limits are our own run's): the study written as a
//! CalculiX input deck, CalculiX's solver (`ccx`) run on it as a program of its own when it is installed, and its results file
//! read back as a result like our own.
//!
//! The deck (`.inp`, keywords as the CalculiX user's manual gives them) holds the problem our own run works out: every cube an
//! eight-node brick with incompatible modes (C3D8I; hex8's corner order is CalculiX's), the nodes numbered from 1 in the grid's
//! order, the supports before the steps, so every step keeps them (`*BOUNDARY`: the nodes held in all three directions as the
//! node set SUPPORTS, and a node a sliding support holds only across its face in that direction alone, `node, d, d`), and a
//! static step for each load case: its loads as the same forces at the same nodes (`*CLOAD`), the part's own weight as gravity
//! on every brick (`*DLOAD`, `GRAV`) and its temperature (`*TEMPERATURE`: one for the node set NALL, or a heat study's, each
//! node its own as our own run reads it). A deck with a temperature gives the material its expansion (`*EXPANSION`, its `ZERO`
//! the study's reference temperature) and the part the reference temperature to start from (`*INITIAL CONDITIONS`), so a
//! node's thermal strain is α (T - T_ref), as in our own run. A step after the first starts by taking away the loads and the
//! temperature of the one before (`OP=NEW`; a temperature goes back to the reference). Each step asks for the displacements
//! (`U`) and stresses (`S`) in the results file; CalculiX's stress is the one the part carries, its strain less the thermal
//! strain, as our own run reports it. Units are SI: m, N, Pa, kg/m³, and °C. A flat plate our own run would make of shell
//! elements is written as cubes too.
//!
//! The results file (`.frd`, as text, as the "Result Format" section of the CalculiX GraphiX manual describes it) holds the
//! nodes (a block headed `2C`), the elements (`3C`, the deck's own: passed over) and blocks of results (`100C`), each named
//! (`-4`: DISP, STRESS, ...) with its components (`-5`) and a line of numbers for each node (`-1`, continued on `-2` lines).
//! The numbers are twelve characters wide and may touch, so they are read by their columns.
//!
//! A run works out every case on the cubes first (a study refused at a later case never starts CalculiX), then writes a deck
//! for each case (a step each, so a case's results are the file's only ones) into a folder of its own, runs `ccx -i caseN`
//! there, and reads `caseN.frd`: every node of the deck must be in it, where the deck has it (nodes CalculiX adds of its own
//! are left out). The folder goes as soon as the results are read. Another thread can stop a run ([`Stop`]): `ccx` is killed
//! and its folder removed before `run` returns, so a program that quits waits for that while the files are out, and leaves
//! neither behind. CalculiX is GPL: it is only run as a separate program, nothing of it is linked or copied.

use crate::solve::System;
use crate::{checked, fill, hex8, Filled, LoadCase, Part, Report, Solution, Study, Temperature, FINDING_SUPPORTS};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// CalculiX's solver on this machine, if it is installed: the first found in the folders of `PATH` ([`find_in`]).
pub fn find() -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?)
}

/// The first folder of `path` (a list as `PATH` holds it) with CalculiX's solver in it, by any of the names it is installed
/// under: `ccx`, a version's own name (`ccx_2.21`, the newest when there are several), or `CalculiX`.
pub fn find_in(path: &OsStr) -> Option<PathBuf> {
    let exe = std::env::consts::EXE_SUFFIX;
    for dir in std::env::split_paths(path) {
        let plain = dir.join(format!("ccx{exe}"));
        if runnable(&plain) {
            return Some(plain);
        }
        let version = |p: &PathBuf| -> Option<Vec<u32>> {
            let name = p.file_name()?.to_str()?.strip_suffix(exe)?.strip_prefix("ccx_")?;
            name.split('.').map(|n| n.parse().ok()).collect()
        };
        let newest = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter_map(|p| version(&p).filter(|_| runnable(&p)).map(|v| (v, p)))
            .max();
        if let Some((_, p)) = newest {
            return Some(p);
        }
        let named = dir.join(format!("CalculiX{exe}"));
        if runnable(&named) {
            return Some(named);
        }
    }
    None
}

fn runnable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// The study as a CalculiX input deck: the cubes our own run would fill the part with, held, loaded and heated the same way, a
/// static step for each load case. Refused for what a run refuses. `progress` gets a fraction (0..1) and what is being done.
pub fn deck(part: &Part, study: &Study, progress: &mut dyn FnMut(f32, &str)) -> Result<String, String> {
    let part = checked(part, study)?;
    let filled = fill(&part, study.divisions, FINDING_SUPPORTS, progress)?;
    let sys = filled.system(&part, study)?;
    let steps = study.cases.iter().map(|c| Step::of(&filled, &sys, c)).collect::<Result<Vec<_>, String>>()?;
    progress(0.5, "writing the deck");
    Ok(write(&filled, &sys, study, &steps))
}

/// A load case as a step of the deck holds it, worked out on the cubes as our own run works it out.
struct Step<'a> {
    case: &'a LoadCase,
    /// Its loads as forces at the nodes (three per node of `sys`), without the part's own weight.
    forces: Vec<f64>,
    /// Its temperature at each node of `sys`, °C, if it has one.
    temperatures: Option<Vec<f64>>,
}

impl<'a> Step<'a> {
    fn of(filled: &Filled, sys: &System, case: &'a LoadCase) -> Result<Step<'a>, String> {
        Ok(Step { case, forces: filled.load_forces(sys, case)?, temperatures: filled.temperatures(sys, case)? })
    }
}

/// A number as the deck writes it: to twelve significant digits (so a grid's 0.30000000000000004 is 0.3), in the shorter of the
/// plain and the exponent form (CalculiX reads both; short keeps every number well inside the width CalculiX reads).
fn num(x: f64) -> String {
    let r: f64 = format!("{x:.11e}").parse().unwrap_or(x);
    if r == 0.0 {
        return "0".into();
    }
    let (plain, exponent) = (format!("{r}"), format!("{r:e}"));
    if exponent.len() < plain.len() {
        exponent
    } else {
        plain
    }
}

fn join(numbers: impl IntoIterator<Item = String>) -> String {
    numbers.into_iter().collect::<Vec<_>>().join(", ")
}

/// A name CalculiX takes: the words of `name` in capitals, joined by underscores.
fn keyword_name(name: &str) -> String {
    let words: Vec<String> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_uppercase).collect();
    if words.is_empty() {
        "MATERIAL".into()
    } else {
        words.join("_").chars().take(80).collect()
    }
}

/// The deck's text: the nodes, the bricks, the supports, the material, and a step for each case.
fn write(filled: &Filled, sys: &System, study: &Study, steps: &[Step]) -> String {
    let (grid, material) = (&filled.grid, &study.material);
    let mut s = String::from("** A Daedalus Stress Test study for CalculiX: units m, N, Pa, kg\n");
    let many = if steps.len() == 1 { "1 load case".to_string() } else { format!("{} load cases", steps.len()) };
    s += &format!("** {} cubes of {} m as C3D8I bricks, {} nodes, {many}\n", grid.solid_count(), num(grid.h), sys.nodes.len());
    s += "*NODE, NSET=NALL\n";
    for (i, &n) in sys.nodes.iter().enumerate() {
        s += &format!("{}, {}\n", i + 1, join(grid.node_position(n).map(num)));
    }
    s += "*ELEMENT, TYPE=C3D8I, ELSET=EALL\n";
    for (e, c) in (0..grid.solid.len()).filter(|&c| grid.solid[c]).enumerate() {
        s += &format!("{}, {}\n", e + 1, join(grid.cube_nodes(c).map(|n| (sys.index[n] + 1).to_string())));
    }
    // the directions each node is held in: all three on a held face, the one across it on a sliding face
    let held = |i: usize| (0..3).filter(move |d| sys.fixed[i * 3 + d]);
    let everywhere: Vec<String> = (0..sys.nodes.len()).filter(|&i| held(i).count() == 3).map(|i| (i + 1).to_string()).collect();
    if !everywhere.is_empty() {
        s += "*NSET, NSET=SUPPORTS\n";
        // at most sixteen to a line
        for line in everywhere.chunks(16) {
            s += &format!("{}\n", join(line.iter().cloned()));
        }
    }
    let name = keyword_name(&material.name);
    s += &format!("** {}\n*MATERIAL, NAME={name}\n", material.name.replace(['\n', '\r'], " "));
    s += &format!("*ELASTIC\n{}, {}\n", num(material.youngs_modulus), num(material.poissons_ratio));
    s += &format!("*DENSITY\n{}\n", num(material.density));
    let heated = steps.iter().any(|step| step.case.temperature.is_some());
    let reference = num(study.reference_temperature);
    if heated {
        s += &format!("*EXPANSION, ZERO={reference}\n{}\n", num(material.expansion));
    }
    s += &format!("*SOLID SECTION, ELSET=EALL, MATERIAL={name}\n*BOUNDARY\n");
    if !everywhere.is_empty() {
        s += "SUPPORTS, 1, 3\n";
    }
    for i in (0..sys.nodes.len()).filter(|&i| held(i).count() < 3) {
        for d in held(i) {
            s += &format!("{}, {}, {}\n", i + 1, d + 1, d + 1);
        }
    }
    if heated {
        // the part starts at the reference temperature: free of thermal strain
        s += &format!("*INITIAL CONDITIONS, TYPE=TEMPERATURE\nNALL, {reference}\n");
    }
    for (k, step) in steps.iter().enumerate() {
        let case = step.case;
        s += &format!("** {}\n*STEP\n*STATIC\n", case.name.replace(['\n', '\r'], " "));
        // a step after the first takes away the loads and temperature of the one before, even when it has none of that kind
        let again = if k > 0 { ", OP=NEW" } else { "" };
        let forces: Vec<String> = step
            .forces
            .iter()
            .enumerate()
            .filter(|(_, v)| **v != 0.0)
            .map(|(i, v)| format!("{}, {}, {}\n", i / 3 + 1, i % 3 + 1, num(*v)))
            .collect();
        if k > 0 || !forces.is_empty() {
            s += &format!("*CLOAD{again}\n");
            s.extend(forces);
        }
        if k > 0 || case.gravity.is_some() {
            s += &format!("*DLOAD{again}\n");
        }
        if let Some(g) = case.gravity {
            let size = crate::len(g);
            if size > 0.0 {
                s += &format!("EALL, GRAV, {}, {}\n", num(size), join(g.map(|c| num(c / size))));
            }
        }
        if heated && (k > 0 || case.temperature.is_some()) {
            s += &format!("*TEMPERATURE{again}\n");
        }
        match &case.temperature {
            Some(Temperature::Uniform(t)) => s += &format!("NALL, {}\n", num(*t)),
            Some(Temperature::Field(_)) => {
                for (i, t) in step.temperatures.iter().flatten().enumerate() {
                    s += &format!("{}, {}\n", i + 1, num(*t));
                }
            }
            None => {}
        }
        s += "*NODE FILE\nU\n*EL FILE\nS\n*END STEP\n";
    }
    s
}

/// Tells a [`run`] from another thread to stop. CalculiX's files (a folder, and `ccx` working in it) are out only while a case
/// is being solved; [`Stop::stop`] says whether they are, so a program that quits waits for `run` to return (it kills `ccx` and
/// removes the folder) only then.
#[derive(Debug, Default)]
pub struct Stop(Mutex<Stopping>);

#[derive(Debug, Default)]
struct Stopping {
    asked: bool,
    files_out: bool,
}

impl Stop {
    /// Asks the run to stop. True when CalculiX's files are out: wait for `run` to return, it removes them. False when there are
    /// none: from now on the run makes none.
    pub fn stop(&self) -> bool {
        let mut s = self.lock();
        s.asked = true;
        s.files_out
    }

    fn lock(&self) -> MutexGuard<'_, Stopping> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a run asked to stop returns.
const STOPPED: &str = "the run was stopped";

/// A folder of its own under the system's temporary folder for CalculiX's files, removed with them when dropped.
struct Folder<'a> {
    dir: PathBuf,
    stop: &'a Stop,
}

impl<'a> Folder<'a> {
    /// A new folder, unless the run is asked to stop (looked at and made under one lock, so a stop knows it is there).
    fn new(stop: &'a Stop) -> Result<Folder<'a>, String> {
        let mut s = stop.lock();
        if s.asked {
            return Err(STOPPED.into());
        }
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("daedalus-calculix-{}-{stamp}-{n}", std::process::id()));
        // a new folder, never one that is there already
        std::fs::create_dir(&dir).map_err(|e| format!("no folder for CalculiX's files: {e}"))?;
        s.files_out = true;
        Ok(Folder { dir, stop })
    }
}

impl Drop for Folder<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        self.stop.lock().files_out = false;
    }
}

/// Solves one deck (job `job`, for the case named `case`) in CalculiX, in a folder of its own that goes when it is done, and
/// gives the text of its results file. Waits for `ccx`, and kills it when the run is asked to stop.
fn solve(ccx: &Path, job: &str, case: &str, deck: &str, stop: &Stop) -> Result<String, String> {
    let folder = Folder::new(stop)?;
    let file = |name: String| folder.dir.join(name);
    std::fs::write(file(format!("{job}.inp")), deck).map_err(|e| format!("the deck for CalculiX was not written: {e}"))?;
    // what CalculiX says goes to a file: a pipe nobody reads while it works would fill up and hold it
    let said_to = file("ccx-output.txt".into());
    let out = std::fs::File::create(&said_to).map_err(|e| format!("no file for what CalculiX says: {e}"))?;
    let err = out.try_clone().map_err(|e| format!("no file for what CalculiX says: {e}"))?;
    let mut command = Command::new(ccx);
    command.arg("-i").arg(job).current_dir(&folder.dir).stdin(Stdio::null()).stdout(out).stderr(err);
    // CalculiX solves on one thread unless told otherwise
    if std::env::var_os("OMP_NUM_THREADS").is_none() {
        command.env("OMP_NUM_THREADS", std::thread::available_parallelism().map_or(1, |n| n.get()).to_string());
    }
    let mut child = command.spawn().map_err(|e| format!("CalculiX did not start: {e}"))?;
    let status = loop {
        let waited = if stop.lock().asked {
            Err(STOPPED.to_string())
        } else {
            child.try_wait().map_err(|e| format!("CalculiX could not be followed: {e}"))
        };
        match waited {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
    };
    let said = said(&std::fs::read_to_string(&said_to).unwrap_or_default());
    if !status.success() {
        return Err(format!("CalculiX stopped on {case}: {said}"));
    }
    std::fs::read_to_string(file(format!("{job}.frd"))).map_err(|_| format!("CalculiX wrote no results for {case}: {said}"))
}

/// What CalculiX said when it stopped: its error lines, or else the last lines it wrote.
fn said(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let errors: Vec<&str> = lines.iter().copied().filter(|l| l.contains("ERROR")).take(3).collect();
    let shown = if errors.is_empty() { lines[lines.len().saturating_sub(3)..].to_vec() } else { errors };
    if shown.is_empty() {
        "it wrote nothing".into()
    } else {
        shown.join(" / ")
    }
}

/// Runs the study in CalculiX: `ccx` (as [`find`] found it) on a deck for each load case, each in a folder of its own that is
/// removed afterwards, and each case's displacements and stresses read back onto the cubes. A report for each case, in the
/// study's order, as our own run gives them. `stop` stops it from another thread; `progress` gets a fraction (0..1) and what
/// is being done.
pub fn run(part: &Part, study: &Study, ccx: &Path, stop: &Stop, progress: &mut dyn FnMut(f32, &str)) -> Result<Vec<Report>, String> {
    let part = checked(part, study)?;
    let filled = fill(&part, study.divisions, FINDING_SUPPORTS, progress)?;
    let sys = filled.system(&part, study)?;
    let weight = filled.cube_mass(study) * filled.grid.solid_count() as f64;
    // every case worked out first: a study refused at a later case never starts CalculiX
    let steps = study.cases.iter().map(|c| Step::of(&filled, &sys, c)).collect::<Result<Vec<_>, String>>()?;
    let many = steps.len();
    let mut reports = Vec::with_capacity(many);
    for (k, step) in steps.iter().enumerate() {
        let case = step.case;
        let label = if many > 1 { format!("{}: CalculiX is solving", case.name) } else { "CalculiX is solving".into() };
        progress(0.08 + 0.92 * k as f32 / many as f32, &label);
        let deck = write(&filled, &sys, study, std::slice::from_ref(step));
        let text = solve(ccx, &format!("case{}", k + 1), &case.name, &deck, stop)?;
        let mut solution = solution(&read_frd(&text)?, &filled, &sys).map_err(|e| format!("{}: {e}", case.name))?;
        // the supports hold all the case pushes with (CalculiX solves exactly, so they balance); a temperature pushes the part
        // no way as a whole
        let g = case.gravity.unwrap_or([0.0; 3]);
        solution.reaction = std::array::from_fn(|d| -(step.forces.iter().skip(d).step_by(3).sum::<f64>() + weight * g[d]));
        reports.push(filled.report(&sys, study, &case.name, solution));
    }
    progress(1.0, "done");
    Ok(reports)
}

/// CalculiX's displacements and stresses at the nodes of `sys` (CalculiX's node n is node n - 1 of `sys`; a node past those is
/// one CalculiX added of its own).
fn solution(frd: &Frd, filled: &Filled, sys: &System) -> Result<Solution, String> {
    let n = sys.nodes.len();
    // the results are this deck's: its nodes where it has them (to the six digits the file keeps)
    let mut placed = vec![false; n];
    for (id, p) in &frd.nodes {
        if let Some(i) = id.checked_sub(1).filter(|i| *i < n) {
            let q = filled.grid.node_position(sys.nodes[i]);
            if (0..3).any(|a| (p[a] - q[a]).abs() > 1e-5 * q[a].abs() + 1e-3 * filled.grid.h) {
                return Err(format!("node {id} of CalculiX's results is not where the deck has it"));
            }
            placed[i] = true;
        }
    }
    if let Some(i) = placed.iter().position(|p| !p) {
        return Err(format!("CalculiX's results leave out node {} of the deck", i + 1));
    }
    let disp = frd.last("DISP").ok_or("CalculiX's results hold no displacements")?;
    let stress = frd.last("STRESS").ok_or("CalculiX's results hold no stresses")?;
    // each node's numbers, in the order of `names`; every node of the deck must have them
    let per_node = |r: &FrdResult, names: &[&str]| -> Result<Vec<Vec<f64>>, String> {
        let c = r.columns(names)?;
        let mut out = vec![vec![]; n];
        for (id, v) in &r.values {
            if let Some(i) = id.checked_sub(1).filter(|i| *i < n) {
                out[i] = c.iter().map(|&k| v[k]).collect();
            }
        }
        match out.iter().position(Vec::is_empty) {
            Some(i) => Err(format!("CalculiX's {} results leave out node {}", r.name, i + 1)),
            None => Ok(out),
        }
    };
    let displacement = per_node(disp, &["D1", "D2", "D3"])?.iter().map(|v| [v[0], v[1], v[2]]).collect();
    let stresses = per_node(stress, &["SXX", "SYY", "SZZ", "SXY", "SYZ", "SZX"])?;
    let von_mises = stresses.iter().map(|v| hex8::von_mises(&std::array::from_fn(|k| v[k]))).collect();
    Ok(Solution {
        displacement,
        stress: von_mises,
        iterations: 0,
        converged: true,
        reaction: [0.0; 3],
        notes: vec!["worked out by CalculiX (C3D8I bricks on the same cubes)".into()],
    })
}

/// A results file as read: its nodes and its blocks of results, in the file's order.
#[derive(Debug, Default)]
pub struct Frd {
    /// Node numbers and positions.
    pub nodes: Vec<(usize, [f64; 3])>,
    pub results: Vec<FrdResult>,
}

/// One block of results: its name (DISP, STRESS, ...), the names of the components it holds, and their values at each node.
#[derive(Debug)]
pub struct FrdResult {
    pub name: String,
    pub components: Vec<String>,
    pub values: Vec<(usize, Vec<f64>)>,
}

impl FrdResult {
    /// Where each of the named components is among a node's values.
    fn columns(&self, names: &[&str]) -> Result<Vec<usize>, String> {
        names
            .iter()
            .map(|n| self.components.iter().position(|c| c == n).ok_or_else(|| format!("CalculiX's {} results hold no {n}", self.name)))
            .collect()
    }
}

impl Frd {
    /// The last block of results of that name (the end of the last step).
    pub fn last(&self, name: &str) -> Option<&FrdResult> {
        self.results.iter().rev().find(|r| r.name == name)
    }
}

/// The lines of a results file, numbered for messages.
struct Lines<'a> {
    lines: Vec<&'a str>,
    at: usize,
}

impl<'a> Lines<'a> {
    fn bad(&self, what: &str) -> String {
        format!("CalculiX's results are not readable (line {}: {what})", self.at)
    }

    /// The next line of a block and its key (`-1`, `-2`, ...): the block must not end before its `-3`.
    fn next_in_block(&mut self) -> Result<(&'a str, &'a str), String> {
        let line = *self
            .lines
            .get(self.at)
            .ok_or_else(|| format!("CalculiX's results are not readable (the file ends inside a block, after line {})", self.at))?;
        self.at += 1;
        if !line.is_ascii() || line.len() < 3 {
            return Err(self.bad("not a line of a block"));
        }
        Ok((line, line[..3].trim()))
    }

    /// A line of numbers after its key: the node's number, `width` wide (blank on a line that goes on), then numbers twelve wide.
    fn numbers(&self, line: &str, width: usize) -> Result<(usize, Vec<f64>), String> {
        let id = line.get(3..3 + width).ok_or_else(|| self.bad("too short"))?.trim();
        let id = if id.is_empty() { 0 } else { id.parse().map_err(|_| self.bad("not a node number"))? };
        let values = line.as_bytes()[(3 + width).min(line.len())..]
            .chunks(12)
            .map(|c| std::str::from_utf8(c).unwrap_or("").trim())
            .filter(|c| !c.is_empty())
            .map(|c| c.parse::<f64>().map_err(|_| self.bad(&format!("{c:?} is not a number"))))
            .collect::<Result<_, _>>()?;
        Ok((id, values))
    }
}

/// How wide a block's node numbers are, from its first line's last word: 0 the short form (5), 1 the long one (10).
fn width(head: &str, lines: &Lines) -> Result<usize, String> {
    match head.split_whitespace().last() {
        Some("0") => Ok(5),
        Some("1") => Ok(10),
        Some("2") => Err(lines.bad("the results are binary; CalculiX writes them as text unless told otherwise")),
        _ => Err(lines.bad("a block's form is not given")),
    }
}

/// Reads a results file written as text.
pub fn read_frd(text: &str) -> Result<Frd, String> {
    let mut lines = Lines { lines: text.lines().collect(), at: 0 };
    let mut frd = Frd::default();
    while let Some(&head) = lines.lines.get(lines.at) {
        lines.at += 1;
        let key = head.trim_start();
        if key.starts_with("2C") {
            let w = width(head, &lines)?;
            loop {
                match lines.next_in_block()? {
                    (line, "-1") => {
                        let (id, p) = lines.numbers(line, w)?;
                        let [x, y, z] = p[..] else { return Err(lines.bad("a node has three coordinates")) };
                        frd.nodes.push((id, [x, y, z]));
                    }
                    (_, "-3") => break,
                    _ => return Err(lines.bad("not a node")),
                }
            }
        } else if key.starts_with("3C") {
            // the elements are the deck's own
            while lines.next_in_block()?.1 != "-3" {}
        } else if key.starts_with("100C") {
            let w = width(head, &lines)?;
            let mut block = FrdResult { name: String::new(), components: vec![], values: vec![] };
            loop {
                match lines.next_in_block()? {
                    (line, "-4") => block.name = line.split_whitespace().nth(1).unwrap_or("").to_string(),
                    (line, "-5") => {
                        // a component the reader works out from the others (its "exists" field 1) is not among the numbers
                        let words: Vec<&str> = line.split_whitespace().collect();
                        let worked_out = words.get(6).is_some_and(|w| w.starts_with('1'));
                        if !worked_out {
                            block.components.push(words.get(1).unwrap_or(&"").to_string());
                        }
                    }
                    (line, "-1") => block.values.push(lines.numbers(line, w)?),
                    (line, "-2") => {
                        let more = lines.numbers(line, w)?.1;
                        block.values.last_mut().ok_or_else(|| lines.bad("numbers before their node"))?.1.extend(more);
                    }
                    (_, "-3") => break,
                    _ => {}
                }
            }
            let k = block.components.len();
            if let Some((id, v)) = block.values.iter().find(|(_, v)| v.len() < k) {
                return Err(format!(
                    "CalculiX's results are not readable ({} of node {id} has {} of its {k} numbers)",
                    block.name,
                    v.len()
                ));
            }
            frd.results.push(block);
        }
    }
    Ok(frd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thermal::TemperatureField;
    use crate::voxel::tests::boxed;
    use crate::{Load, LoadCase, Material};

    /// A 40 x 10 x 10 mm steel bar in four 10 mm cubes, held at x = 0 (face 0): 100 N down on its free end (face 1), and its
    /// own weight.
    fn cantilever() -> (Part, Study) {
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.04, 0.01, 0.01]);
        let mut s = Study::new(Material::new("steel", 200.0, 0.3, 250.0, 7850.0));
        s.fixed = vec![0];
        s.divisions = 4;
        s.cases = vec![
            LoadCase {
                name: "Tip load".into(),
                loads: vec![Load { faces: vec![1], force: [0.0, 0.0, -100.0] }],
                gravity: None,
                temperature: None,
            },
            LoadCase { name: "Own weight".into(), loads: vec![], gravity: Some([0.0, 0.0, -9.81]), temperature: None },
        ];
        (Part { triangles, face_of }, s)
    }

    #[test]
    fn the_deck_of_a_small_cantilever_is_the_one_worked_out_by_hand() {
        // nodes numbered from 1 along x, then y, then z (5 x 2 x 2); each brick's corners in CalculiX's order (bottom face
        // anticlockwise, then the top); the held end's four nodes; the free end's four nodes each take a quarter of 100 N
        let expected = "\
** A Daedalus Stress Test study for CalculiX: units m, N, Pa, kg
** 4 cubes of 0.01 m as C3D8I bricks, 20 nodes, 2 load cases
*NODE, NSET=NALL
1, 0, 0, 0
2, 0.01, 0, 0
3, 0.02, 0, 0
4, 0.03, 0, 0
5, 0.04, 0, 0
6, 0, 0.01, 0
7, 0.01, 0.01, 0
8, 0.02, 0.01, 0
9, 0.03, 0.01, 0
10, 0.04, 0.01, 0
11, 0, 0, 0.01
12, 0.01, 0, 0.01
13, 0.02, 0, 0.01
14, 0.03, 0, 0.01
15, 0.04, 0, 0.01
16, 0, 0.01, 0.01
17, 0.01, 0.01, 0.01
18, 0.02, 0.01, 0.01
19, 0.03, 0.01, 0.01
20, 0.04, 0.01, 0.01
*ELEMENT, TYPE=C3D8I, ELSET=EALL
1, 1, 2, 7, 6, 11, 12, 17, 16
2, 2, 3, 8, 7, 12, 13, 18, 17
3, 3, 4, 9, 8, 13, 14, 19, 18
4, 4, 5, 10, 9, 14, 15, 20, 19
*NSET, NSET=SUPPORTS
1, 6, 11, 16
** steel
*MATERIAL, NAME=STEEL
*ELASTIC
2e11, 0.3
*DENSITY
7850
*SOLID SECTION, ELSET=EALL, MATERIAL=STEEL
*BOUNDARY
SUPPORTS, 1, 3
** Tip load
*STEP
*STATIC
*CLOAD
5, 3, -25
10, 3, -25
15, 3, -25
20, 3, -25
*NODE FILE
U
*EL FILE
S
*END STEP
** Own weight
*STEP
*STATIC
*CLOAD, OP=NEW
*DLOAD, OP=NEW
EALL, GRAV, 9.81, 0, 0, -1
*NODE FILE
U
*EL FILE
S
*END STEP
";
        let (part, study) = cantilever();
        assert_eq!(deck(&part, &study, &mut |_, _| {}).unwrap(), expected);
    }

    /// The deck from its node set SUPPORTS on (the nodes and bricks before it are the small cantilever's).
    fn from_supports(part: &Part, study: &Study) -> String {
        let deck = deck(part, study, &mut |_, _| {}).unwrap();
        deck[deck.find("*NSET, NSET=SUPPORTS").unwrap()..].to_string()
    }

    #[test]
    fn a_sliding_support_holds_only_the_direction_across_its_face_in_the_deck() {
        // the cantilever on sliding supports at its held end (x = 0), its side at y = 0 and its bottom (z = 0): node 1 is on all
        // three and held every way, the other nodes on those faces only across the faces they are on
        let (part, mut study) = cantilever();
        study.fixed.clear();
        study.sliding = vec![0, 2, 4];
        study.cases.truncate(1);
        let expected = "\
*NSET, NSET=SUPPORTS
1
** steel
*MATERIAL, NAME=STEEL
*ELASTIC
2e11, 0.3
*DENSITY
7850
*SOLID SECTION, ELSET=EALL, MATERIAL=STEEL
*BOUNDARY
SUPPORTS, 1, 3
2, 2, 2
2, 3, 3
3, 2, 2
3, 3, 3
4, 2, 2
4, 3, 3
5, 2, 2
5, 3, 3
6, 1, 1
6, 3, 3
7, 3, 3
8, 3, 3
9, 3, 3
10, 3, 3
11, 1, 1
11, 2, 2
12, 2, 2
13, 2, 2
14, 2, 2
15, 2, 2
16, 1, 1
** Tip load
*STEP
*STATIC
*CLOAD
5, 3, -25
10, 3, -25
15, 3, -25
20, 3, -25
*NODE FILE
U
*EL FILE
S
*END STEP
";
        assert_eq!(from_supports(&part, &study), expected);
        assert!(crate::run(&part, &study, &mut |_, _| {}).is_ok(), "our own run solves the same study");
    }

    #[test]
    fn a_deck_with_no_node_held_every_way_has_no_node_set_supports() {
        // an L of five cubes, the cantilever with a cube on its end at x = 0 (that cube's faces numbered 6 to 11), hanging by
        // its own weight from sliding supports that never meet at a corner: the free end (x = 40 mm, face 1) held along x, the
        // side at y = 0 (faces 2 and 8) along y, the top of the cube on it (z = 20 mm, face 11) along z. The cube's top four
        // nodes are 21 to 24; the grid's six nodes above the empty corner are in no cube, so not in the deck
        let (bar, study) = cantilever();
        let (mut triangles, mut face_of) = (bar.triangles, bar.face_of);
        let (more, faces) = boxed([0.0, 0.0, 0.01], [0.01, 0.01, 0.02]);
        triangles.extend(more);
        face_of.extend(faces.iter().map(|f| f + 6));
        let part = Part { triangles, face_of };
        let study = Study { fixed: vec![], sliding: vec![1, 2, 8, 11], cases: vec![study.cases[1].clone()], ..study };
        let expected = "\
** A Daedalus Stress Test study for CalculiX: units m, N, Pa, kg
** 5 cubes of 0.01 m as C3D8I bricks, 24 nodes, 1 load case
*NODE, NSET=NALL
1, 0, 0, 0
2, 0.01, 0, 0
3, 0.02, 0, 0
4, 0.03, 0, 0
5, 0.04, 0, 0
6, 0, 0.01, 0
7, 0.01, 0.01, 0
8, 0.02, 0.01, 0
9, 0.03, 0.01, 0
10, 0.04, 0.01, 0
11, 0, 0, 0.01
12, 0.01, 0, 0.01
13, 0.02, 0, 0.01
14, 0.03, 0, 0.01
15, 0.04, 0, 0.01
16, 0, 0.01, 0.01
17, 0.01, 0.01, 0.01
18, 0.02, 0.01, 0.01
19, 0.03, 0.01, 0.01
20, 0.04, 0.01, 0.01
21, 0, 0, 0.02
22, 0.01, 0, 0.02
23, 0, 0.01, 0.02
24, 0.01, 0.01, 0.02
*ELEMENT, TYPE=C3D8I, ELSET=EALL
1, 1, 2, 7, 6, 11, 12, 17, 16
2, 2, 3, 8, 7, 12, 13, 18, 17
3, 3, 4, 9, 8, 13, 14, 19, 18
4, 4, 5, 10, 9, 14, 15, 20, 19
5, 11, 12, 17, 16, 21, 22, 24, 23
** steel
*MATERIAL, NAME=STEEL
*ELASTIC
2e11, 0.3
*DENSITY
7850
*SOLID SECTION, ELSET=EALL, MATERIAL=STEEL
*BOUNDARY
1, 2, 2
2, 2, 2
3, 2, 2
4, 2, 2
5, 1, 1
5, 2, 2
10, 1, 1
11, 2, 2
12, 2, 2
13, 2, 2
14, 2, 2
15, 1, 1
15, 2, 2
20, 1, 1
21, 2, 2
21, 3, 3
22, 2, 2
22, 3, 3
23, 3, 3
24, 3, 3
** Own weight
*STEP
*STATIC
*DLOAD
EALL, GRAV, 9.81, 0, 0, -1
*NODE FILE
U
*EL FILE
S
*END STEP
";
        assert_eq!(deck(&part, &study, &mut |_, _| {}).unwrap(), expected);
        // our own run solves the same study: the top holds the L's weight
        let r = crate::run(&part, &study, &mut |_, _| {}).unwrap().remove(0);
        let weight = 7850.0 * 5e-6 * 9.81;
        assert!((r.reaction[2] - weight).abs() / weight < 0.01, "{:?}", r.reaction);
    }

    #[test]
    fn a_temperature_is_written_for_the_whole_part_or_for_each_node_in_the_deck() {
        // the cantilever (α = 12 µm/(m K), free of stress at 25 °C) at 70 °C, then at a heat study's temperatures falling from
        // 100 °C at the held end to 20 °C at the free end (on points at the nodes), then with its tip load and no temperature:
        // each step after the first goes back to 25 °C before its own temperature
        let (part, mut study) = cantilever();
        study.material = study.material.with_heat(50.0, 486.0, 12.0);
        study.reference_temperature = 25.0;
        let field = TemperatureField {
            origin: [0.0; 3],
            h: 0.01,
            n: [5, 2, 2],
            values: (0..20).map(|m| Some(100.0 - 20.0 * (m % 5) as f64)).collect(),
        };
        let tip = study.cases[0].clone();
        study.cases = vec![
            LoadCase { temperature: Some(Temperature::Uniform(70.0)), ..LoadCase::new("Heated") },
            LoadCase { temperature: Some(Temperature::Field(field)), ..LoadCase::new("Hot end") },
            tip,
        ];
        let expected = "\
*NSET, NSET=SUPPORTS
1, 6, 11, 16
** steel
*MATERIAL, NAME=STEEL
*ELASTIC
2e11, 0.3
*DENSITY
7850
*EXPANSION, ZERO=25
1.2e-5
*SOLID SECTION, ELSET=EALL, MATERIAL=STEEL
*BOUNDARY
SUPPORTS, 1, 3
*INITIAL CONDITIONS, TYPE=TEMPERATURE
NALL, 25
** Heated
*STEP
*STATIC
*TEMPERATURE
NALL, 70
*NODE FILE
U
*EL FILE
S
*END STEP
** Hot end
*STEP
*STATIC
*CLOAD, OP=NEW
*DLOAD, OP=NEW
*TEMPERATURE, OP=NEW
1, 100
2, 80
3, 60
4, 40
5, 20
6, 100
7, 80
8, 60
9, 40
10, 20
11, 100
12, 80
13, 60
14, 40
15, 20
16, 100
17, 80
18, 60
19, 40
20, 20
*NODE FILE
U
*EL FILE
S
*END STEP
** Tip load
*STEP
*STATIC
*CLOAD, OP=NEW
5, 3, -25
10, 3, -25
15, 3, -25
20, 3, -25
*DLOAD, OP=NEW
*TEMPERATURE, OP=NEW
*NODE FILE
U
*EL FILE
S
*END STEP
";
        assert_eq!(from_supports(&part, &study), expected);
        assert!(crate::run(&part, &study, &mut |_, _| {}).is_ok(), "our own run solves the same study");
    }

    #[test]
    fn a_deck_and_a_run_in_calculix_are_refused_for_what_our_own_run_refuses() {
        // one study refused at each step of our own run: its checks, the cubes, the supports, a piece left free, the loads, the
        // temperatures
        let (part, study) = cantilever();
        // two boxes as one part, the second one's faces numbered 6 to 11
        let two = |a: [[f64; 3]; 2], b: [[f64; 3]; 2]| {
            let (mut triangles, mut face_of) = boxed(a[0], a[1]);
            let (more, faces) = boxed(b[0], b[1]);
            triangles.extend(more);
            face_of.extend(faces.iter().map(|f| f + 6));
            Part { triangles, face_of }
        };
        let mut broken = Vec::new();
        let mut s = study.clone();
        s.fixed.clear();
        broken.push((part.clone(), s, "nothing holds the part"));
        // two sheets half a millimetre thick and 9 mm apart, in 10 mm cubes: the cubes' centres fall between them
        let sheets = two([[0.0; 3], [0.04, 0.01, 0.0005]], [[0.0, 0.0, 0.0095], [0.04, 0.01, 0.01]]);
        broken.push((sheets, Study { shells: false, ..study.clone() }, "too thin for this many cubes"));
        let mut s = study.clone();
        s.fixed = vec![9];
        broken.push((part.clone(), s, "supports are too small"));
        let apart = two([[0.0; 3], [0.04, 0.01, 0.01]], [[0.06, 0.0, 0.0], [0.1, 0.01, 0.01]]);
        broken.push((apart, Study { divisions: 10, ..study.clone() }, "a piece of the part is not held"));
        let mut s = study.clone();
        s.cases[0].loads[0].faces = vec![9];
        broken.push((part.clone(), s, "the faces of load 1 of Tip load are too small"));
        let mut s = study.clone();
        s.cases[0].loads[0].force[2] = f64::NAN;
        broken.push((part.clone(), s, "Tip load: every force and the gravity must be numbers"));
        // a temperature with a material that does not expand, and a heat study's temperatures for another shape
        let mut s = study.clone();
        s.cases[0].temperature = Some(Temperature::Uniform(70.0));
        broken.push((part.clone(), s, "thermal expansion above zero"));
        let mut s = Study { material: study.material.clone().with_heat(50.0, 486.0, 12.0), ..study.clone() };
        let elsewhere = TemperatureField { origin: [1.0; 3], h: 0.01, n: [2, 2, 2], values: vec![Some(70.0); 8] };
        s.cases[1].temperature = Some(Temperature::Field(elsewhere));
        broken.push((part.clone(), s, "Own weight: the temperatures do not cover the part"));
        // sliding supports on a face the part does not have, on a slanted face (the part turned 30° about z), and only on
        // faces it could slide along
        broken.push((part.clone(), Study { sliding: vec![42], ..study.clone() }, "face 42, which the part does not have"));
        let (c, sn) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let turned = Part {
            triangles: part.triangles.iter().map(|t| t.map(|p| [p[0] * c - p[1] * sn, p[0] * sn + p[1] * c, p[2]])).collect(),
            face_of: part.face_of.clone(),
        };
        broken.push((turned, Study { sliding: vec![2], ..study.clone() }, "square to the x, y or z axis"));
        broken.push((part.clone(), Study { fixed: vec![], sliding: vec![0, 1], ..study.clone() }, "slide freely"));
        // a ccx that is not there: a study refused before CalculiX is started never finds out
        let ccx = Path::new("daedalus-no-ccx-here");
        for (part, study, why) in broken {
            let ours = crate::run(&part, &study, &mut |_, _| {}).unwrap_err();
            assert!(ours.contains(why), "{ours}");
            assert_eq!(deck(&part, &study, &mut |_, _| {}).unwrap_err(), ours);
            assert_eq!(run(&part, &study, ccx, &Stop::default(), &mut |_, _| {}).unwrap_err(), ours);
        }
    }

    /// A small results file as the CalculiX GraphiX manual describes it: one brick of 10 mm, its nodes and the element (passed
    /// over) in the long form (ten-wide numbers), the displacements in the long form with negative numbers touching, the
    /// stresses in the short form (five-wide node numbers).
    const SMALL_FRD: &str = "    1C
    1UUSER
    2C                             8                                     1
 -1         1 0.00000E+00 0.00000E+00 0.00000E+00
 -1         2 1.00000E-02 0.00000E+00 0.00000E+00
 -1         3 1.00000E-02 1.00000E-02 0.00000E+00
 -1         4 0.00000E+00 1.00000E-02 0.00000E+00
 -1         5 0.00000E+00 0.00000E+00 1.00000E-02
 -1         6 1.00000E-02 0.00000E+00 1.00000E-02
 -1         7 1.00000E-02 1.00000E-02 1.00000E-02
 -1         8 0.00000E+00 1.00000E-02 1.00000E-02
 -3
    3C                             1                                     1
 -1         1    1    0    1
 -2         1         2         3         4         5         6         7         8
 -3
    1PSTEP                         1           1           1
  100CL  101 1.00000E+00           8                     0    1           1
 -4  DISP        4    1
 -5  D1          1    2    1    0
 -5  D2          1    2    2    0
 -5  D3          1    2    3    0
 -5  ALL         1    2    0    0    1ALL
 -1         1 0.00000E+00 0.00000E+00 0.00000E+00
 -1         2 1.00000E-06-2.00000E-07-3.25000E-05
 -1         3 1.00000E-06 2.00000E-07-3.25000E-05
 -1         4 0.00000E+00 0.00000E+00 0.00000E+00
 -1         5 0.00000E+00 0.00000E+00 0.00000E+00
 -1         6-1.00000E-06-2.00000E-07-3.25000E-05
 -1         7-1.00000E-06 2.00000E-07-3.25000E-05
 -1         8 0.00000E+00 0.00000E+00 0.00000E+00
 -3
    1PSTEP                         2           1           1
  100CL  101 1.00000E+00           8                     0    1           0
 -4  STRESS      6    1
 -5  SXX         1    4    1    1
 -5  SYY         1    4    2    2
 -5  SZZ         1    4    3    3
 -5  SXY         1    4    1    2
 -5  SYZ         1    4    2    3
 -5  SZX         1    4    3    1
 -1    1 1.00000E+08 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    2-5.00000E+07 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    3 0.00000E+00 0.00000E+00 0.00000E+00 1.00000E+07 0.00000E+00 0.00000E+00
 -1    4 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    5 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    6 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    7 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -1    8 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00 0.00000E+00
 -3
 9999
";

    #[test]
    fn a_small_results_file_is_read_by_its_columns() {
        let frd = read_frd(SMALL_FRD).unwrap();
        assert_eq!(frd.nodes.len(), 8);
        assert_eq!(frd.nodes[6], (7, [0.01, 0.01, 0.01]));
        assert_eq!(frd.results.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["DISP", "STRESS"]);
        let disp = frd.last("DISP").unwrap();
        assert_eq!(disp.components, ["D1", "D2", "D3"], "ALL is worked out from the others, not stored");
        assert_eq!(disp.values.len(), 8);
        assert_eq!(disp.values[1], (2, vec![1e-6, -2e-7, -3.25e-5]), "numbers that touch are read apart");
        assert_eq!(disp.values[5], (6, vec![-1e-6, -2e-7, -3.25e-5]), "a negative number right after the node number");
        let stress = frd.last("STRESS").unwrap();
        assert_eq!(stress.components, ["SXX", "SYY", "SZZ", "SXY", "SYZ", "SZX"]);
        assert_eq!(stress.values[1], (2, vec![-5e7, 0.0, 0.0, 0.0, 0.0, 0.0]), "five-wide node numbers");
        assert_eq!(stress.values[2].1[3], 1e7);
        assert!(frd.last("FORC").is_none());
    }

    #[test]
    fn a_results_file_that_is_cut_short_or_garbled_is_refused() {
        let cut = &SMALL_FRD[..SMALL_FRD.find(" -1         3 1.00000E-06").unwrap()];
        let e = read_frd(cut).unwrap_err();
        assert!(e.contains("ends inside a block, after line 25"), "a block without its end: {e}");
        let garbled = SMALL_FRD.replace("-3.25000E-05\n -1         3", "-3.2x000E-05\n -1         3");
        assert!(read_frd(&garbled).unwrap_err().contains("line 25"), "the line is named");
        let binary =
            SMALL_FRD.replace("                     0    1           1\n -4  DISP", "                     0    1           2\n -4  DISP");
        assert!(read_frd(&binary).unwrap_err().contains("binary"));
    }

    /// A folder of its own under the system's temporary folder for a test, emptied first.
    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("daedalus-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn runnable_file(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ccx_is_found_on_the_path_by_any_of_its_names() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("find-ccx");
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        assert_eq!(find_in(&path), None);
        // a file of that name that cannot be run is not it
        std::fs::write(a.join("ccx"), "").unwrap();
        std::fs::set_permissions(a.join("ccx"), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_in(&path), None);
        runnable_file(&b.join("CalculiX"), "");
        assert_eq!(find_in(&path), Some(b.join("CalculiX")));
        // a version's own name, the newest first, ahead of a folder later on the path
        runnable_file(&a.join("ccx_2.9"), "");
        runnable_file(&a.join("ccx_2.21"), "");
        assert_eq!(find_in(&path), Some(a.join("ccx_2.21")));
        runnable_file(&a.join("ccx"), "");
        assert_eq!(find_in(&path), Some(a.join("ccx")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A results file in the long form: nodes numbered 1.. at these places, with these displacements and stresses.
    #[cfg(unix)]
    fn results_file(nodes: &[[f64; 3]], disp: &[[f64; 3]], stress: &[[f64; 6]]) -> String {
        let line = |i: usize, v: &[f64]| format!(" -1{:>10}{}\n", i + 1, v.iter().map(|v| format!("{v:>12.5E}")).collect::<String>());
        let mut s = format!("    2C{:>24}{:>38}\n", nodes.len(), 1);
        for (i, p) in nodes.iter().enumerate() {
            s.push_str(&line(i, p));
        }
        let head = format!("  100CL  101 1.00000E+00{:>12}                     0    1           1\n", disp.len());
        s.push_str(&format!(" -3\n{head} -4  DISP        4    1\n"));
        for (k, c) in ["D1", "D2", "D3"].iter().enumerate() {
            s.push_str(&format!(" -5  {c:<8}    1    2    {}    0\n", k + 1));
        }
        for (i, d) in disp.iter().enumerate() {
            s.push_str(&line(i, d));
        }
        s.push_str(&format!(" -3\n{head} -4  STRESS      6    1\n"));
        for c in ["SXX", "SYY", "SZZ", "SXY", "SYZ", "SZX"] {
            s.push_str(&format!(" -5  {c:<8}    1    4    1    1\n"));
        }
        for (i, t) in stress.iter().enumerate() {
            s.push_str(&line(i, t));
        }
        s.push_str(" -3\n 9999\n");
        s
    }

    #[cfg(unix)]
    #[test]
    fn a_run_hands_each_case_to_ccx_and_reads_its_results_back_onto_the_cubes() {
        let dir = scratch("ccx-stand-in");
        // a stand-in for ccx: it notes the job it was given, keeps its deck, and answers with a results file made here: node
        // n (numbered along x, then y, then z, 10 mm apart) moved n µm down, its stress n MPa along x; and a node 21 of its own,
        // moved far
        let mut nodes: Vec<[f64; 3]> =
            (0..20).map(|m| [(m % 5) as f64 * 0.01, (m / 5 % 2) as f64 * 0.01, (m / 10) as f64 * 0.01]).collect();
        nodes.push([0.02, 0.005, 0.005]);
        let mut disp: Vec<[f64; 3]> = (1..=20).map(|n| [0.0, 0.0, -(n as f64) * 1e-6]).collect();
        disp.push([1.0, 1.0, 1.0]);
        let stress: Vec<[f64; 6]> = (1..=21).map(|n| [n as f64 * 1e6, 0.0, 0.0, 0.0, 0.0, 0.0]).collect();
        let answer = dir.join("answer.frd");
        std::fs::write(&answer, results_file(&nodes, &disp, &stress)).unwrap();
        let d = dir.display();
        let ccx = dir.join("ccx");
        runnable_file(&ccx, &format!("#!/bin/sh\necho \"$1 $2\" >> '{d}/jobs'\ncp \"$2.inp\" '{d}/'\ncp '{d}/answer.frd' \"$2.frd\"\n"));
        let (part, study) = cantilever();
        let mut seen = Vec::new();
        let reports = run(&part, &study, &ccx, &Stop::default(), &mut |f, what| seen.push((f, what.to_string()))).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("jobs")).unwrap(), "-i case1\n-i case2\n", "one job for each case");
        // each case's deck is the study's deck with that case alone
        for (k, case) in study.cases.iter().enumerate() {
            let alone = Study { cases: vec![case.clone()], ..study.clone() };
            let deck = deck(&part, &alone, &mut |_, _| {}).unwrap();
            assert_eq!(std::fs::read_to_string(dir.join(format!("case{}.inp", k + 1))).unwrap(), deck);
        }
        assert_eq!(reports.iter().map(|r| r.case.as_str()).collect::<Vec<_>>(), ["Tip load", "Own weight"]);
        let r = &reports[0];
        assert_eq!((r.cubes, r.divisions, r.shells, r.converged), (4, 4, false, true));
        // node 20 is the free end's top corner at the back
        assert!(
            (r.max_displacement - 20e-6).abs() < 1e-12 && (r.max_stress - 20e6).abs() < 1e-3,
            "{} {}",
            r.max_displacement,
            r.max_stress
        );
        assert_eq!(r.max_displacement_at, [0.04, 0.01, 0.01]);
        assert_eq!(r.max_stress_at, [0.04, 0.01, 0.01]);
        assert!((r.safety_factor - 250e6 / 20e6).abs() < 1e-9);
        // the free end's square shows its four nodes: 5, 10, 15 and 20 µm down
        let end = r.surface.iter().find(|q| q.face == Some(1)).unwrap();
        let mut down: Vec<f64> = end.displacement.iter().map(|d| (-d[2] * 1e6).round()).collect();
        down.sort_by(f64::total_cmp);
        assert_eq!(down, [5.0, 10.0, 15.0, 20.0]);
        // the supports hold what the case pushes with
        assert!((r.reaction[2] - 100.0).abs() < 1e-9 && r.reaction[0].abs() < 1e-9, "{:?}", r.reaction);
        let weight = 7850.0 * 4e-6 * 9.81;
        assert!((reports[1].reaction[2] - weight).abs() < 1e-9, "{:?}", reports[1].reaction);
        assert!(r.notes.iter().any(|n| n.contains("CalculiX")), "{:?}", r.notes);
        assert!(seen.iter().any(|(_, w)| w.starts_with("Own weight: CalculiX")) && seen.last().unwrap().0 == 1.0);

        // results that are not this deck's: a node somewhere else, a node left out of the displacements
        let mut moved = nodes.clone();
        moved[19][0] += 0.001;
        std::fs::write(&answer, results_file(&moved, &disp, &stress)).unwrap();
        let e = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap_err();
        assert!(e.starts_with("Tip load:") && e.contains("node 20") && e.contains("not where the deck has it"), "{e}");
        std::fs::write(&answer, results_file(&nodes, &disp[..19], &stress)).unwrap();
        let e = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap_err();
        assert!(e.contains("DISP results leave out node 20"), "{e}");

        // a ccx that stops with an error: its message is passed on
        runnable_file(&ccx, "#!/bin/sh\necho ' *ERROR reading *CLOAD: no such node'\nexit 201\n");
        let e = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap_err();
        assert!(e.contains("*ERROR reading *CLOAD: no such node"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_heated_study_on_sliding_supports_runs_in_ccx_as_any_other() {
        let dir = scratch("ccx-heated");
        // a stand-in for ccx that keeps its deck and answers as the one above: node n moved n µm down, its stress n MPa
        let nodes: Vec<[f64; 3]> = (0..20).map(|m| [(m % 5) as f64 * 0.01, (m / 5 % 2) as f64 * 0.01, (m / 10) as f64 * 0.01]).collect();
        let disp: Vec<[f64; 3]> = (1..=20).map(|n| [0.0, 0.0, -(n as f64) * 1e-6]).collect();
        let stress: Vec<[f64; 6]> = (1..=20).map(|n| [n as f64 * 1e6, 0.0, 0.0, 0.0, 0.0, 0.0]).collect();
        std::fs::write(dir.join("answer.frd"), results_file(&nodes, &disp, &stress)).unwrap();
        let d = dir.display();
        let ccx = dir.join("ccx");
        runnable_file(&ccx, &format!("#!/bin/sh\ncp \"$2.inp\" '{d}/'\ncp '{d}/answer.frd' \"$2.frd\"\n"));
        // the cantilever on sliding supports, its tip load at 70 °C, its own weight at the reference temperature
        let (part, mut study) = cantilever();
        study.material = study.material.with_heat(50.0, 486.0, 12.0);
        study.fixed.clear();
        study.sliding = vec![0, 2, 4];
        study.cases[0].temperature = Some(Temperature::Uniform(70.0));
        let reports = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap();
        // each case's deck is the study's deck with that case alone: the heated one with its temperature, the other without
        for (k, case) in study.cases.iter().enumerate() {
            let alone = Study { cases: vec![case.clone()], ..study.clone() };
            let deck = deck(&part, &alone, &mut |_, _| {}).unwrap();
            assert_eq!(std::fs::read_to_string(dir.join(format!("case{}.inp", k + 1))).unwrap(), deck);
            assert!(deck.contains("\n6, 1, 1\n6, 3, 3\n"), "held only across the sliding faces");
            assert_eq!(deck.contains("*TEMPERATURE\nNALL, 70\n"), k == 0, "{deck}");
        }
        // read back as any other: node 20 the furthest moved and the most stressed; the supports hold the tip load and the
        // weight, the temperature adds nothing to them
        let r = &reports[0];
        assert!(
            (r.max_displacement - 20e-6).abs() < 1e-12 && (r.max_stress - 20e6).abs() < 1e-3,
            "{} {}",
            r.max_displacement,
            r.max_stress
        );
        assert!((r.reaction[2] - 100.0).abs() < 1e-9 && r.reaction[0].abs() < 1e-9, "{:?}", r.reaction);
        let weight = 7850.0 * 4e-6 * 9.81;
        assert!((reports[1].reaction[2] - weight).abs() < 1e-9, "{:?}", reports[1].reaction);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Whether a process of that number is there (`kill -0` asks without sending anything).
    #[cfg(unix)]
    fn alive(pid: &str) -> bool {
        Command::new("sh").arg("-c").arg(format!("kill -0 {pid} 2>/dev/null")).status().unwrap().success()
    }

    #[cfg(unix)]
    #[test]
    fn a_run_asked_to_stop_ends_ccx_and_removes_its_files() {
        let dir = scratch("ccx-stopped");
        let d = dir.display();
        let ccx = dir.join("ccx");
        // a stand-in for ccx that says where it works and its process number, then works on for a minute
        runnable_file(
            &ccx,
            &format!("#!/bin/sh\npwd > '{d}/where'\necho $$ > '{d}/pid.part'\nmv '{d}/pid.part' '{d}/pid'\nexec sleep 60\n"),
        );
        let (part, study) = cantilever();
        let stop = Stop::default();
        std::thread::scope(|s| {
            let running = s.spawn(|| run(&part, &study, &ccx, &stop, &mut |_, _| {}));
            let t = std::time::Instant::now();
            while !dir.join("pid").exists() {
                assert!(t.elapsed().as_secs() < 30, "the stand-in started");
                std::thread::sleep(Duration::from_millis(5));
            }
            let pid = std::fs::read_to_string(dir.join("pid")).unwrap().trim().to_string();
            let folder = PathBuf::from(std::fs::read_to_string(dir.join("where")).unwrap().trim());
            assert!(folder.is_dir() && alive(&pid), "{folder:?} {pid}");
            assert!(stop.stop(), "its files are out while ccx works: the caller waits for the run");
            assert_eq!(running.join().unwrap().unwrap_err(), STOPPED);
            assert!(!folder.exists(), "the folder is removed");
            assert!(!alive(&pid), "ccx is not left running");
        });
        // asked before any of its files are out: the caller need not wait, and ccx is never started
        std::fs::remove_file(dir.join("pid")).unwrap();
        let stop = Stop::default();
        assert!(!stop.stop());
        assert_eq!(run(&part, &study, &ccx, &stop, &mut |_, _| {}).unwrap_err(), STOPPED);
        assert!(!dir.join("pid").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ccx_bends_a_cantilever_as_our_own_solver_and_the_beam_formula_do() {
        let Some(ccx) = find() else {
            // straight to the terminal: the test harness keeps back what a passing test prints with eprintln!
            use std::io::Write;
            let skipped = "calculix::tests::ccx_bends_a_cantilever_as_our_own_solver_and_the_beam_formula_do skipped: CalculiX (ccx) is not installed";
            let _ = writeln!(std::io::stderr(), "{skipped}");
            return;
        };
        // 100 x 10 x 10 mm, held at x = 0, 100 N down on the free end, in 2.5 mm cubes
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.01, 0.01]);
        let part = Part { triangles, face_of };
        let mut study = Study::new(Material::new("steel", 200.0, 0.3, 250.0, 7850.0));
        study.fixed = vec![0];
        study.divisions = 40;
        study.cases[0].loads = vec![Load { faces: vec![1], force: [0.0, 0.0, -100.0] }];
        let theirs = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap().remove(0);
        let ours = crate::run(&part, &study, &mut |_, _| {}).unwrap().remove(0);
        let (p, l, e, b) = (100.0, 0.1, 200e9, 0.01);
        let i = b * b * b * b / 12.0;
        let g = e / (2.0 * 1.3);
        let beam = p * l * l * l / (3.0 * e * i) + p * l / (5.0 / 6.0 * g * b * b);
        let tip = |r: &Report| r.max_displacement;
        assert!((tip(&theirs) - beam).abs() / beam < 0.05, "CalculiX {} mm, beam {} mm", tip(&theirs) * 1e3, beam * 1e3);
        assert!((tip(&theirs) - tip(&ours)).abs() / tip(&ours) < 0.05, "CalculiX {} mm, ours {} mm", tip(&theirs) * 1e3, tip(&ours) * 1e3);
    }

    #[test]
    fn ccx_squeezes_a_heated_bar_held_at_both_ends_by_e_alpha_dt() {
        let Some(ccx) = find() else {
            // straight to the terminal: the test harness keeps back what a passing test prints with eprintln!
            use std::io::Write;
            let skipped =
                "calculix::tests::ccx_squeezes_a_heated_bar_held_at_both_ends_by_e_alpha_dt skipped: CalculiX (ccx) is not installed";
            let _ = writeln!(std::io::stderr(), "{skipped}");
            return;
        };
        // the 100 x 10 x 10 mm steel bar (α = 12 µm/(m K)) 50 K above its reference temperature on sliding supports at both
        // ends, one side and the bottom: σ = -E α ΔT = -120 MPa along it everywhere (von Mises 120 MPa), and it spreads across
        // by (1 + ν) α ΔT, its far edge from the side and the bottom 1.3 * 600e-6 * √2 * 10 mm = 11 µm. CalculiX's stress is
        // the one the part carries, as ours: its strain less the thermal strain
        let (triangles, face_of) = boxed([0.0, 0.0, 0.0], [0.1, 0.01, 0.01]);
        let part = Part { triangles, face_of };
        let mut study = Study::new(Material::new("steel", 200.0, 0.3, 250.0, 7850.0).with_heat(50.0, 486.0, 12.0));
        study.sliding = vec![0, 1, 2, 4];
        study.divisions = 40;
        study.cases[0].temperature = Some(Temperature::Uniform(70.0));
        let theirs = run(&part, &study, &ccx, &Stop::default(), &mut |_, _| {}).unwrap().remove(0);
        let squeeze = 200e9 * 12e-6 * 50.0;
        for q in &theirs.surface {
            for s in q.stress {
                // the results file keeps six digits
                assert!((s - squeeze).abs() < 1e-4 * squeeze, "{} MPa", s / 1e6);
            }
        }
        let spread = 1.3 * 12e-6 * 50.0 * 2f64.sqrt() * 0.01;
        assert!((theirs.max_displacement - spread).abs() < 1e-4 * spread, "{} µm vs {} µm", theirs.max_displacement * 1e6, spread * 1e6);
    }
}
