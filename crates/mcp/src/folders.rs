//! The folders of this PC that agents may read from and write to. Only the user can add one, by writing it in
//! `agent-folders.txt`, in the folder of the VMs: one full path per line. There is no tool for it.

#[cfg(windows)]
use std::path::{Component, Prefix};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

const FILE: &str = "agent-folders.txt";

/// `root` is the folder of the VMs. Read every time, because the user can take a folder back.
fn authorized(root: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(root.join(FILE)).unwrap_or_default();
    let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines.map(Path::new).filter(|p| p.is_absolute()).filter_map(|p| p.canonicalize().ok()).filter(|p| p.is_dir()).collect()
}

/// `real` has no links or `..` left in it.
fn check(root: &Path, real: &Path) -> Result<()> {
    // The disks and settings of the VMs, and that list, stay out even if a folder above them was authorized.
    ensure!(!root.canonicalize().is_ok_and(|r| real.starts_with(r)), "the files of SharpnessVM itself cannot be used");
    if !authorized(root).iter().any(|a| real.starts_with(a)) {
        bail!(
            "the user has not authorized that folder. Ask the user: only they can do it, writing the full path of the folder in a line of {}",
            root.join(FILE).display()
        );
    }
    Ok(())
}

/// A path of a drive. Only looking at one of another computer would already tell that one who the user is.
#[cfg(windows)]
fn is_local(path: &Path) -> bool {
    path.is_absolute() && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
}

/// Linux has no paths of other computers: what is mounted, the user mounted.
#[cfg(not(windows))]
fn is_local(path: &Path) -> bool {
    path.is_absolute()
}

const EXAMPLE: &str = if cfg!(windows) { "C:\\Samples\\file.zip" } else { "/home/user/samples/file.zip" };

/// The real path of an existing file, if agents may read it.
pub fn to_read(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(is_local(path), "it has to be a full path of this PC, such as {EXAMPLE}");
    // A folder that is not authorized does not even tell what it has.
    let folder = path.parent().context("it has to be a file")?.canonicalize();
    check(root, &folder.with_context(|| format!("there is no folder for {}", path.display()))?)?;
    let real = path.canonicalize().with_context(|| format!("there is no file {}", path.display()))?;
    check(root, &real)?;
    ensure!(real.is_file(), "{} is not a file", path.display());
    Ok(real)
}

/// The real path for a new file, if agents may write it there.
pub fn to_write(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(is_local(path), "it has to be a full path of this PC, such as {EXAMPLE}");
    let name = path.file_name().and_then(|n| n.to_str()).context("it has to be a file")?;
    library::validate_name(name).context("that name is not good for a file")?;
    let folder = path.parent().context("it has to be a file")?.canonicalize().with_context(|| format!("there is no folder for {}", path.display()))?;
    check(root, &folder)?;
    let real = folder.join(name);
    ensure!(!real.exists(), "{} exists already, and nothing is overwritten", path.display());
    Ok(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_inside_what_the_user_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = |n: &str| {
            let d = tmp.path().join(n);
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        let (root, ok, sub, other) = (dir("vms"), dir("ok"), dir("ok/sub"), dir("ok-not"));
        for d in [&root, &ok, &sub, &other] {
            std::fs::write(d.join("f.bin"), "x").unwrap();
        }
        assert!(to_read(&root, &ok.join("f.bin")).unwrap_err().to_string().contains("not authorized"), "nothing is by default");
        std::fs::write(root.join(FILE), format!("\u{feff}# mine\r\n{}\r\nrelative\\folder\r\n", ok.display())).unwrap();
        for good in [ok.join("f.bin"), sub.join("f.bin"), sub.join("..").join("f.bin")] {
            assert!(to_read(&root, &good).is_ok(), "{good:?}");
        }
        for bad in [other.join("f.bin"), ok.join("..").join("ok-not").join("f.bin"), other.join("none"), "f.bin".into(), r"\\127.0.0.1\c$\f.bin".into(), sub.clone(), ok.join("none")] {
            assert!(to_read(&root, &bad).is_err(), "{bad:?}");
        }
        assert!(!to_read(&root, &other.join("none")).unwrap_err().to_string().contains("no file"), "it must not tell what is there");
        assert!(to_write(&root, &sub.join("new.zip")).is_ok());
        for bad in [ok.join("f.bin"), r"\\127.0.0.1\c$\f.zip".into(), other.join("new.zip"), ok.join("a.txt:stream"), ok.join("CON.zip"), ok.join("none").join("a.zip")] {
            assert!(to_write(&root, &bad).is_err(), "{bad:?}");
        }
        // Not even if the user authorized what is above.
        std::fs::write(root.join(FILE), tmp.path().to_str().unwrap()).unwrap();
        assert!(to_read(&root, &other.join("f.bin")).is_ok());
        assert!(to_read(&root, &root.join("f.bin")).is_err() && to_write(&root, &root.join("new.zip")).is_err());
    }
}
