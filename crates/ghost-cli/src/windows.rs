//! Windows preview support. Fail closed on agent writes until handle-relative I/O is available.
use anyhow::{bail, ensure, Result};
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
pub(super) struct Target(PathBuf);
impl Target {
    pub(super) fn bind(root: &Path, path: &Path, create: bool) -> Result<Self> {
        ensure!(!create, "agent editing unavailable on Windows");
        Ok(Self(ghost_core::resolve(root, path)?))
    }
    pub(super) fn read(&self) -> Result<String> {
        let f = File::options()
            .read(true)
            .custom_flags(0x00200000)
            .open(&self.0)?;
        let meta = f.metadata()?;
        ensure!(
            meta.is_file() && meta.file_attributes() & 0x400 == 0,
            "unsafe target"
        );
        let mut text = String::new();
        f.take(1_048_577).read_to_string(&mut text)?;
        ensure!(text.len() <= 1_048_576, "read limit exceeded");
        Ok(text)
    }
    pub(super) fn write(&self, _: &str, _: bool) -> Result<()> {
        bail!("agent editing unavailable on Windows")
    }
    pub(super) fn delete(&self) -> Result<()> {
        bail!("agent editing unavailable on Windows")
    }
}
pub(super) fn reviewed_plan(_: &Path, _: Option<&str>) -> Result<String> {
    bail!("apply unavailable on Windows")
}
