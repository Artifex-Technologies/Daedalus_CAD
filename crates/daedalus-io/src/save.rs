//! Writes a file so that the one saved before is never lost: the new content goes into a file beside it, is flushed to the disk,
//! and only then takes its place.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Writes `bytes` to `path`. A file that is there already is replaced only once the new one is whole and on the disk: a full
/// disk, a crash or a power cut leaves the old one or the new one, never a part. The new one keeps the old one's permissions,
/// owner and tags; a link stays a link, and the file it names is replaced. The file itself is written, as a plain write does it,
/// where the folder takes no new file or lets none be replaced, where the new one cannot be made like the old one, and where
/// `path` is no ordinary file. One that may not be written is refused.
pub fn write_file(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let bytes = bytes.as_ref();
    let target = match fs::canonicalize(path) {
        Ok(p) => p,
        // a link to a file that is not there yet: a plain write makes that file
        Err(_) if path.is_symlink() => return fs::write(path, bytes),
        Err(_) => path.to_path_buf(),
    };
    let old = fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|m| !m.is_file()) {
        return fs::write(&target, bytes);
    }
    // a file that may not be written (made read-only) is not replaced either
    if old.is_some() {
        OpenOptions::new().write(true).open(&target)?;
    }
    let (tmp, mut file) = match beside(&target, old.as_ref()) {
        Ok(made) => made,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => return fs::write(&target, bytes),
        Err(e) => return Err(e),
    };
    let made = match file.write_all(bytes) {
        Ok(()) if old.as_ref().is_some_and(|o| alike(&target, o, &tmp, &file).is_err()) => {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return fs::write(&target, bytes);
        }
        Ok(()) => file.sync_all(),
        Err(e) => Err(e),
    };
    // (closed first: Windows renames no open file)
    drop(file);
    if let Err(e) = made.and_then(|()| fs::rename(&tmp, &target)) {
        let _ = fs::remove_file(&tmp);
        // on Windows, one that another program has open (ERROR_SHARING_VIOLATION)
        let open_elsewhere = cfg!(windows) && e.raw_os_error() == Some(32);
        return match e.kind() {
            // a folder or a disk that lets no file be replaced
            ErrorKind::PermissionDenied | ErrorKind::Unsupported | ErrorKind::ResourceBusy | ErrorKind::CrossesDevices => {
                fs::write(&target, bytes)
            }
            _ if open_elsewhere => fs::write(&target, bytes),
            _ => Err(e),
        };
    }
    // the rename itself on the disk; the file is whole either way
    #[cfg(unix)]
    if let Some(dir) = target.parent() {
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// A new file in the folder of `target`, which nobody but us has open: readable by no more people than the one it is to replace.
/// (Its name is short whatever the file's is: a name may be as long as the disk allows.)
fn beside(target: &Path, old: Option<&Metadata>) -> io::Result<(PathBuf, File)> {
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(m) = old {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        open.mode(m.mode() & 0o777);
    }
    #[cfg(not(unix))]
    let _ = old;
    let mut n = 0;
    loop {
        let tmp = dir.join(format!(".daedalus-{}-{n}.part", std::process::id()));
        match open.open(&tmp) {
            // one left by an earlier run that was cut short, or another thread's
            Err(e) if e.kind() == ErrorKind::AlreadyExists && n < 100 => n += 1,
            r => return r.map(|f| (tmp, f)),
        }
    }
}

/// Gives the new file what the old one has: owner, permissions and, on Linux, its attributes (its tags among them).
fn alike(old_path: &Path, old: &Metadata, new_path: &Path, new: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{fchown, MetadataExt};
        let now = new.metadata()?;
        if (now.uid(), now.gid()) != (old.uid(), old.gid()) {
            fchown(new, Some(old.uid()), Some(old.gid()))?;
        }
    }
    // (a disk without permissions of its own, as a USB stick's, may refuse them; it gave the new file the old one's)
    let _ = new.set_permissions(old.permissions());
    #[cfg(target_os = "linux")]
    attributes(old_path, new_path)?;
    #[cfg(not(target_os = "linux"))]
    let _ = (old_path, new_path);
    Ok(())
}

/// Every `user.` attribute of `from`, and its list of who else may read it (`setfacl`), set on `to`; nothing to do where the
/// disk has none. (The system's own, `security.` and the others, no ordinary program may set.)
#[cfg(target_os = "linux")]
fn attributes(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{getxattr, listxattr, setxattr, XattrFlags};
    use rustix::io::Errno;
    // the most the kernel gives for a file's list of names, and for one value (XATTR_LIST_MAX, XATTR_SIZE_MAX)
    let (mut names, mut value) = (vec![0u8; 65536], vec![0u8; 65536]);
    let n = match listxattr(from, &mut names[..]) {
        Ok(n) => n,
        Err(Errno::NOTSUP | Errno::NOSYS) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for name in names[..n].split(|b| *b == 0).filter(|n| n.starts_with(b"user.") || *n == b"system.posix_acl_access") {
        let len = getxattr(from, name, &mut value[..])?;
        setxattr(to, name, &value[..len], XattrFlags::empty())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::write_file;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// A folder of the test's own, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let d = std::env::temp_dir().join(format!("daedalus-save-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Scratch(d)
        }

        fn file(&self, name: &str, text: &str) -> PathBuf {
            let p = self.0.join(name);
            fs::write(&p, text).unwrap();
            p
        }

        fn names(&self) -> Vec<String> {
            let mut n: Vec<String> =
                fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            n.sort();
            n
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_is_written_and_nothing_is_left_beside_it() {
        let d = Scratch::new("plain");
        let p = d.0.join("model.ddls");
        write_file(&p, "one").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "one");
        write_file(&p, b"two").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "two");
        // a name as long as the disk allows, and one with no folder said
        let long = d.0.join("m".repeat(250) + ".ddls");
        write_file(&long, "long").unwrap();
        assert_eq!(fs::read_to_string(&long).unwrap(), "long");
        assert_eq!(d.names().len(), 2, "{:?}", d.names());
        assert!(write_file(&d.0.join("no such folder/model.ddls"), "x").is_err());
        assert!(write_file(&d.0, "x").is_err(), "a folder is no file");
    }

    /// The old file's own data is never cut: another name of it still holds all of it.
    #[test]
    fn the_file_saved_before_is_replaced_not_emptied() {
        let d = Scratch::new("replaced");
        let p = d.file("model.ddls", "the old model");
        let other = d.0.join("other");
        fs::hard_link(&p, &other).unwrap();
        write_file(&p, "the new model").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "the new model");
        assert_eq!(fs::read_to_string(&other).unwrap(), "the old model");
    }

    /// A disk that fills up half way (here a limit on how large a file this program may write): the old file is whole, nothing
    /// is left beside it, and the save says that it failed. The limit is a process's, so the test runs itself again under it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_save_that_fails_half_way_leaves_the_old_file() {
        if let Some(p) = std::env::var_os("DAEDALUS_SAVE_TEST") {
            return write_file(Path::new(&p), vec![b'x'; 100_000]).unwrap();
        }
        let d = Scratch::new("full");
        let p = d.file("model.ddls", "the old model");
        let run = |path: &Path| {
            let limited = "trap '' XFSZ; ulimit -f 8; exec \"$0\" --exact save::tests::a_save_that_fails_half_way_leaves_the_old_file";
            let me = std::env::current_exe().unwrap();
            std::process::Command::new("bash").arg("-c").arg(limited).arg(me).env("DAEDALUS_SAVE_TEST", path).output().unwrap()
        };
        let out = run(&p);
        let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert!(!out.status.success() && said.contains("FileTooLarge"), "{said}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "the old model");
        assert_eq!(d.names(), ["model.ddls"]);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_and_links_stay() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new("links");
        let p = d.file("model.ddls", "old");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.0.join("link.ddls");
        std::os::unix::fs::symlink("model.ddls", &link).unwrap();
        write_file(&link, "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        // a link to a file that is not there yet makes that file
        let ahead = d.0.join("ahead.ddls");
        std::os::unix::fs::symlink("later.ddls", &ahead).unwrap();
        write_file(&ahead, "made").unwrap();
        assert!(ahead.is_symlink());
        assert_eq!(fs::read_to_string(d.0.join("later.ddls")).unwrap(), "made");
        // a new file is as readable as any other program's
        write_file(&d.0.join("a"), "").unwrap();
        fs::File::create(d.0.join("b")).unwrap();
        let mode = |n: &str| fs::metadata(d.0.join(n)).unwrap().permissions().mode();
        assert_eq!(mode("a"), mode("b"));
    }

    /// A folder that takes no new file: the file itself is written, as before.
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_folder_that_takes_no_new_one_is_still_saved() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new("closed");
        let p = d.file("model.ddls", "old");
        fs::set_permissions(&d.0, fs::Permissions::from_mode(0o555)).unwrap();
        write_file(&p, "new").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(d.names(), ["model.ddls"]);
    }

    /// A model made read-only is not written over, though its folder would let it be replaced.
    #[test]
    fn a_file_that_may_not_be_written_is_left_alone() {
        let d = Scratch::new("read-only");
        let p = d.file("model.ddls", "old");
        let mut perms = fs::metadata(&p).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&p, perms.clone()).unwrap();
        // (root may write it all the same)
        if fs::OpenOptions::new().write(true).open(&p).is_err() {
            assert_eq!(write_file(&p, "new").unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!((fs::read_to_string(&p).unwrap().as_str(), d.names()), ("old", vec!["model.ddls".to_string()]));
        }
        // (Windows removes no read-only file)
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&p, perms).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_keeps_its_tags_and_who_may_read_it() {
        use rustix::fs::{getxattr, setxattr, XattrFlags};
        let d = Scratch::new("tags");
        let p = d.file("model.ddls", "old");
        // a disk without attributes has no tags to keep
        if setxattr(&p, "user.xdg.tags", b"blue,house", XattrFlags::empty()).is_err() {
            return;
        }
        // one more account may read it: version 2, then tag, permissions and id of the owner, that account, the group, the mask
        // and the others (the kernel's posix_acl_xattr.h)
        let who = [(1u16, 6u16, u32::MAX), (2, 4, 12345), (4, 4, u32::MAX), (16, 4, u32::MAX), (32, 0, u32::MAX)];
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, may, id) in who {
            acl.extend(tag.to_le_bytes().into_iter().chain(may.to_le_bytes()).chain(id.to_le_bytes()));
        }
        let listed = setxattr(&p, "system.posix_acl_access", &acl, XattrFlags::empty()).is_ok();
        write_file(&p, "new").unwrap();
        let mut b = [0u8; 64];
        let n = getxattr(&p, "user.xdg.tags", &mut b[..]).unwrap();
        assert_eq!((&b[..n], fs::read_to_string(&p).unwrap().as_str()), (&b"blue,house"[..], "new"));
        if listed {
            let n = getxattr(&p, "system.posix_acl_access", &mut b[..]).unwrap();
            assert_eq!(b[..n], acl);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_program_has_open_is_still_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = Scratch::new("open");
        let p = d.0.join("part.step");
        write_file(&p, "one").unwrap();
        // as many programs open one: others may read and write it, but not replace it (FILE_SHARE_READ, FILE_SHARE_WRITE)
        let reader = fs::OpenOptions::new().read(true).share_mode(3).open(&p).unwrap();
        write_file(&p, "two").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "two");
        drop(reader);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1, "nothing is left beside it");
    }
}
