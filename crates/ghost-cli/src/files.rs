//! Descriptor-relative I/O. A path checked by policy is still untrusted at use time.
use anyhow::{ensure, Context, Result};
use rustix::{
    fs::{mkdirat, openat, renameat, unlinkat, AtFlags, Mode, OFlags},
    io::Errno,
};
use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

// Read, verify and decode a single buffer. Never re-open the plan after review.
pub(super) fn reviewed_plan(path: &Path, expected: Option<&str>) -> Result<String> {
    use sha2::{Digest, Sha256};
    let descriptor = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let file = File::from(descriptor);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "expected a single-link regular plan file"
    );
    let mut data = String::new();
    file.take(1_048_577).read_to_string(&mut data)?;
    ensure!(data.len() <= 1_048_576, "plan too large");
    if let Some(digest) = expected {
        let actual = format!("{:x}", Sha256::digest(data.as_bytes()));
        ensure!(
            actual.eq_ignore_ascii_case(digest),
            "plan SHA-256 mismatch, review again"
        );
    }
    Ok(data)
}

pub(super) struct Target {
    parent: File,
    leaf: OsString,
}
impl Target {
    pub(super) fn bind(root: &Path, path: &Path, create: bool) -> Result<Self> {
        let full = ghost_core::resolve(root, path)?;
        let mut parent = File::open("/")?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        for c in full.parent().context("missing parent")?.components() {
            let Component::Normal(name) = c else { continue };
            let next = match openat(&parent, name, flags, Mode::empty()) {
                Err(Errno::NOENT) if create => {
                    mkdirat(&parent, name, Mode::RWXU)?;
                    openat(&parent, name, flags, Mode::empty())?
                }
                other => other?,
            };
            parent = File::from(next);
        }
        Ok(Self {
            parent,
            leaf: full.file_name().context("missing file")?.into(),
        })
    }
    fn open(&self) -> Result<Option<File>> {
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match openat(&self.parent, &self.leaf, flags, Mode::empty()) {
            Err(Errno::NOENT) => Ok(None),
            other => {
                let f = File::from(other?);
                let m = f.metadata()?;
                ensure!(m.is_file() && m.nlink() == 1, "unsafe file target");
                Ok(Some(f))
            }
        }
    }
    pub(super) fn read(&self) -> Result<String> {
        let mut text = String::new();
        self.open()?
            .context("missing file")?
            .take(1_048_577)
            .read_to_string(&mut text)?;
        ensure!(text.len() <= 1_048_576, "read limit 1 MiB");
        Ok(text)
    }
    pub(super) fn delete(&self) -> Result<()> {
        self.open()?.context("missing file")?;
        unlinkat(&self.parent, &self.leaf, AtFlags::empty())?;
        Ok(())
    }
    pub(super) fn write(&self, content: &str, replace: bool) -> Result<()> {
        let existing = self.open()?;
        ensure!(
            replace || existing.is_none(),
            "new destination already exists"
        );
        let tmp = format!(".ghost-write-{}-{}", std::process::id(), ghost_core::now()?);
        ensure!(self.leaf != tmp.as_str(), "invalid target name");
        let mut file = File::from(openat(
            &self.parent,
            tmp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| -> Result<()> {
            file.write_all(content.as_bytes())?;
            if let Some(f) = existing {
                rustix::fs::fchmod(
                    &file,
                    Mode::from_bits_truncate((f.metadata()?.mode() & 0o777) as _),
                )?;
            }
            file.sync_all()?;
            if replace {
                renameat(&self.parent, tmp.as_str(), &self.parent, &self.leaf)?;
            } else {
                // A writer may have created the destination while we synced the temp file.
                rustix::fs::renameat_with(
                    &self.parent,
                    tmp.as_str(),
                    &self.parent,
                    &self.leaf,
                    rustix::fs::RenameFlags::NOREPLACE,
                )?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(&self.parent, tmp.as_str(), AtFlags::empty());
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    #[test]
    fn guarded_create_preserves_a_late_arrival() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let target = Target::bind(&root, Path::new("late"), true)?;
        fs::write(root.join("late"), "user edit")?;
        assert!(target.write("agent edit", false).is_err());
        assert_eq!(target.read()?, "user edit");
        target.write("reviewed", true)?;
        assert_eq!(target.read()?, "reviewed");
        Ok(())
    }
    #[test]
    fn parent_swap_cannot_redirect_write() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let outside = tempfile::tempdir()?;
        let target = Target::bind(&root, Path::new("inside/file"), true)?;
        fs::rename(root.join("inside"), root.join("original"))?;
        symlink(outside.path(), root.join("inside"))?;
        target.write("local", false)?;
        assert!(!outside.path().join("file").exists());
        assert_eq!(target.read()?, "local");
        assert!(Target::bind(&root, Path::new("inside/file"), true).is_err());
        Ok(())
    }
}
