//! Locked, verified checkpoints and workspace recovery.
mod incremental;
mod merkle;
mod packed;
mod recovery;
use anyhow::{bail, ensure, Context, Result};
use ghost_core::{directory, internal_file, now, private_dir, Action, StateLedger, StepRecord};
use incremental::{source, Patch};
use packed::Payload;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(target_os = "macos")]
use std::os::fd::{AsRawFd, RawFd};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
    time::Instant,
};
#[cfg(unix)]
use std::{
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    process::Command,
};
use tempfile::TempDir;

#[cfg(target_os = "macos")]
fn attr_at(fd: RawFd, path: &Path, bit: u32) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut list = libc::attrlist {
        bitmapcount: 5,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: bit,
    };
    // getattrlist packs a 4-byte length, 5 returned bitmaps and one u64.
    let mut buf = [0u32; 8];
    let rc = unsafe {
        libc::getattrlistat(
            fd,
            name.as_ptr(),
            (&raw mut list).cast(),
            buf.as_mut_ptr().cast(),
            32,
            (libc::FSOPT_ATTR_CMN_EXTENDED | libc::FSOPT_NOFOLLOW_ANY).into(),
        )
    };
    (rc == 0 && buf[0] == 32 && buf[5] & bit != 0).then(|| (buf[7] as u64) << 32 | buf[6] as u64)
}
#[cfg(target_os = "macos")]
fn cloned_at(from: RawFd, src: &Path, to: RawFd, dst: &Path) -> bool {
    attr_at(from, src, libc::ATTR_CMNEXT_CLONEID)
        .is_some_and(|id| id != 0 && Some(id) == attr_at(to, dst, libc::ATTR_CMNEXT_CLONEID))
}

/// SHA-256 of a regular file, streamed without following the final symlink.
pub fn sha256(path: &Path) -> Result<String> {
    let (file, meta) = open_regular(path)?;
    stream_digest(file, meta.len())
}
fn open_regular(path: &Path) -> Result<(File, fs::Metadata)> {
    #[cfg(target_os = "macos")]
    let flags = libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK;
    #[cfg(windows)]
    let flags = 0x00200000; // FILE_FLAG_OPEN_REPARSE_POINT
    #[cfg(all(unix, not(target_os = "macos")))]
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let f = File::options().read(true).custom_flags(flags).open(path)?;
    checked_regular(f)
}

fn checked_regular(f: File) -> Result<(File, fs::Metadata)> {
    let meta = f.metadata()?;
    #[cfg(windows)]
    ensure!(meta.file_attributes() & 0x400 == 0, "reparse point refused");
    ensure!(meta.is_file(), "not a file");
    #[cfg(windows)]
    ghost_core::windows::check_file(&f)?;
    Ok((f, meta))
}
fn stream_digest(f: File, expected: u64) -> Result<String> {
    ensure!(expected <= MAX_BYTES, "file exceeds snapshot limit");
    let mut hash = Sha256::new();
    let count = io::copy(&mut f.take(expected + 1), &mut hash)?;
    ensure!(count == expected, "file length changed during scan");
    hex_digest(hash.finalize().into())
}
fn hex_digest(digest: [u8; 32]) -> Result<String> {
    // Avoid the formatter's per-byte overhead on small source files.
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = vec![0; 64];
    for (pair, byte) in hex.chunks_exact_mut(2).zip(digest) {
        pair[0] = HEX[(byte >> 4) as usize];
        pair[1] = HEX[(byte & 15) as usize];
    }
    Ok(String::from_utf8(hex)?)
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Node {
    File(String, u32, u64),
    Dir(u32),
    Link(PathBuf),
}
type Tree = BTreeMap<PathBuf, Node>;

// Include empty directories, modes and link targets even when the text diff omits them.
fn revision(tree: &Tree) -> Result<String> {
    let bytes = serde_json::to_vec(tree)?;
    ensure!(bytes.len() <= MAX_INDEX, "workspace revision too large");
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_NODES: usize = 50_000;
const MAX_INDEX: usize = 16 * 1024 * 1024;
const MAX_SNAPSHOTS: usize = 256;
const WORKERS: usize = 8;
fn parallel<T: Send>(items: &mut [T], f: impl Fn(&mut T) -> Result<()> + Sync) -> Result<()> {
    if items.len() < 16 {
        return items.iter_mut().try_for_each(f);
    }
    std::thread::scope(|scope| {
        // Larger APFS scans and clone batches benefit from extra I/O concurrency.
        // Keep small stages and other platforms on their existing budget.
        let workers = if cfg!(target_os = "macos") && items.len() >= 2048 {
            16
        } else {
            WORKERS
        };
        let batch = items.len().div_ceil(workers);
        let handles: Vec<_> = items
            .chunks_mut(batch)
            .map(|chunk| scope.spawn(|| chunk.iter_mut().try_for_each(&f)))
            .collect();
        for h in handles {
            h.join()
                .map_err(|_| anyhow::anyhow!("I/O worker failed"))??
        }
        Ok(())
    })
}
fn metadata_bytes(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    internal_file(path, false)?
        .take(MAX_INDEX as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_INDEX, "oversized metadata");
    Ok(bytes)
}
fn save_meta(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    ensure!(bytes.len() <= MAX_INDEX, "metadata exceeds 16 MiB");
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
fn entries(root: &Path, workspace: bool) -> Result<Vec<(PathBuf, bool)>> {
    let mut paths = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        let name = item.file_name();
        let name = name.to_str().context("non-UTF8 paths unsupported")?;
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".ghostos") {
            ensure!(workspace, "reserved top-level path in checkpoint");
            continue;
        }
        ensure!(paths.len() < MAX_NODES, "too many entries");
        paths.push((PathBuf::from(name), item.file_type()?.is_file()));
    }
    Ok(paths)
}
fn mode(m: &fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        u32::from(m.permissions().readonly())
    }
    #[cfg(unix)]
    {
        m.mode() & 0o7777
    }
}
#[cfg(target_os = "macos")]
// Anchor the batch without walking the absolute workspace or snapshot prefix
// on every open. Never follow a symlink in either the prefix or the suffix.
fn pin_dir(root: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
        .open(root)?)
}
#[cfg(target_os = "macos")]
fn open_relative(dir: &File, path: &Path) -> Result<(File, fs::Metadata)> {
    use rustix::fs::{openat, Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW_ANY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    checked_regular(openat(dir, path, flags, Mode::empty())?.into())
}
// Shared traversal keeps the same path, mount, node and secret exclusions for
// polling and content verification. A regular entry has no trusted node yet.
type ScanEntry = (PathBuf, Option<Node>);

struct Walker<F> {
    stack: Vec<PathBuf>,
    count: usize,
    names: usize,
    workspace: bool,
    emit: F,
}
impl<F: FnMut(ScanEntry) -> Result<()>> Walker<F> {
    fn visit(&mut self, rel: PathBuf, regular: bool) -> Result<()> {
        self.count += 1;
        ensure!(self.count <= MAX_NODES, "too many entries");
        ensure!(rel.to_str().is_some(), "non-UTF8 path");
        self.names += rel.as_os_str().len();
        ensure!(self.names <= MAX_INDEX / 2, "path budget exceeded");
        if self.workspace {
            ensure!(
                !ghost_core::reserved(Path::new(rel.file_name().context("missing entry name")?)),
                "restricted entry found. Choose a clean project workspace"
            );
        }
        if regular {
            (self.emit)((rel, None))?;
        } else {
            self.stack.push(rel);
        }
        Ok(())
    }
}

fn walk(
    root: &Path,
    workspace: bool,
    #[cfg(unix)] dev: u64,
    emit: impl FnMut(ScanEntry) -> Result<()>,
) -> Result<()> {
    let mut walker = Walker {
        stack: Vec::new(),
        count: 0,
        names: 0,
        workspace,
        emit,
    };
    for (rel, regular) in entries(root, workspace)? {
        walker.visit(rel, regular)?;
    }
    while let Some(rel) = walker.stack.pop() {
        let p = root.join(&rel);
        let m = p.symlink_metadata()?;
        #[cfg(unix)]
        ensure!(m.dev() == dev, "nested mount refused");
        #[cfg(windows)]
        ensure!(m.file_attributes() & 0x400 == 0, "reparse point refused");
        let node = if m.is_symlink() {
            let link = fs::read_link(&p)?;
            walker.names += link.as_os_str().len();
            ensure!(walker.names <= MAX_INDEX / 2, "path budget exceeded");
            Node::Link(link)
        } else if m.is_dir() {
            for child in fs::read_dir(&p)? {
                let child = child?;
                walker.visit(rel.join(child.file_name()), child.file_type()?.is_file())?;
            }
            Node::Dir(mode(&m))
        } else {
            bail!("unsupported or changed entry: {}", p.display())
        };
        (walker.emit)((rel, Some(node)))?;
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
enum Hint {
    Other(Node),
    File(u64, u32, std::time::SystemTime),
}
/// Metadata hints for a foreground watcher. Never used to authorize a restore
/// or to decide which files belong to a checkpoint.
#[derive(PartialEq, Eq)]
pub struct WatchStamp(BTreeMap<PathBuf, Hint>);

impl Workspace {
    /// Poll names, modes, file sizes, mtimes and link targets without reading file contents.
    pub fn watch_stamp(&self) -> Result<WatchStamp> {
        directory(&self.root, false)?;
        #[cfg(unix)]
        let dev = self.root.metadata()?.dev();
        let mut entries = Vec::new();
        walk(
            &self.root,
            true,
            #[cfg(unix)]
            dev,
            |entry| {
                entries.push(entry);
                Ok(())
            },
        )?;
        let mut hints = Vec::with_capacity(entries.len());
        for (path, node) in entries {
            let hint = if let Some(n) = node {
                Hint::Other(n)
            } else {
                let m = self.root.join(&path).symlink_metadata()?;
                ensure!(m.is_file(), "file changed type while polling");
                #[cfg(unix)]
                ensure!(m.dev() == dev, "nested mount refused");
                #[cfg(windows)]
                ensure!(m.file_attributes() & 0x400 == 0, "reparse point refused");
                Hint::File(m.len(), mode(&m), m.modified()?)
            };
            hints.push((path, hint));
        }
        Ok(WatchStamp(hints.into_iter().collect()))
    }
}
// Keep two I/O requests per available CPU on large Apple Silicon trees.
// The caller can overlap a live scan with one stored scan.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn scan_workers(cpus: usize) -> usize {
    cpus.saturating_mul(2).clamp(WORKERS, 28)
}

fn scan_batches(
    root: &Path,
    workspace: bool,
    #[cfg(unix)] dev: u64,
    hash: impl Fn(&mut ScanEntry) -> Result<()> + Sync,
) -> Result<Vec<ScanEntry>> {
    std::thread::scope(|scope| -> Result<_> {
        // Start hashing as the directory iterator yields files. A bounded
        // queue limits in-flight work. Small trees avoid the pool entirely.
        const BATCH: usize = 64;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let workers = {
            static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            *LIMIT.get_or_init(|| {
                std::thread::available_parallelism().map_or(16, |n| scan_workers(n.get()))
            })
        };
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        let workers = if cfg!(target_os = "macos") {
            16
        } else {
            WORKERS
        };
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<ScanEntry>>(workers * 2);
        // Retain only a weak reference after startup. If all workers
        // exit on I/O errors, a blocked sender must be able to wake up.
        let queue = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let expansion = std::sync::Arc::downgrade(&queue);
        let mut receiver = Some(queue);
        let mut seen = 0usize;
        let mut handles = Vec::new();
        let mut batch = Vec::with_capacity(BATCH);
        let dispatch = |batch: Vec<ScanEntry>| -> Result<()> {
            tx.send(batch)
                .map_err(|_| anyhow::anyhow!("scan workers stopped"))
        };
        let result = walk(
            root,
            workspace,
            #[cfg(unix)]
            dev,
            |entry| {
                batch.push(entry);
                seen += 1;
                // Avoid starting a large pool for medium and small trees.
                let target = if seen == 512 {
                    workers.min(16)
                } else if seen == 2048 {
                    workers
                } else {
                    0
                };
                if target > handles.len() {
                    let rx = receiver
                        .take()
                        .or_else(|| expansion.upgrade())
                        .context("scan workers stopped")?;
                    for _ in handles.len()..target {
                        let rx = rx.clone();
                        let hash = &hash;
                        let worker = std::thread::Builder::new().spawn_scoped(
                            scope,
                            move || -> Result<Vec<ScanEntry>> {
                                let mut output = Vec::new();
                                loop {
                                    let received = rx
                                        .lock()
                                        .map_err(|_| anyhow::anyhow!("scan queue failed"))?
                                        .recv();
                                    let Ok(mut files) = received else { break };
                                    files.iter_mut().try_for_each(hash)?;
                                    output.append(&mut files);
                                }
                                Ok(output)
                            },
                        );
                        match worker {
                            Ok(handle) => handles.push(handle),
                            Err(err) if handles.is_empty() => return Err(err.into()),
                            Err(_) => break,
                        }
                    }
                    // No producer-owned receiver may survive a blocking send.
                    drop(rx);
                    while !batch.is_empty() {
                        dispatch(batch.split_off(batch.len() - BATCH))?;
                    }
                } else if !handles.is_empty() && batch.len() == BATCH {
                    dispatch(std::mem::replace(&mut batch, Vec::with_capacity(BATCH)))?;
                }
                Ok(())
            },
        );
        drop(tx);
        if handles.is_empty() {
            result?;
            parallel(&mut batch, &hash)?;
            return Ok(batch);
        }
        let tail = if result.is_ok() {
            batch.iter_mut().try_for_each(&hash)
        } else {
            Ok(())
        };
        let mut nodes = batch;
        // Prefer the underlying I/O error to a disconnected queue.
        for handle in handles {
            nodes.append(
                &mut handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("scan worker failed"))??,
            );
        }
        result?;
        tail?;
        Ok(nodes)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Workspace,
    Stored,
    Staged,
}

fn scan_nodes(root: &Path, kind: ScanMode) -> Result<Vec<ScanEntry>> {
    let workspace = kind == ScanMode::Workspace;
    let staging = kind == ScanMode::Staged;
    directory(root, false)?;
    #[cfg(target_os = "macos")]
    let dir = pin_dir(root)?;
    #[cfg(target_os = "macos")]
    let identity = dir.metadata()?;
    #[cfg(target_os = "macos")]
    let dev = identity.dev();
    #[cfg(all(unix, not(target_os = "macos")))]
    let dev = root.metadata()?.dev();
    let total = AtomicU64::new(0);
    let hash = |(p, n): &mut ScanEntry| -> Result<()> {
        if n.is_none() {
            #[cfg(target_os = "macos")]
            let (file, meta) = open_relative(&dir, p)?;
            #[cfg(not(target_os = "macos"))]
            let (file, meta) = open_regular(&root.join(p))?;
            #[cfg(unix)]
            ensure!(meta.dev() == dev, "nested mount refused");
            let size = meta.len();
            ensure!(
                size <= MAX_BYTES
                    && total.fetch_add(size, AtomicOrdering::Relaxed) <= MAX_BYTES - size,
                "snapshot limit is 2 GiB"
            );
            if staging {
                sync_staged(&file)?;
            }
            *n = Some(Node::File(stream_digest(file, size)?, mode(&meta), size));
        }
        Ok(())
    };
    let nodes = scan_batches(
        root,
        workspace,
        #[cfg(unix)]
        dev,
        hash,
    )?;
    // A pinned descriptor stays readable after a rename. Reject a replaced
    // root instead of reporting the old directory as the current workspace.
    #[cfg(target_os = "macos")]
    {
        let current = pin_dir(root)?.metadata()?;
        ensure!(
            (current.dev(), current.ino()) == (dev, identity.ino()),
            "scan root replaced"
        );
    }
    Ok(nodes)
}

// Flush only newly materialized copies, on the same no-follow handle
// used for hashing. Never request a writeback of a user's source file.
fn sync_staged(_file: &File) -> Result<()> {
    #[cfg(unix)]
    rustix::fs::fsync(_file)?;
    Ok(())
}

fn verify_tree(root: &Path, kind: ScanMode, expected: &Tree) -> Result<bool> {
    let mut nodes = scan_nodes(root, kind)?;
    if nodes.len() != expected.len() {
        return Ok(false);
    }
    // Match the canonical manifest ordering without building a second tree
    // of owned paths and strings for a pass that only needs equality.
    // For mostly flat source trees, encoded name order often agrees with
    // component order. Check that property before using the cheaper sort.
    // For example, "a-b" and "a/b" sort differently in the two orders.
    if expected.keys().map(|p| p.as_os_str()).is_sorted() {
        nodes.sort_unstable_by(|a, b| a.0.as_os_str().cmp(b.0.as_os_str()));
    } else {
        nodes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    }
    let matches = nodes
        .iter()
        .zip(expected)
        .all(|((path, node), (key, value))| path == key && node.as_ref() == Some(value));
    #[cfg(unix)]
    if matches && kind == ScanMode::Staged {
        // Reverse manifest order puts children before their parents.
        for (path, node) in expected.iter().rev() {
            if matches!(node, Node::Dir(_)) {
                ghost_core::sync_directory(&root.join(path))?;
            }
        }
        ghost_core::sync_directory(root)?;
    }
    Ok(matches)
}

fn scan(root: &Path, workspace: bool) -> Result<Tree> {
    scan_nodes(
        root,
        if workspace {
            ScanMode::Workspace
        } else {
            ScanMode::Stored
        },
    )?
    .into_iter()
    .map(|(path, node)| Ok((path, node.context("incomplete scan")?)))
    .collect()
}
// The two manifests already have a stable path order. Walk both once instead
// of allocating another full path set and repeatedly looking up each key.
#[derive(Default)]
struct Delta {
    paths: Vec<PathBuf>,
    roots: BTreeSet<PathBuf>,
    structural: bool,
}
fn compare(a: &Tree, b: &Tree) -> Delta {
    use std::cmp::Ordering;
    let mut left = a.iter().peekable();
    let mut right = b.iter().peekable();
    let mut out = Delta::default();
    loop {
        let order = match (left.peek(), right.peek()) {
            (Some((p, _)), Some((q, _))) => p.cmp(q),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => break,
        };
        let old = if order != Ordering::Greater {
            left.next()
        } else {
            None
        };
        let new = if order != Ordering::Less {
            right.next()
        } else {
            None
        };
        if old == new {
            continue;
        }
        let Some((path, _)) = old.or(new) else {
            continue;
        };
        // Path order groups descendants immediately after their ancestor.
        // A changed directory owns the moves for its entire subtree.
        if !out.roots.last().is_some_and(|root| path.starts_with(root)) {
            out.roots.insert(path.clone());
        }
        out.structural |= old
            .into_iter()
            .chain(new)
            .any(|(_, n)| !matches!(n, Node::File(..)));
        // Report empty directory changes as well. Ancestor directories with
        // changed children remain implicit to preserve existing file counts.
        if matches!(
            (old, new),
            (Some((_, Node::Dir(_))), None) | (None, Some((_, Node::Dir(_))))
        ) && (left.peek().is_some_and(|(p, _)| p.starts_with(path))
            || right.peek().is_some_and(|(p, _)| p.starts_with(path)))
        {
            continue;
        }
        out.paths.push(path.clone());
    }
    out
}
fn changes(a: &Tree, b: &Tree) -> Vec<PathBuf> {
    compare(a, b).paths
}
#[cfg(windows)]
fn cp(paths: &[PathBuf], dst: &Path, _cow: bool) -> Result<()> {
    for path in paths {
        let meta = path.symlink_metadata()?;
        ensure!(meta.file_attributes() & 0x400 == 0, "reparse point refused");
        let to = dst.join(path.file_name().context("invalid name")?);
        if meta.is_dir() {
            fs::create_dir(&to)?;
            let nested = fs::read_dir(path)?
                .map(|x| x.map(|e| e.path()))
                .collect::<io::Result<Vec<_>>>()?;
            cp(&nested, &to, false)?;
        } else {
            ensure!(meta.is_file(), "special file refused");
            fs::copy(path, to)?;
        }
    }
    Ok(())
}
#[cfg(unix)]
fn cp(paths: &[PathBuf], dst: &Path, cow: bool) -> Result<()> {
    for chunk in paths.chunks(64) {
        let mut cmd = Command::new("/bin/cp");
        cmd.env_clear();
        if cow {
            cmd.arg("-c");
        }
        let out = cmd.args(["-R", "-P", "-p"]).args(chunk).arg(dst).output()?;
        ensure!(
            out.status.success(),
            "copy failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn native_clone(src: &Path, dst: &Path) -> Result<()> {
    clone_at(libc::AT_FDCWD, src, libc::AT_FDCWD, dst)
}
#[cfg(target_os = "macos")]
fn clone_at(src_fd: RawFd, src: &Path, dst_fd: RawFd, dst: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(src.as_os_str().as_bytes())?;
    let b = CString::new(dst.as_os_str().as_bytes())?;
    // Darwin sys/clonefile.h: CLONE_NOFOLLOW | CLONE_ACL | CLONE_NOFOLLOW_ANY.
    if unsafe {
        libc::clonefileat(
            src_fd,
            a.as_ptr(),
            dst_fd,
            b.as_ptr(),
            0x0001 | 0x0004 | 0x0008,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn native_clone(src: &Path, dst: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    let input = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(src)?;
    let m = input.metadata()?;
    ensure!(
        m.is_file() && m.mode() & 0o6000 == 0,
        "invalid reflink source"
    );
    let out = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dst)?;
    // FICLONE either creates a shared extent or fails. No silent copy fallback here.
    if unsafe { libc::ioctl(out.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } != 0 {
        drop(out);
        fs::remove_file(dst)?;
        bail!("reflink unavailable")
    }
    out.set_permissions(m.permissions())?;
    Ok(())
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn clone_tree(src: &Path, dst: &Path, tree: &Tree, patch: Option<&Patch>) -> Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    // BTreeMap places each directory before its descendants.
    for (p, n) in tree {
        match n {
            Node::Dir(mode) => {
                fs::create_dir(dst.join(p))?;
                dirs.push((p, *mode))
            }
            Node::Link(target) => symlink(target, dst.join(p))?,
            Node::File(_, _, size) => files.push((p, *size)),
        }
    }
    if files.is_empty() {
        let seed = tempfile::NamedTempFile::new_in(dst.parent().context("missing parent")?)?;
        let probe = tempfile::tempdir_in(dst.parent().context("missing parent")?)?;
        fs::write(seed.path(), [0; 4096])?;
        let target = probe.path().join("clone");
        native_clone(seed.path(), &target)?;
        #[cfg(target_os = "macos")]
        ensure!(
            cloned_at(libc::AT_FDCWD, seed.path(), libc::AT_FDCWD, &target),
            "no APFS clone support"
        );
    }
    #[cfg(target_os = "macos")]
    {
        let input = pin_dir(src)?;
        let output = pin_dir(dst)?;
        let extra = patch.map(|p| pin_dir(&p.dir)).transpose()?;
        parallel(&mut files, |(p, size)| {
            let from = if patch.is_some_and(|layer| layer.files.contains(*p)) {
                extra.as_ref().context("missing patch")?.as_raw_fd()
            } else {
                input.as_raw_fd()
            };
            let to = output.as_raw_fd();
            clone_at(from, p, to, p)?;
            if *size > 0 {
                ensure!(cloned_at(from, p, to, p), "clone identity mismatch");
            }
            Ok(())
        })?;
    }
    #[cfg(target_os = "linux")]
    parallel(&mut files, |(p, _)| {
        native_clone(&source(src, patch, p).join(*p), &dst.join(*p))
    })?;
    for (p, mode) in dirs.into_iter().rev() {
        fs::set_permissions(dst.join(p), fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}
fn replicate(src: &Path, dst: &Path, tree: &Tree, prefer_clone: bool) -> Result<bool> {
    fs::create_dir(dst)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let cow = prefer_clone && clone_tree(src, dst, tree, None).is_ok();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let cow = false;
    if !cow {
        if prefer_clone {
            fs::remove_dir_all(dst)?;
            fs::create_dir(dst)?;
        }
        // Only copy the verified top-level paths requested for this stage.
        let paths: Vec<_> = tree
            .keys()
            .filter(|p| p.parent() == Some(Path::new("")))
            .map(|p| src.join(p))
            .collect();
        cp(&paths, dst, false)?;
    }
    ensure!(
        verify_tree(dst, ScanMode::Staged, tree)?,
        "copy verification failed"
    );
    Ok(cow)
}
// Stage the minimal disjoint subtrees. Group siblings so the copy fallback
// and clone verification use the same relative manifest, even on Windows.
fn stage_roots(
    src: &Path,
    dst: &Path,
    expected: &Tree,
    roots: &BTreeSet<PathBuf>,
    prefer_clone: bool,
) -> Result<()> {
    let mut groups: BTreeMap<&Path, Tree> = BTreeMap::new();
    for root in roots {
        let parent = root.parent().context("missing parent")?;
        for (path, node) in expected
            .range(root.clone()..)
            .take_while(|(p, _)| p.starts_with(root))
        {
            groups
                .entry(parent)
                .or_default()
                .insert(path.strip_prefix(parent)?.to_owned(), node.clone());
        }
    }
    fs::create_dir(dst)?;
    for (parent, tree) in groups {
        let dir = dst.join(parent);
        fs::create_dir_all(&dir)?;
        // A parent can itself contain other independently staged batches.
        // Verify this group in isolation before moving it under that parent.
        let tmp = TempDir::new_in(dst.parent().context("invalid stage")?)?;
        let batch = tmp.path().join("data");
        replicate(&src.join(parent), &batch, &tree, prefer_clone)?;
        for entry in fs::read_dir(&batch)? {
            let entry = entry?;
            move_exclusive(&entry.path(), &dir.join(entry.file_name()))?;
        }
    }
    Ok(())
}
// On macOS refuse symlinks in every parent and never clobber a racing writer.
#[cfg(target_os = "macos")]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    mac_move(from, to, false)
}
#[cfg(target_os = "macos")]
fn mac_move(from: &Path, to: &Path, exchange: bool) -> Result<()> {
    use rustix::fs::{renameat_with, RenameFlags};
    let parent = |p: &Path| -> Result<File> {
        Ok(File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(p.parent().context("no parent")?)?)
    };
    renameat_with(
        parent(from)?,
        from.file_name().context("invalid source")?,
        parent(to)?,
        to.file_name().context("invalid destination")?,
        if exchange {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        },
    )?;
    Ok(())
}
#[cfg(target_os = "linux")]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        from,
        rustix::fs::CWD,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    Ok(())
}
#[cfg(windows)]
use ghost_core::windows::move_exclusive;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    ensure!(to.symlink_metadata().is_err(), "destination exists");
    fs::rename(from, to)?;
    Ok(())
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn swap(a: &Path, b: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    mac_move(a, b, true)?;
    #[cfg(target_os = "linux")]
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        a,
        rustix::fs::CWD,
        b,
        rustix::fs::RenameFlags::EXCHANGE,
    )?;
    Ok(())
}
fn stage_files(
    src: &Path,
    patch: Option<&Patch>,
    staged: &Path,
    old: &Path,
    expected: &Tree,
    changed: &[PathBuf],
) -> Result<()> {
    fs::create_dir(staged)?;
    let mut batches: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut last_parent = None;
    for p in changed {
        let parent = p.parent().context("invalid relative path")?;
        if last_parent != Some(parent) {
            fs::create_dir_all(old.join(parent))?;
            last_parent = Some(parent);
        }
        if expected.contains_key(p) {
            batches
                .entry(staged.join(parent))
                .or_default()
                .push(source(src, patch, p).join(p));
        }
    }
    for (dest, paths) in batches {
        fs::create_dir_all(&dest)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let mut paths = paths;
            // Avoid one cp process per file on non-reflink volumes.
            let first = &paths[0];
            let target = dest.join(first.file_name().context("missing file")?);
            if native_clone(first, &target).is_err() {
                cp(&paths, &dest, false)?;
            } else {
                parallel(&mut paths[1..], |path| {
                    let target = dest.join(path.file_name().context("missing file")?);
                    if native_clone(path, &target).is_err() {
                        cp(std::slice::from_ref(path), &dest, false)?;
                    }
                    Ok(())
                })?;
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        cp(&paths, &dest, false)?;
    }
    let mut files: Vec<_> = changed.iter().collect();
    parallel(&mut files, |p| {
        if let Some(Node::File(hash, _, _)) = expected.get(*p) {
            let (file, meta) = open_regular(&staged.join(*p))?;
            sync_staged(&file)?;
            ensure!(
                stream_digest(file, meta.len())? == *hash,
                "staged digest mismatch"
            );
        }
        Ok(())
    })
}
/// A verified, immutable pre-action checkpoint.
pub struct Snapshot {
    /// Sequence number of the protected action.
    pub id: u64,
    /// True only after comparing native clone identifiers.
    pub cow: bool,
    /// This guarded checkpoint reuses a byte-identical, freshly verified data tree.
    pub reused: bool,
    /// SHA-256 of the serialized full manifest or Merkle delta.
    pub digest: String,
    tree: Tree,
    root: PathBuf,
    data: Payload,
    patch: Option<Patch>,
}
impl Snapshot {
    /// Verify that no files, links or directories have drifted since capture.
    pub fn current(&self) -> Result<bool> {
        verify_tree(&self.root, ScanMode::Workspace, &self.tree)
    }
    /// Produce an independent test tree without following symlinks into the host.
    pub fn fork(&self, destination: &Path) -> Result<bool> {
        ensure!(
            !self.tree.values().any(|n| matches!(n, Node::Link(_))),
            "race refuses symlinks"
        );
        if let Some(pack) = &self.data.pack {
            pack.stage(self.patch.as_ref(), destination, &self.tree)?;
            return Ok(false);
        }
        if self.patch.is_some() {
            incremental::materialize(
                &self.data.dir,
                self.patch.as_ref(),
                destination,
                &self.tree,
                true,
            )
        } else {
            replicate(&self.data.dir, destination, &self.tree, true)
        }
    }
    /// Added, modified and removed relative file names.
    pub fn diff_files(&self) -> Result<Vec<PathBuf>> {
        Ok(changes(&self.tree, &scan(&self.root, true)?))
    }
    /// Derive the revision and path delta from a single scan of the managed tree.
    pub fn delta(&self) -> Result<(Vec<PathBuf>, String)> {
        let current = scan(&self.root, true)?;
        Ok((changes(&self.tree, &current), revision(&current)?))
    }
    /// Measurement for a pre-action snapshot.
    pub fn timing(
        &self,
        elapsed: std::time::Duration,
        checkpoint: std::time::Duration,
    ) -> ghost_core::Timing {
        ghost_core::Timing {
            after_sha256: None,
            elapsed_ns: elapsed.as_nanos() as u64,
            checkpoint_ns: checkpoint.as_nanos() as u64,
            backend: if self.reused {
                "reuse"
            } else if self.patch.is_some() {
                "incremental"
            } else if self.packed_base() {
                "packed"
            } else if self.cow {
                "CoW"
            } else {
                "shadow"
            }
            .into(),
            private_bytes: if self.reused {
                Some(0)
            } else if self.cow {
                self.private_bytes()
            } else {
                Some(
                    self.tree
                        .iter()
                        .filter(|(p, _)| self.owns(p))
                        .map(|(_, n)| {
                            if let Node::File(_, _, size) = n {
                                *size
                            } else {
                                0
                            }
                        })
                        .sum(),
                )
            },
        }
    }
    /// Whether this checkpoint uses a packed full base.
    pub fn packed_base(&self) -> bool {
        self.data.pack.is_some()
    }

    /// Verified packed contents when the path belongs to the base, not a patch.
    pub fn packed_bytes(&self, path: &Path) -> Option<&[u8]> {
        if !self.tree.contains_key(path)
            || self.patch.as_ref().is_some_and(|p| p.files.contains(path))
        {
            return None;
        }
        self.data.pack.as_ref()?.get(path)
    }

    /// Directory backing a saved path. Packed base files use packed_bytes instead.
    pub fn source_dir(&self, path: &Path) -> Option<&Path> {
        if self.packed_base() && !self.patch.as_ref().is_some_and(|p| p.files.contains(path)) {
            return None;
        }
        self.tree
            .contains_key(path)
            .then(|| source(&self.data.dir, self.patch.as_ref(), path))
    }
    /// Number of regular files stored in a sparse checkpoint, including zero for deletions.
    pub fn patch_files(&self) -> Option<usize> {
        self.patch.as_ref().map(|p| p.files.len())
    }
    fn owns(&self, path: &Path) -> bool {
        self.patch.as_ref().is_none_or(|p| p.files.contains(path))
    }
    /// Logical payload size.
    pub fn bytes(&self) -> u64 {
        self.tree
            .values()
            .map(|n| if let Node::File(_, _, s) = n { *s } else { 0 })
            .sum()
    }
    /// File data freed immediately by deletion, excluding filesystem metadata.
    pub fn private_bytes(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            let dir = pin_dir(self.patch.as_ref().map_or(&self.data.dir, |p| &p.dir)).ok()?;
            let mut sizes: Vec<_> = self
                .tree
                .iter()
                .filter(|(p, n)| self.owns(p) && matches!(n, Node::File(..)))
                .map(|(p, _)| (p, None))
                .collect();
            parallel(&mut sizes, |(path, size)| {
                *size = attr_at(dir.as_raw_fd(), path, libc::ATTR_CMNEXT_PRIVATESIZE);
                Ok(())
            })
            .ok()?;
            sizes.into_iter().map(|(_, size)| size).sum()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
    /// Serialized index overhead in bytes.
    pub fn index_bytes(&self) -> Result<u64> {
        Ok(self
            .root
            .join(".ghostos/snapshots")
            .join(self.id.to_string())
            .join("manifest.json")
            .metadata()?
            .len())
    }
}
/// Exclusive workspace lease. A pending rewind requests cancellation from the active PTY owner.
pub struct Workspace {
    root: PathBuf,
    store: PathBuf,
    lease: File,
    interrupt: File,
    rewinding: bool,
}
impl Drop for Workspace {
    fn drop(&mut self) {
        // Closing the last local descriptor need not release flock immediately.
        // Another thread may have forked a child that has not yet called exec.
        let _ = fs2::FileExt::unlock(&self.lease);
        if self.rewinding {
            let _ = fs2::FileExt::unlock(&self.interrupt);
        }
    }
}
impl Workspace {
    /// Acquire the run lock. Refuse filesystem roots and internal directories.
    pub fn lock(root: &Path, rewinding: bool) -> Result<Self> {
        let root = root.canonicalize()?;
        ensure!(
            root.parent().is_some() && root.is_dir() && !ghost_core::reserved(&root),
            "invalid workspace"
        );
        let meta = root.join(".ghostos");
        if let Some(home) = std::env::var_os("HOME") {
            ensure!(
                Path::new(&home).canonicalize().ok().as_ref() != Some(&root),
                "home directory is not a project"
            );
        }
        private_dir(&meta, true)?;
        let store = meta.join("snapshots");
        #[cfg(unix)]
        let initializing = !store.try_exists()?;
        private_dir(&store, true)?;
        #[cfg(unix)]
        if initializing {
            ghost_core::sync_directory(&meta)?;
            ghost_core::sync_directory(&root)?;
        }
        let interrupt = internal_file(&meta.join("interrupt.lock"), true)?;
        let lease = internal_file(&meta.join("workspace.lock"), true)?;
        if rewinding {
            fs2::FileExt::lock_exclusive(&interrupt)?;
            fs2::FileExt::lock_exclusive(&lease)?
        } else {
            fs2::FileExt::try_lock_exclusive(&lease).context("workspace busy")?
        }
        let w = Self {
            root,
            store,
            lease,
            interrupt,
            rewinding,
        };
        if let Some(id) = w.interrupted_rewind()? {
            ensure!(
                rewinding,
                "interrupted rewind to step {id}. Preserve the workspace and .ghostos/snapshots before explicitly retrying ghost rewind {id}"
            );
        } else {
            w.recover_pending()?;
        }
        Ok(w)
    }
    /// Check whether a different process has requested rollback.
    pub fn interrupted(&self) -> bool {
        if self.rewinding {
            return false;
        }
        if fs2::FileExt::try_lock_shared(&self.interrupt).is_err() {
            return true;
        }
        fs2::FileExt::unlock(&self.interrupt).is_err()
    }
    /// Access the integrity-checked event log.
    pub fn ledger(&self) -> StateLedger {
        StateLedger::new(&self.root)
    }
    /// Capture all top-level entries except the repository and GhostOS metadata.
    pub fn snapshot(&self) -> Result<Snapshot> {
        self.capture(true, None)
    }
    /// Publish a recoverable intent together with the snapshot before execution.
    pub fn begin(&self, action: &Action) -> Result<Snapshot> {
        self.capture(true, Some(action))
    }
    /// Reuse an identical, independently verified snapshot in guarded mode only.
    pub fn begin_guarded(&self, action: &Action) -> Result<Snapshot> {
        self.capture_impl(true, Some(action), true, None, false)
    }
    /// Start a new full base with bounded sequential storage on Unix.
    /// Subsequent guarded checkpoints can reference it as usual.
    pub fn begin_packed(&self, action: &Action) -> Result<Snapshot> {
        ensure!(cfg!(unix), "packed checkpoints require Unix");
        self.capture_impl(false, Some(action), false, None, true)
    }
    /// Compare against a watcher checkpoint and capture the exact scan that
    /// detected the change. Only this lease may supply a pre-scanned tree.
    pub fn begin_if_changed(
        &self,
        action: &Action,
        previous: &Snapshot,
    ) -> Result<Option<Snapshot>> {
        ensure!(previous.root == self.root, "watcher workspace changed");
        let tree = scan(&self.root, true)?;
        if previous.tree == tree {
            return Ok(None);
        }
        self.capture_impl(true, Some(action), true, Some(tree), false)
            .map(Some)
    }
    /// Open a checkpoint for inspection after verifying its manifest and payload.
    pub fn inspect(&self, id: u64) -> Result<Snapshot> {
        let log = self.ledger().read()?;
        let event = log
            .iter()
            .find(|r| r.step_id == id && r.action.is_some() && r.snapshot_id == id)
            .context("unknown checkpoint")?;

        let bytes = metadata_bytes(&self.store.join(id.to_string()).join("manifest.json"))?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == event.manifest_sha256,
            "manifest digest mismatch"
        );
        let (tree, data, patch) = self.read_payload(id, &bytes, &log)?;
        Ok(Snapshot {
            id,
            cow: false,
            reused: false,
            digest: event.manifest_sha256.clone(),
            patch,
            tree,
            root: self.root.clone(),
            data,
        })
    }
    fn recover_pending(&self) -> Result<()> {
        let log = self.ledger();
        let history = log.read()?;
        let id = history.len() as u64 + 1;
        let dir = self.store.join(id.to_string());
        if !dir.try_exists()? {
            return Ok(());
        }
        private_dir(&dir, false)?;
        let mut event: StepRecord = serde_json::from_slice(
            &metadata_bytes(&dir.join("intent.json"))
                .context("uncommitted snapshot without intent, inspect .ghostos/snapshots")?,
        )?;
        ensure!(
            event.step_id == id
                && event.snapshot_id == id
                && event.action.is_some()
                && event.status == "interrupted",
            "invalid pending action"
        );
        let path = dir.join("manifest.json");
        let bytes = metadata_bytes(&path)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == event.manifest_sha256,
            "pending manifest corrupted"
        );
        let (tree, _, _) = self
            .read_payload(id, &bytes, &history)
            .context("pending backup corrupted")?;
        event.changed_files = changes(&tree, &scan(&self.root, true)?);
        log.append(event)?;
        Ok(())
    }
    fn capture(&self, prefer_clone: bool, action: Option<&Action>) -> Result<Snapshot> {
        self.capture_impl(prefer_clone, action, false, None, false)
    }
    fn capture_impl(
        &self,
        prefer_clone: bool,
        action: Option<&Action>,
        dedup: bool,
        scanned: Option<Tree>,
        pack_base: bool,
    ) -> Result<Snapshot> {
        private_dir(&self.root.join(".ghostos"), false)?;
        private_dir(&self.store, false)?;
        ensure!(
            fs::read_dir(&self.store)?.take(MAX_SNAPSHOTS).count() < MAX_SNAPSHOTS,
            "snapshot limit reached (256). Archive the project and history together."
        );
        ensure!(
            self.interrupted_rewind()?.is_none(),
            "interrupted rewind requires explicit recovery"
        );
        let history = self.ledger().read()?;
        let id = history.len() as u64 + 1;
        let dest = self.store.join(id.to_string());
        ensure!(
            !dest.try_exists()?,
            "uncommitted snapshot {} exists, inspect before retrying",
            dest.display()
        );
        // For large guarded projects, overlap hashing the live tree with
        // verification of the most recent full base. Both digests are still
        // computed from open files. No watcher hint is used as proof.
        let candidate = history.iter().rev().find(|r| r.action.is_some());
        let prefetch = candidate.filter(|last| {
            let dir = self.store.join(last.snapshot_id.to_string());
            dedup
                && prefer_clone
                && (dir
                    .join("manifest.json")
                    .symlink_metadata()
                    .is_ok_and(|m| m.len() >= 128 * 1024)
                    || dir.join("parent").symlink_metadata().is_ok()
                    || dir.join("base").symlink_metadata().is_ok())
        });
        let (tree, base) = if let Some(tree) = scanned {
            (tree, None)
        } else if let Some(last) = prefetch {
            std::thread::scope(|scope| -> Result<_> {
                let handle = scope.spawn(|| {
                    self.owner(last.snapshot_id)
                        .and_then(|id| self.full_data(id, &history))
                });
                let live = scan(&self.root, true)?;
                let base = handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("base reader failed"))?;
                Ok((live, Some(base)))
            })?
        } else {
            (scan(&self.root, true)?, None)
        };
        let temp = TempDir::new_in(&self.store)?;
        #[cfg(unix)]
        fs::set_permissions(
            temp.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let mut base = if dedup && prefer_clone && tree.len() >= incremental::MIN_NODES {
            match (base, candidate) {
                (Some(result), _) => Some(result?),
                (None, Some(last)) => {
                    Some(self.full_data(self.owner(last.snapshot_id)?, &history)?)
                }
                _ => None,
            }
        } else {
            None
        };
        let plan = base
            .as_ref()
            .filter(|b| {
                b.data.pack.is_none()
                    || !tree
                        .values()
                        .any(|n| matches!(n,Node::File(_,m,_) if *m>0o777))
            })
            .and_then(|b| incremental::plan(&b.tree, &tree));
        let bytes = match (&plan, &mut base) {
            (Some(plan), Some(base)) => plan.encode(&tree, base)?,
            _ => merkle::full(&tree)?,
        };
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let previous = if dedup {
            history
                .iter()
                .rev()
                .find(|r| r.action.is_some() && r.manifest_sha256 == digest)
        } else {
            None
        };
        let (data, patch, cow) = if let Some(record) = previous {
            let (data, patch) = self.verify_with_base(record.snapshot_id, &tree, &history, base)?;
            let owner = self.owner(record.snapshot_id)?;
            save_meta(&temp.path().join("base"), &serde_json::to_vec(&owner)?)?;
            (data, patch, false)
        } else if let (Some(plan), Some(base)) = (plan, base) {
            let (data, patch, cow) = plan.stage(&self.root, temp.path(), &dest, base)?;
            (data, Some(patch), cow)
        } else if pack_base {
            (
                Payload::create(&self.root, temp.path(), &dest, &tree)?,
                None,
                false,
            )
        } else {
            let cow = replicate(&self.root, &temp.path().join("data"), &tree, prefer_clone)?;
            (Payload::directory(dest.join("data")), None, cow)
        };
        save_meta(&temp.path().join("manifest.json"), &bytes)?;
        if let Some(a) = action {
            let event = StepRecord {
                step_id: id,
                timestamp: now()?,
                action: Some(a.for_audit(&self.root)),
                snapshot_id: id,
                manifest_sha256: digest.clone(),
                changed_files: vec![],
                spawned_pids: vec![],
                exit_code: None,
                latency_ms: 0,
                timing: None,
                status: "interrupted".into(),
            };
            save_meta(
                &temp.path().join("intent.json"),
                &serde_json::to_vec(&event)?,
            )?;
        }
        ghost_core::sync_directory(temp.path())?;
        move_exclusive(temp.path(), &dest)?;
        ghost_core::sync_directory(&self.store)
            .context("checkpoint published but snapshot directory sync failed")?;
        #[cfg(test)]
        recovery::pause_for_kill("published");
        Ok(Snapshot {
            id,
            cow,
            digest,
            tree,
            root: self.root.clone(),
            data,
            patch,
            reused: previous.is_some(),
        })
    }
    /// Restore the pre-step tree and record the verified rollback.
    pub fn rewind_to(&self, id: u64) -> Result<StepRecord> {
        self.restore(id, None)
    }
    /// Validate the prior preview against the same scan used to prepare rollback.
    pub fn rewind_reviewed(&self, id: u64, expected_live: &str) -> Result<StepRecord> {
        self.restore(id, Some(expected_live))
    }
    /// Undo just the last action, refusing subsequent edits or ambiguous history.
    pub fn undo_latest(&self) -> Result<StepRecord> {
        let rows = self.ledger().read()?;
        let latest = rows.last().context("no action to rewind")?;
        ensure!(
            latest.action.is_some(),
            "already rewound. Use ghost diff STEP to inspect another checkpoint"
        );
        let after = latest
            .timing
            .as_ref()
            .and_then(|t| t.after_sha256.as_deref())
            .with_context(|| {
                format!(
                    "no verified post-action state. Inspect ghost diff {} before explicit rewind",
                    latest.step_id
                )
            })?;
        self.rewind_reviewed(latest.step_id, after)
    }
    fn restore(&self, id: u64, expected_live: Option<&str>) -> Result<StepRecord> {
        let start = Instant::now();
        let log = self.ledger();
        let pending = self.interrupted_rewind()?;
        if let Some(target) = pending {
            ensure!(
                id == target && expected_live.is_none() && self.rewinding,
                "interrupted rewind. Preserve prior files and explicitly retry ghost rewind {target}"
            );
        }
        let records = log.read()?;
        let origin = records
            .iter()
            .find(|s| s.step_id == id && s.snapshot_id == id && s.action.is_some())
            .context("unknown action step")?;
        private_dir(&self.store, false)?;
        let dir = self.store.join(id.to_string());
        private_dir(&dir, false)?;
        // Read and decode the saved manifest while walking the live tree.
        let (before, expected, (src, patch)) = std::thread::scope(|scope| -> Result<_> {
            let live = scope.spawn(|| scan(&self.root, true));
            let bytes = metadata_bytes(&dir.join("manifest.json"))?;
            ensure!(
                format!("{:x}", Sha256::digest(&bytes)) == origin.manifest_sha256,
                "manifest digest mismatch"
            );
            let (expected, data, patch) = self.read_payload(id, &bytes, &records)?;
            let payload = (data, patch);
            let before = live
                .join()
                .map_err(|_| anyhow::anyhow!("workspace reader failed"))??;
            Ok((before, expected, payload))
        })?;
        if let Some(digest) = expected_live {
            ensure!(revision(&before)?==digest,"workspace changed since action or preview. Nothing restored. Review ghost diff {id}");
        }
        let record = |changed_files| -> Result<StepRecord> {
            Ok(StepRecord {
                step_id: records.len() as u64 + 1,
                timestamp: now()?,
                action: None,
                snapshot_id: id,
                manifest_sha256: origin.manifest_sha256.clone(),
                changed_files,
                spawned_pids: vec![],
                exit_code: Some(0),
                latency_ms: start.elapsed().as_millis(),
                timing: Some(ghost_core::Timing {
                    elapsed_ns: start.elapsed().as_nanos() as u64,
                    backend: "verified".into(),
                    ..Default::default()
                }),
                status: "rewound".into(),
            })
        };
        // Both trees were hashed from open files under this lease and
        // any reviewed revision was checked above. If there are no moves,
        // there is no post-mutation state to verify or journal. A pending
        // recovery must still sync prior moves and clear its marker.
        let Delta {
            paths: changed_files,
            roots,
            structural,
        } = compare(&expected, &before);
        if pending.is_none() && roots.is_empty() {
            let event = record(Vec::new())?;
            log.append(event.clone())?;
            return Ok(event);
        }
        let temp = TempDir::new_in(&self.store)?;
        #[cfg(unix)]
        fs::set_permissions(
            temp.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let staged = temp.path().join("new");
        let old = temp.path().join("old");
        fs::create_dir(&old)?;
        if !structural && src.pack.is_none() {
            stage_files(
                &src.dir,
                patch.as_ref(),
                &staged,
                &old,
                &expected,
                &changed_files,
            )?;
        } else {
            for root in &roots {
                fs::create_dir_all(old.join(root.parent().context("missing parent")?))?;
            }
            if let Some(pack) = &src.pack {
                pack.stage(
                    patch.as_ref(),
                    &staged,
                    &incremental::subset(&expected, &roots),
                )?;
            } else if patch.is_some() {
                let selected = incremental::subset(&expected, &roots);
                incremental::materialize(&src.dir, patch.as_ref(), &staged, &selected, true)?;
            } else {
                stage_roots(&src.dir, &staged, &expected, &roots, true)?;
            }
        }
        // Preserve the pre-rewind tree until verification AND ledger commit succeed.
        if pending.is_none() {
            self.start_rewind(temp.path(), records.len() as u64 + 1, id)?;
        }
        let transaction = temp.keep();
        let mut moves = Vec::new();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let mut swapped = None;
        let result = (|| -> Result<()> {
            // A single affected subtree can be exchanged in one filesystem operation.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let atomic = if let Some(path) = roots.first() {
                if roots.len() == 1 {
                    let live = self.root.join(path);
                    let new = staged.join(path);
                    if expected.contains_key(path) && before.contains_key(path) {
                        swap(&live, &new)?;
                        swapped = Some((live, new));
                    } else {
                        let (a, b) = if expected.contains_key(path) {
                            (new, live)
                        } else {
                            (live, old.join(path))
                        };
                        move_exclusive(&a, &b)?;
                        moves.push((a, b));
                    }
                    true
                } else {
                    false
                }
            } else {
                expected == before
            };
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let atomic = false;
            if !atomic {
                for (from, to, working) in [(&self.root, &old, true), (&staged, &self.root, false)]
                {
                    let tree = if working { &before } else { &expected };
                    let paths = roots
                        .iter()
                        .filter(|p| tree.contains_key(*p))
                        .map(|p| from.join(p));
                    for p in paths {
                        let dest = to.join(p.strip_prefix(from)?);
                        move_exclusive(&p, &dest)?;
                        moves.push((p, dest));
                        #[cfg(test)]
                        if moves.len() == 1 {
                            recovery::pause_for_kill("first-move");
                        }
                    }
                }
            }
            ensure!(
                verify_tree(&self.root, ScanMode::Workspace, &expected)?,
                "restored SHA-256 mismatch"
            );
            Ok(())
        })();
        if let Err(err) = result {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let Some((a, b)) = swapped {
                swap(&a, &b).with_context(|| {
                    format!("manual recovery required at {}", transaction.display())
                })?;
            }
            for (from, to) in moves.into_iter().rev() {
                if move_exclusive(&to, &from).is_err() {
                    bail!(
                        "{err}; manual recovery required at {}",
                        transaction.display()
                    )
                }
            }
            if pending.is_none() {
                #[cfg(unix)]
                self.sync_live_parents(&roots, &before, false)?;
                self.clear_marker()?;
            }
            fs::remove_dir_all(&transaction)?;
            return Err(err);
        }
        // Keep the marker and the displaced files on a flush error. A
        // retry can have an empty delta if every rename was already visible.
        #[cfg(test)]
        recovery::pause_for_kill("before-sync");
        #[cfg(unix)]
        self.sync_live_parents(&roots, &expected, pending.is_some())
            .context("restored directory sync failed, rewind still pending")?;
        let event = record(changed_files)?;
        log.append(event.clone()).with_context(|| {
            format!(
                "workspace restored but ledger commit failed, prior data preserved at {}",
                transaction.display()
            )
        })?;
        #[cfg(test)]
        recovery::pause_for_kill("committed");
        self.clear_marker()?;
        fs::remove_dir_all(transaction)?;
        Ok(event)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn record(w: &Workspace, s: &Snapshot) -> Result<()> {
        w.ledger().append(StepRecord {
            step_id: s.id,
            timestamp: now()?,
            action: Some(Action::RunShell {
                command: "pwd".into(),
            }),
            snapshot_id: s.id,
            manifest_sha256: s.digest.clone(),
            changed_files: s.diff_files()?,
            spawned_pids: vec![],
            exit_code: Some(0),
            latency_ms: 0,
            timing: None,
            status: "ok".into(),
        })
    }
    fn seed_project(root: &Path) -> Result<()> {
        fs::create_dir_all(root.join("src/sub"))?;
        for i in 0..140 {
            fs::write(root.join(format!("src/sub/{i}")), "initial")?;
        }
        Ok(())
    }

    pub(super) fn guarded(w: &Workspace) -> Result<Snapshot> {
        let snapshot = w.begin_guarded(&Action::ReadFile {
            path: "src/sub/0".into(),
        })?;
        record(w, &snapshot)?;
        Ok(snapshot)
    }

    #[test]
    fn large_prefetch_reuse_verifies_base_and_patch() -> Result<()> {
        let temp = TempDir::new()?;
        let root = temp.path().canonicalize()?;
        let w = Workspace::lock(&root, false)?;
        fs::create_dir(root.join("src"))?;
        for i in 0..1500 {
            fs::write(root.join(format!("src/source-file-{i}.rs")), "old")?;
        }
        let base = guarded(&w)?;
        assert!(base.index_bytes()? >= 128 * 1024);
        let path = Path::new("src/source-file-0.rs");
        let action = Action::ReadFile {
            path: path.to_owned(),
        };
        assert!(w.begin_if_changed(&action, &base)?.is_none());
        fs::write(root.join(path), "new")?;
        let patch = w
            .begin_if_changed(&action, &base)?
            .context("missing watcher capture")?;
        record(&w, &patch)?;
        assert_eq!(patch.patch_files(), Some(1));
        assert!(guarded(&w)?.reused);
        let saved = patch.source_dir(path).context("missing patch")?.join(path);
        fs::write(&saved, "bad")?;
        assert!(w.begin_guarded(&action).is_err());
        fs::write(&saved, "new")?;
        fs::write(base.data.dir.join("src/source-file-1000.rs"), "bad")?;
        assert!(w.begin_guarded(&action).is_err());
        assert_eq!(fs::read(root.join(path))?, b"new");
        assert_eq!(w.ledger().read()?.len(), 3);
        Ok(())
    }

    #[test]
    fn incremental_add_delete_reuse_fork_and_rewind() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?;
        seed_project(&root)?;
        let w = Workspace::lock(&root, false)?;
        let first = guarded(&w)?;
        let src = root.join("src/sub");
        fs::write(src.join("0"), "changed")?;
        fs::remove_file(src.join("1"))?;
        fs::write(src.join("new"), "added")?;
        let second = guarded(&w)?;
        assert_eq!(second.patch_files(), Some(2));
        assert!(second.index_bytes()? < first.index_bytes()? / 10);
        let encoded = metadata_bytes(&w.store.join("2/manifest.json"))?;
        assert!(encoded.starts_with(br#"["delta-v1","#));
        assert!(second.source_dir(Path::new("src/sub/1")).is_none());
        assert_eq!(
            second.source_dir(Path::new("src/sub/2")),
            Some(first.data.dir.as_path())
        );
        let again = guarded(&w)?;
        assert!(again.reused && again.patch_files() == Some(2));
        fs::write(src.join("0"), "latest")?;
        let third = guarded(&w)?;
        assert_eq!(fs::read_to_string(w.store.join("4/parent"))?, "1");
        assert_eq!(third.patch_files(), Some(2));
        let other = TempDir::new()?;
        let dest = other.path().canonicalize()?.join("fork");
        let saved = w.inspect(again.id)?;
        saved.fork(&dest)?;
        assert!(scan(&dest, false)? == second.tree);
        let copy = dest.with_file_name("copy");
        incremental::materialize(
            &saved.data.dir,
            saved.patch.as_ref(),
            &copy,
            &saved.tree,
            false,
        )?;
        assert!(scan(&copy, false)? == second.tree);
        fs::remove_dir_all(root.join("src"))?;
        w.rewind_to(again.id)?;
        assert!(second.current()?);
        fs::write(src.join("0"), "wrong")?;
        fs::write(src.join("4"), "edited")?;
        fs::write(src.join("1"), "readded")?;
        w.rewind_to(third.id)?;
        assert!(third.current()?);
        w.rewind_to(first.id)?;
        assert!(first.current()?);
        Ok(())
    }

    #[test]
    fn incremental_corruption_fails_before_live_changes() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?;
        seed_project(&root)?;
        let w = Workspace::lock(&root, false)?;
        let first = guarded(&w)?;
        let live = root.join("src/sub/0");
        fs::write(&live, "changed")?;
        let patch = guarded(&w)?;
        let file = w.store.join("2/patch/src/sub/0");
        fs::write(&file, "invalid")?;
        assert!(w.inspect(patch.id).is_err());
        assert!(w
            .begin_guarded(&Action::ReadFile {
                path: "src/sub/0".into()
            })
            .is_err());
        fs::write(&live, "local")?;
        assert!(w.rewind_to(patch.id).is_err());
        fs::write(&file, "changed")?;
        fs::write(first.data.dir.join("src/sub/139"), "corrupt")?;
        assert!(w.rewind_to(patch.id).is_err());
        fs::write(first.data.dir.join("src/sub/139"), "initial")?;
        fs::write(w.store.join("2/parent"), "2")?;
        assert!(w.rewind_to(patch.id).is_err());
        assert_eq!(fs::read_to_string(live)?, "local");
        assert_eq!(w.ledger().read()?.len(), 2);
        Ok(())
    }

    #[test]
    fn incremental_pending_deletion_and_structural_fallback() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?;
        seed_project(&root)?;
        let w = Workspace::lock(&root, false)?;
        guarded(&w)?;
        fs::remove_file(root.join("src/sub/1"))?;
        let pending = w.begin_guarded(&Action::ReadFile {
            path: "src/sub/0".into(),
        })?;
        assert_eq!(pending.patch_files(), Some(0));
        drop(w);
        let w = Workspace::lock(&root, false)?;
        assert_eq!(w.ledger().read()?[1].status, "interrupted");
        fs::create_dir(root.join("other"))?;
        assert!(guarded(&w)?.patch_files().is_none());
        w.rewind_to(pending.id)?;
        assert!(pending.current()?);
        for i in 2..60 {
            fs::write(root.join(format!("src/sub/{i}")), "new")?;
        }
        assert!(guarded(&w)?.patch_files().is_none());
        Ok(())
    }

    #[test]
    fn unchanged_poll_hint_cannot_hide_same_length_edit_from_sha256() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?;
        seed_project(&root)?;
        let w = Workspace::lock(&root, false)?;
        let first = guarded(&w)?;
        let before = w.watch_stamp()?;
        let file = root.join("src/sub/0");
        let mtime = file.metadata()?.modified()?;
        fs::write(&file, "changed")?;
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(mtime)?;
        assert!(w.watch_stamp()? == before);
        assert!(!first.current()?);
        assert_eq!(guarded(&w)?.patch_files(), Some(1));
        fs::write(root.join("src/sub/.env"), "restricted")?;
        assert!(w.watch_stamp().is_err());
        Ok(())
    }
    #[test]
    fn stage_only_selected_subtrees_on_clone_and_copy() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let src = root.join("src");
        fs::create_dir_all(src.join("lib/nested"))?;
        fs::create_dir_all(src.join("library"))?;
        fs::write(src.join("lib/nested/a"), "preserve")?;
        fs::write(src.join("library/b"), "ignored sibling")?;
        fs::write(src.join("file"), "single")?;
        let tree = scan(&src, false)?;
        for prefer in [false, true] {
            let dst = root.join(format!("stage-{prefer}"));
            let roots = BTreeSet::from([
                PathBuf::from("lib"),
                PathBuf::from("file"),
                PathBuf::from("added"),
            ]);
            stage_roots(&src, &dst, &tree, &roots, prefer)?;
            assert_eq!(fs::read_to_string(dst.join("lib/nested/a"))?, "preserve");
            assert_eq!(fs::read_to_string(dst.join("file"))?, "single");
            assert!(!dst.join("library").exists());
            assert!(!dst.join("added").exists());
        }
        Ok(())
    }
    #[test]
    fn nested_directory_recovery_keeps_unmodified_siblings() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let w = Workspace::lock(&root, false)?;
        let src = root.join("src");
        fs::create_dir_all(src.join("module/deep"))?;
        fs::write(src.join("module/deep/test"), "left")?;
        fs::write(src.join("other"), "right")?;
        fs::write(src.join("module-copy"), "keep this inode")?;
        #[cfg(unix)]
        let identity = src.join("module-copy").metadata()?.ino();
        let snap = w.snapshot()?;
        record(&w, &snap)?;
        fs::remove_dir_all(src.join("module"))?;
        fs::write(src.join("module"), "type changed")?;
        fs::write(src.join("other"), "edit")?;
        fs::create_dir(src.join("addition"))?;
        fs::write(root.join("extra"), "x")?;
        w.rewind_to(1)?;
        assert!(snap.current()?);
        #[cfg(unix)]
        assert_eq!(identity, src.join("module-copy").metadata()?.ino());
        Ok(())
    }
    #[test]
    fn large_file_only_restore_leaves_siblings_in_place() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let w = Workspace::lock(&root, false)?;
        let src = root.join("src");
        fs::create_dir(&src)?;
        for i in 0..132 {
            fs::write(src.join(i.to_string()), "before")?;
        }
        #[cfg(unix)]
        let identity = src.join("131").metadata()?.ino();
        let snap = w.snapshot()?;
        record(&w, &snap)?;
        for i in 0..130 {
            fs::write(src.join(i.to_string()), "after")?;
        }
        let event = w.rewind_to(1)?;
        assert_eq!(event.changed_files.len(), 130);
        assert!(snap.current()?);
        #[cfg(unix)]
        assert_eq!(identity, src.join("131").metadata()?.ino());
        Ok(())
    }
    #[test]
    fn structural_restore_checks_even_unstaged_snapshot_files() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let w = Workspace::lock(&root, false)?;
        fs::create_dir(root.join("module"))?;
        fs::write(root.join("module/lib.rs"), "original")?;
        fs::write(root.join("keep"), "trusted")?;
        let snap = w.snapshot()?;
        record(&w, &snap)?;
        fs::remove_dir_all(root.join("module"))?;
        fs::write(snap.data.dir.join("keep"), "altered")?;
        assert!(w.rewind_to(snap.id).is_err());
        assert_eq!(fs::read_to_string(root.join("keep"))?, "trusted");
        assert!(!root.join("module").exists());
        assert_eq!(w.ledger().read()?.len(), 1);
        Ok(())
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn pinned_io_rejects_symlinks_in_parent_and_leaf() -> Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        fs::create_dir(root.join("real"))?;
        fs::write(root.join("real/file"), "payload")?;
        symlink("real", root.join("alias"))?;
        symlink("real/file", root.join("leaf"))?;
        let dir = pin_dir(&root)?;
        assert!(pin_dir(&root.join("alias")).is_err());
        for path in ["alias/file", "leaf"] {
            assert!(open_relative(&dir, Path::new(path)).is_err());
        }
        let (file, meta) = open_relative(&dir, Path::new("real/file"))?;
        assert_eq!(
            stream_digest(file, meta.len())?,
            sha256(&root.join("real/file"))?
        );
        Ok(())
    }
    #[test]
    fn relative_scan_keeps_distinct_siblings_and_rejects_nested_secrets() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        for name in ["a", "b"] {
            let dir = root.join(name).join("src");
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("lib.rs"), name)?;
        }
        let before = scan(&root, true)?;
        assert_eq!(before.len(), 6);
        assert!(before[Path::new("a/src/lib.rs")] != before[Path::new("b/src/lib.rs")]);
        fs::write(root.join("b/src/.env"), "forbidden")?;
        assert!(scan(&root, true).is_err());
        Ok(())
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn large_batch_detects_corruption_outside_the_restore_set() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let w = Workspace::lock(&root, false)?;
        let src = root.join("src");
        fs::create_dir(&src)?;
        for i in 0..2049 {
            fs::write(src.join(i.to_string()), "saved")?;
        }
        let snap = w.snapshot()?;
        record(&w, &snap)?;
        if snap.cow {
            assert!(snap.private_bytes().is_some());
        }
        fs::write(src.join("0"), "local")?;
        fs::write(snap.data.dir.join("src/2048"), "other")?;
        assert!(w.rewind_to(snap.id).is_err());
        assert_eq!(fs::read_to_string(src.join("0"))?, "local");
        assert_eq!(w.ledger().read()?.len(), 1);
        Ok(())
    }
    #[test]
    fn scan_detects_same_length_edits_in_parallel() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        for i in 0..64 {
            fs::write(root.join(i.to_string()), "first")?;
        }
        let before = scan(&root, true)?;
        fs::write(root.join("31"), "later")?;
        let after = scan(&root, true)?;
        assert_eq!(changes(&before, &after), vec![PathBuf::from("31")]);
        Ok(())
    }
    #[test]
    fn streaming_scan_covers_batch_edges_and_aborts_on_worker_error() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        let mut expected = Tree::new();
        for i in 1..=2305 {
            let name = PathBuf::from(format!("file-{i}"));
            let data = i.to_string();
            fs::write(root.join(&name), &data)?;
            let m = root.join(&name).metadata()?;
            expected.insert(
                name,
                Node::File(
                    format!("{:x}", Sha256::digest(data.as_bytes())),
                    mode(&m),
                    m.len(),
                ),
            );
            if [511, 512, 513, 2047, 2048, 2049, 2305].contains(&i) {
                assert!(verify_tree(&root, ScanMode::Workspace, &expected)?);
            }
        }
        let failed = scan_batches(
            &root,
            true,
            #[cfg(unix)]
            root.metadata()?.dev(),
            |_| bail!("read error"),
        );
        assert!(failed.is_err());
        Ok(())
    }

    #[test]
    fn digest_matches_standard_vectors_and_stream_boundaries() -> Result<()> {
        let tmp = tempfile::NamedTempFile::new()?;
        let path = tmp.path().canonicalize()?;
        for (data, expected) in [
            (
                Vec::new(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc".to_vec(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                vec![b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            fs::write(&path, data)?;
            assert_eq!(sha256(&path)?, expected);
        }
        Ok(())
    }

    #[test]
    fn verification_handles_component_order_and_modified_sibling() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path().canonicalize()?;
        fs::create_dir(root.join("a"))?;
        fs::write(root.join("a/b"), "inside")?;
        fs::write(root.join("a-b"), "beside")?;
        let tree = scan(&root, true)?;
        assert!(!tree.keys().map(|p| p.as_os_str()).is_sorted());
        assert!(verify_tree(&root, ScanMode::Workspace, &tree)?);
        fs::write(root.join("a-b"), "edited")?;
        assert!(!verify_tree(&root, ScanMode::Workspace, &tree)?);
        Ok(())
    }

    #[test]
    fn unchanged_rewind_checks_review_and_payload_before_logging() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?;
        seed_project(&root)?;
        let w = Workspace::lock(&root, true)?;
        let base = guarded(&w)?;
        let p = Path::new("src/sub/0");
        fs::write(root.join(p), "changed")?;
        let snap = guarded(&w)?;
        assert!(w.rewind_reviewed(snap.id, &revision(&base.tree)?).is_err());
        let verified = w.rewind_reviewed(snap.id, &revision(&snap.tree)?)?;
        assert!(verified.changed_files.is_empty());
        assert_eq!(verified.status, "rewound");
        assert_eq!(w.ledger().read()?.len(), 3);
        assert_eq!(Workspace::pending_operation(&root, 3)?, None);
        fs::write(
            snap.source_dir(p).context("missing patch")?.join(p),
            "corrupt",
        )?;
        assert!(w.rewind_to(snap.id).is_err());
        assert_eq!(fs::read(root.join(p))?, b"changed");
        assert_eq!(w.ledger().read()?.len(), 3);
        Ok(())
    }

    #[test]
    fn mismatched_stream_length_is_rejected() -> Result<()> {
        let tmp = tempfile::NamedTempFile::new()?;
        fs::write(tmp.path(), b"data")?;
        for len in [3, 5, MAX_BYTES + 1] {
            assert!(stream_digest(File::open(tmp.path())?, len).is_err());
        }
        Ok(())
    }
    #[test]
    fn roundtrip_clone_and_fallback() -> Result<()> {
        for prefer in [true, false] {
            let temp = TempDir::new()?;
            let canonical = temp.path().canonicalize()?;
            let root = canonical.as_path();
            let w = Workspace::lock(root, false)?;
            fs::write(root.join("a"), "original")?;
            fs::create_dir(root.join("d"))?;
            fs::write(root.join("d/b"), "contents")?;
            let original = sha256(&root.join("d/b"))?;
            let s = w.capture(prefer, None)?;
            println!(
                "prefer={prefer} cow={} private={:?}",
                s.cow,
                s.private_bytes()
            );
            if !prefer {
                assert!(!s.cow)
            }
            fs::write(root.join("a"), "changed")?;
            fs::remove_file(root.join("d/b"))?;
            fs::write(root.join("junk"), "x")?;
            assert_eq!(s.diff_files()?.len(), 3);
            record(&w, &s)?;
            assert_eq!(w.rewind_to(1)?.changed_files.len(), 3);
            assert_eq!(sha256(&root.join("d/b"))?, original);
            assert!(!root.join("junk").exists());
            assert!(s.diff_files()?.is_empty());
            assert_eq!(w.ledger().read()?.len(), 2);
        }
        Ok(())
    }
    #[test]
    fn corrupt_snapshot_never_replaces_live_files() -> Result<()> {
        let t = TempDir::new()?;
        let f = t.path().join("file");
        fs::write(&f, "original")?;
        let w = Workspace::lock(t.path(), false)?;
        let s = w.snapshot()?;
        record(&w, &s)?;
        fs::write(s.data.dir.join("file"), "tampered")?;
        fs::write(&f, "valuable")?;
        assert!(w.rewind_to(1).is_err());
        assert_eq!(fs::read_to_string(f)?, "valuable");
        Ok(())
    }

    #[test]
    fn recover_interrupted_action_before_rewind() -> Result<()> {
        let t = TempDir::new()?;
        let path = t.path().join("valuable");
        fs::write(&path, "before")?;
        {
            let w = Workspace::lock(t.path(), false)?;
            w.begin(&Action::DeleteFile {
                path: "valuable".into(),
            })?;
            fs::remove_file(&path)?;
        }
        let w = Workspace::lock(t.path(), true)?;
        assert_eq!(w.ledger().read()?[0].status, "interrupted");
        w.rewind_to(1)?;
        assert_eq!(fs::read_to_string(path)?, "before");
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn rewind_never_follows_replaced_directory() -> Result<()> {
        use std::os::unix::fs::symlink;
        let t = TempDir::new()?;
        let other = TempDir::new()?;
        let dir = t.path().join("src");
        let external = other.path().join("file");
        fs::create_dir(&dir)?;
        fs::write(dir.join("file"), "safe")?;
        fs::write(&external, "external")?;
        let w = Workspace::lock(t.path(), false)?;
        let s = w.snapshot()?;
        record(&w, &s)?;
        fs::remove_dir_all(&dir)?;
        symlink(other.path(), &dir)?;
        w.rewind_to(1)?;
        assert_eq!(fs::read_to_string(external)?, "external");
        assert_eq!(fs::read_to_string(dir.join("file"))?, "safe");
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn symlinked_metadata_rejected() -> Result<()> {
        let t = TempDir::new()?;
        let other = TempDir::new()?;
        std::os::unix::fs::symlink(other.path(), t.path().join(".ghostos"))?;
        assert!(Workspace::lock(t.path(), false).is_err());
        assert_eq!(fs::read_dir(other.path())?.count(), 0);
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn releasing_lease_does_not_wait_for_inherited_descriptors() -> Result<()> {
        let tmp = TempDir::new()?;
        let w = Workspace::lock(tmp.path(), true)?;
        let inherited_lease = w.lease.try_clone()?;
        let inherited_interrupt = w.interrupt.try_clone()?;
        assert!(Workspace::lock(tmp.path(), false).is_err());
        drop(w);
        let next = Workspace::lock(tmp.path(), false)?;
        assert!(!next.interrupted());
        assert!(Workspace::lock(tmp.path(), false).is_err());
        drop((inherited_lease, inherited_interrupt));
        assert!(Workspace::lock(tmp.path(), false).is_err());
        Ok(())
    }
    #[test]
    fn rewind_signals_exclusive_lease_owner() -> Result<()> {
        let t = TempDir::new()?;
        let w = Workspace::lock(t.path(), false)?;
        let root = t.path().to_owned();
        let worker = std::thread::spawn(move || Workspace::lock(&root, true));
        let start = Instant::now();
        while !w.interrupted() {
            ensure!(
                start.elapsed() < std::time::Duration::from_secs(3),
                "no cancellation"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(w);
        let _guard = worker
            .join()
            .map_err(|_| anyhow::anyhow!("rewind failed"))??;
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn structural_restore_preserves_unrelated_roots() -> Result<()> {
        let tmp = TempDir::new()?;
        let root = tmp.path();
        let w = Workspace::lock(root, false)?;
        let untouched = root.join("keep");
        fs::write(&untouched, "unchanged")?;
        let identity = untouched.metadata()?.ino();
        fs::create_dir(root.join("empty"))?;
        let snap = w.snapshot()?;
        record(&w, &snap)?;
        fs::remove_dir(root.join("empty"))?;
        fs::create_dir(root.join("other"))?;
        let changed = snap.diff_files()?;
        assert_eq!(
            changed,
            vec![PathBuf::from("empty"), PathBuf::from("other")]
        );
        w.rewind_to(1)?;
        assert!(root.join("empty").is_dir() && !root.join("other").exists());
        assert_eq!(identity, untouched.metadata()?.ino());
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn sparse_restore_preserves_untouched_inode() -> Result<()> {
        let t = TempDir::new()?;
        let root = t.path();
        let unchanged = root.join("untouched");
        fs::write(&unchanged, "preserve inode")?;
        let identity = unchanged.metadata()?.ino();
        fs::write(root.join("changed"), "before")?;
        let w = Workspace::lock(root, false)?;
        let s = w.snapshot()?;
        record(&w, &s)?;
        fs::write(root.join("changed"), "after")?;
        w.rewind_to(1)?;
        assert_eq!(identity, unchanged.metadata()?.ino());
        assert_eq!(fs::read_to_string(root.join("changed"))?, "before");
        Ok(())
    }
    #[test]
    fn reuse_validates_data_and_recovers_independent_steps() -> Result<()> {
        let t = TempDir::new()?;
        let path = t.path().join("x");
        fs::write(&path, "before")?;
        let w = Workspace::lock(t.path(), false)?;
        let a = Action::ReadFile { path: "x".into() };
        let first = w.begin_guarded(&a)?;
        record(&w, &first)?;
        let second = w.begin_guarded(&a)?;
        record(&w, &second)?;
        assert!(second.reused && !second.cow);
        let third = w.begin_guarded(&a)?;
        record(&w, &third)?;
        assert_eq!(third.data.dir, first.data.dir);
        fs::write(&path, "now")?;
        w.rewind_to(3)?;
        assert_eq!(fs::read_to_string(&path)?, "before");
        fs::write(first.data.dir.join("x"), "damaged")?;
        assert!(w.begin_guarded(&a).is_err());
        assert!(w.rewind_to(2).is_err());
        assert_eq!(fs::read_to_string(&path)?, "before");
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn rejects_huge_or_insecure_state() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let t = TempDir::new()?;
        let path = t.path().join("large");
        File::create(&path)?.set_len(MAX_BYTES + 1)?;
        let w = Workspace::lock(t.path(), false)?;
        assert!(w.snapshot().is_err());
        drop(w);
        fs::set_permissions(t.path().join(".ghostos"), fs::Permissions::from_mode(0o755))?;
        assert!(Workspace::lock(t.path(), false).is_err());
        Ok(())
    }
    #[test]
    fn never_overwrite_racing_file() -> Result<()> {
        let t = TempDir::new()?;
        let src = t.path().join("source");
        let dest = t.path().join("dest");
        fs::write(&src, "a")?;
        fs::write(&dest, "b")?;
        assert!(move_exclusive(&src, &dest).is_err());
        assert_eq!(fs::read_to_string(dest)?, "b");
        Ok(())
    }
}
