//! Guarded operations on local Windows files. Pin parents against rename while
//! validating every component. Concurrency with external writers is unsupported.
use anyhow::{ensure, Context, Result};
use ghost_core::windows::{check_file, move_exclusive, wide};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, ReplaceFileW, SetFileInformationByHandle, DELETE,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

fn local(path: &Path) -> Result<()> {
    ensure!(
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_))),
        "local drive required"
    );
    Ok(())
}

fn pin(dir: &Path) -> Result<File> {
    let handle = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let meta = handle.metadata()?;
    ensure!(
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "unsafe directory"
    );
    Ok(handle)
}

fn open(path: &Path, delete: bool) -> Result<File> {
    let file = File::options()
        .access_mode(FILE_GENERIC_READ | if delete { DELETE } else { 0 })
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "unsafe file"
    );
    check_file(&file)?;
    Ok(file)
}

fn read(file: File) -> Result<String> {
    let mut text = String::new();
    file.take(1_048_577).read_to_string(&mut text)?;
    ensure!(text.len() <= 1_048_576, "read limit 1 MiB");
    Ok(text)
}

pub(super) struct Target {
    path: PathBuf,
    _parents: Vec<File>,
}
impl Target {
    pub(super) fn bind(root: &Path, path: &Path, create: bool) -> Result<Self> {
        local(root)?;
        let full = ghost_core::resolve(root, path)?;
        let mut parents = vec![pin(root)?];
        let mut dir = root.to_owned();
        for c in path.parent().context("missing parent")?.components() {
            if c == Component::CurDir {
                continue;
            }
            ensure!(matches!(c, Component::Normal(_)), "invalid directory");
            dir.push(c);
            if create {
                ghost_core::directory(&dir, true)?;
            }
            parents.push(pin(&dir)?);
        }
        Ok(Self {
            path: full,
            _parents: parents,
        })
    }

    pub(super) fn read(&self) -> Result<String> {
        read(open(&self.path, false)?)
    }

    pub(super) fn delete(&self) -> Result<()> {
        let file = open(&self.path, true)?;
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the target handle and the fixed-size input live through this call.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }

    pub(super) fn write(&self, content: &str, replace: bool) -> Result<()> {
        let dir = self.path.parent().context("missing parent")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(content.as_bytes())?;
        tmp.as_file().sync_all()?;
        let tmp = tmp.into_temp_path();
        if replace && self.path.try_exists()? {
            // Preserve the destination ACL. Refuse read-only, linked or streamed targets.
            let existing = open(&self.path, false)?;
            ensure!(
                !existing.metadata()?.permissions().readonly(),
                "read-only target"
            );
            let target = wide(&self.path)?;
            let source = wide(&tmp)?;
            drop(existing);
            // SAFETY: both names are terminated. No backup or optional parameters.
            if unsafe {
                ReplaceFileW(
                    target.as_ptr(),
                    source.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        } else {
            move_exclusive(&tmp, &self.path)?;
        }
        Ok(())
    }
}

pub(super) fn reviewed_plan(path: &Path, expected: Option<&str>) -> Result<String> {
    use sha2::{Digest, Sha256};
    let full = std::path::absolute(path)?;
    local(&full)?;
    let name = full.file_name().context("invalid plan name")?;
    let dir = full
        .parent()
        .context("missing plan directory")?
        .canonicalize()?;
    let data = Target::bind(&dir, Path::new(name), false)?.read()?;
    if let Some(expected) = expected {
        let actual = format!("{:x}", Sha256::digest(data.as_bytes()));
        ensure!(
            actual.eq_ignore_ascii_case(expected),
            "plan SHA-256 mismatch, review again"
        );
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn guarded_publish_and_delete() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let target = Target::bind(&root, Path::new("dir/a.txt"), true)?;
        fs::write(root.join("dir/a.txt"), "late")?;
        assert!(target.write("agent", false).is_err());
        assert_eq!(target.read()?, "late");
        target.write("edited", true)?;
        assert_eq!(target.read()?, "edited");
        target.delete()?;
        assert!(!root.join("dir/a.txt").exists());
        Ok(())
    }
    #[test]
    fn linked_and_streamed_files_fail_closed() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let file = root.join("original");
        fs::write(&file, "keep")?;
        fs::hard_link(&file, root.join("link"))?;
        let target = Target::bind(&root, Path::new("link"), false)?;
        assert!(target.delete().is_err());
        assert!(target.write("replace", true).is_err());
        assert!(reviewed_plan(&file, None).is_err());
        assert!(ghost_rewind::Workspace::lock(&root, false)?
            .snapshot()
            .is_err());
        fs::remove_file(root.join("link"))?;
        fs::write(root.join("original:hidden"), "stream")?;
        assert!(reviewed_plan(&file, None).is_err());
        assert!(ghost_rewind::Workspace::lock(&root, false)?
            .snapshot()
            .is_err());
        assert_eq!(fs::read_to_string(&file)?, "keep");
        Ok(())
    }
}
