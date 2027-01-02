//! Fail-closed checks for local Windows files and moves.
use anyhow::{ensure, Result};
use std::{
    fs::File,
    io,
    mem::size_of,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileStandardInfo, FileStreamInfo, GetFileInformationByHandleEx, MoveFileExW,
    FILE_STANDARD_INFO, MOVEFILE_WRITE_THROUGH,
};

/// Reject hard links and alternate data streams which the manifest cannot represent.
pub fn check_file(file: &File) -> Result<()> {
    let mut info = FILE_STANDARD_INFO::default();
    let handle = file.as_raw_handle();
    // SAFETY: the borrowed handle outlives both calls and the buffers have the supplied sizes.
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        !info.Directory && !info.DeletePending && info.NumberOfLinks == 1,
        "expected a single-link Windows file"
    );
    // The system returns a linked list of stream records. Any second
    // stream, or a list too large for this buffer, is unsupported.
    #[repr(C)]
    struct Stream {
        next: u32,
        name_bytes: u32,
        size: i64,
        allocation: i64,
        name: [u16; 128],
    }
    let mut stream = Stream {
        next: 0,
        name_bytes: 0,
        size: 0,
        allocation: 0,
        name: [0; 128],
    };
    // SAFETY: the FILE_STREAM_INFO prefix is followed by an inline UTF-16 buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStreamInfo,
            (&raw mut stream).cast(),
            size_of::<Stream>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        stream.next == 0
            && stream.name_bytes == 14
            && stream.name[..7]
                .iter()
                .copied()
                .eq("::$DATA".encode_utf16()),
        "alternate data streams are unsupported"
    );
    Ok(())
}
/// Convert a local path to a terminated Windows path.
pub fn wide(path: &Path) -> Result<Vec<u16>> {
    let mut v: Vec<_> = path.as_os_str().encode_wide().collect();
    ensure!(!v.contains(&0), "invalid path");
    v.push(0);
    Ok(v)
}
/// Publish without overwriting a concurrent file or directory.
pub fn move_exclusive(src: &Path, dst: &Path) -> Result<()> {
    let from = wide(src)?;
    let to = wide(dst)?;
    // SAFETY: both names are NUL terminated. REPLACE_EXISTING is deliberately absent.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(crate) fn valid_component(name: &str) -> bool {
    if name.contains([':', '~']) || name.ends_with(['.', ' ']) {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    !matches!(
        base.as_str(),
        "AUX" | "NUL" | "PRN" | "CON" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) && !device.is_some_and(|d| d.chars().count() == 1 && "0123456789¹²³".contains(d))
}
