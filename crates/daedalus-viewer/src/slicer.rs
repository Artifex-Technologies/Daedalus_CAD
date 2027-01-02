//! OrcaSlicer, when it is installed: the 3D Print panel's "Open in OrcaSlicer" hands it the model as a 3MF file. It is found
//! as a program in PATH (`orca-slicer`, or `OrcaSlicer`) or as its Flatpak (`io.github.softfever.OrcaSlicer`); when it is
//! not there the button is not shown. OrcaSlicer (AGPL-3.0) is only ever run as a program of its own: none of its code is in
//! Daedalus.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// OrcaSlicer's Flatpak.
const FLATPAK_ID: &str = "io.github.softfever.OrcaSlicer";

/// How OrcaSlicer is installed: its program, or its Flatpak (with the `flatpak` program that runs it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slicer {
    Program(PathBuf),
    Flatpak(PathBuf),
}

/// OrcaSlicer, if it is installed here.
pub fn find() -> Option<Slicer> {
    find_in(std::env::var_os("PATH").as_deref(), |flatpak| {
        Command::new(flatpak)
            .args(["info", FLATPAK_ID])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// OrcaSlicer in the folders of `path` (a PATH value), or as a Flatpak when `has_flatpak` says the `flatpak` program found
/// there has it.
fn find_in(path: Option<&OsStr>, has_flatpak: impl FnOnce(&Path) -> bool) -> Option<Slicer> {
    let dirs: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    let program = |name: &str| dirs.iter().map(|d| d.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))).find(|p| runnable(p));
    if let Some(p) = program("orca-slicer").or_else(|| program("OrcaSlicer")) {
        return Some(Slicer::Program(p));
    }
    let flatpak = program("flatpak")?;
    has_flatpak(&flatpak).then_some(Slicer::Flatpak(flatpak))
}

/// Whether `p` is a file that can be run.
fn runnable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Where the 3MF handed to OrcaSlicer is written: Daedalus's own cache folder (`~/.cache/daedalus/print`).
pub fn folder() -> PathBuf {
    folder_in(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME"))
}

/// [`folder`] with XDG_CACHE_HOME and HOME as `cache` and `home`: one that is not a full path is passed over (as the XDG
/// rules say), so the file never lands in whatever folder Daedalus was started from.
fn folder_in(cache: Option<OsString>, home: Option<OsString>) -> PathBuf {
    let full = |v: Option<OsString>| v.map(PathBuf::from).filter(|p| p.is_absolute());
    full(cache).or_else(|| full(home).map(|h| h.join(".cache"))).unwrap_or_else(std::env::temp_dir).join("daedalus").join("print")
}

impl Slicer {
    /// The command that opens `file` in it. The Flatpak is given the file through the desktop's document portal
    /// (`--file-forwarding`), as its sandbox cannot read it otherwise.
    fn command(&self, file: &Path) -> Command {
        match self {
            Slicer::Program(p) => {
                let mut c = Command::new(p);
                c.arg(file);
                c
            }
            Slicer::Flatpak(flatpak) => {
                let mut c = Command::new(flatpak);
                c.args(["run", "--file-forwarding", FLATPAK_ID, "@@"]).arg(file).arg("@@");
                c
            }
        }
    }

    /// Opens `file` in it, a program of its own that goes on after Daedalus closes.
    pub fn open(&self, file: &Path) -> Result<(), String> {
        let mut child = self
            .command(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("it didn't start ({})", daedalus_io::io_reason(&e)))?;
        // waited for on a thread of its own, so it leaves nothing behind when it ends
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file named `name` in `dir`; runnable or not.
    fn put(dir: &Path, name: &str, run: bool) -> PathBuf {
        let p = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&p, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(if run { 0o755 } else { 0o644 })).unwrap();
        }
        #[cfg(not(unix))]
        let _ = run;
        p
    }

    #[test]
    fn orcaslicer_is_found_in_path_or_as_its_flatpak_and_not_otherwise() {
        let root = std::env::temp_dir().join(format!("daedalus-slicer-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        let never = |_: &Path| -> bool { panic!("the Flatpak is not asked about") };
        // nothing installed: no flatpak program to ask either
        assert_eq!(find_in(Some(&path), never), None);
        assert_eq!(find_in(None, never), None);
        // a flatpak program: asked whether it has OrcaSlicer
        let flatpak = put(&a, "flatpak", true);
        assert_eq!(find_in(Some(&path), |_| false), None);
        assert_eq!(find_in(Some(&path), |f| f == flatpak), Some(Slicer::Flatpak(flatpak.clone())));
        // its own program comes first, under either name
        let upper = put(&b, "OrcaSlicer", true);
        assert_eq!(find_in(Some(&path), never), Some(Slicer::Program(upper)));
        let lower = put(&b, "orca-slicer", true);
        assert_eq!(find_in(Some(&path), never), Some(Slicer::Program(lower.clone())));
        // a file of that name that cannot be run is not it
        #[cfg(unix)]
        {
            put(&b, "orca-slicer", false);
            put(&b, "OrcaSlicer", false);
            assert_eq!(find_in(Some(&path), |_| true), Some(Slicer::Flatpak(flatpak)));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_file_goes_into_the_cache_folder_given_as_a_full_path_only() {
        let base = std::env::temp_dir();
        let (cache, home) = (base.join("cache"), base.join("home"));
        let print = |p: &Path| p.join("daedalus").join("print");
        assert_eq!(folder_in(Some(cache.clone().into()), Some(home.clone().into())), print(&cache));
        // an empty or a relative cache folder is passed over for the home folder's
        for odd in ["", "cache"] {
            assert_eq!(folder_in(Some(odd.into()), Some(home.clone().into())), print(&home.join(".cache")), "{odd:?}");
        }
        assert_eq!(folder_in(None, Some(home.clone().into())), print(&home.join(".cache")));
        // and with no home either, the system's temporary folder
        assert_eq!(folder_in(None, Some("".into())), print(&base));
        assert_eq!(folder_in(None, None), print(&base));
    }

    #[test]
    fn the_file_is_handed_to_the_program_or_through_the_flatpak_s_portal() {
        let file = Path::new("/models/part.3mf");
        let c = Slicer::Program(PathBuf::from("/opt/orca/orca-slicer")).command(file);
        assert_eq!(c.get_program(), "/opt/orca/orca-slicer");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["/models/part.3mf"]);
        let c = Slicer::Flatpak(PathBuf::from("/usr/bin/flatpak")).command(file);
        assert_eq!(c.get_program(), "/usr/bin/flatpak");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["run", "--file-forwarding", FLATPAK_ID, "@@", "/models/part.3mf", "@@"]);
    }
}
