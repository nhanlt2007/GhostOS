//! Locked, verified checkpoints and workspace recovery.
use anyhow::{bail, ensure, Context, Result};
use ghost_core::{directory, internal_file, now, private_dir, Action, StateLedger, StepRecord};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use tempfile::TempDir;

#[cfg(target_os = "macos")]
fn attr(path: &Path, bit: u32) -> Option<u64> {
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
        libc::getattrlist(
            name.as_ptr(),
            (&raw mut list).cast(),
            buf.as_mut_ptr().cast(),
            32,
            libc::FSOPT_ATTR_CMN_EXTENDED | libc::FSOPT_NOFOLLOW,
        )
    };
    (rc == 0 && buf[0] == 32 && buf[5] & bit != 0).then(|| (buf[7] as u64) << 32 | buf[6] as u64)
}
#[cfg(target_os = "macos")]
fn cloned(src: &Path, dst: &Path) -> bool {
    attr(src, libc::ATTR_CMNEXT_CLONEID)
        .is_some_and(|id| id != 0 && Some(id) == attr(dst, libc::ATTR_CMNEXT_CLONEID))
}
#[cfg(not(target_os = "macos"))]
fn cloned(_: &Path, _: &Path) -> bool {
    false
}

/// SHA-256 of a regular file, streamed without following the final symlink.
pub fn sha256(path: &Path) -> Result<String> {
    #[cfg(target_os = "macos")]
    let flags = libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK;
    #[cfg(not(target_os = "macos"))]
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let f = File::options().read(true).custom_flags(flags).open(path)?;
    ensure!(f.metadata()?.is_file(), "not a file");
    stream_digest(f)
}
fn stream_digest(mut f: File) -> Result<String> {
    let mut hash = Sha256::new();
    let count = io::copy(&mut (&mut f).take(MAX_BYTES + 1), &mut hash)?;
    ensure!(count <= MAX_BYTES, "file exceeds snapshot limit");
    Ok(format!("{:x}", hash.finalize()))
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum Node {
    File(String, u32, u64),
    Dir(u32),
    Link(PathBuf),
}
type Tree = BTreeMap<PathBuf, Node>;
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_NODES: usize = 50_000;
const MAX_INDEX: usize = 16 * 1024 * 1024;
const MAX_SNAPSHOTS: usize = 256;
const WORKERS: usize = 6;
fn parallel<T: Send>(items: &mut [T], f: impl Fn(&mut T) -> Result<()> + Sync) -> Result<()> {
    if items.len() < 96 {
        return items.iter_mut().try_for_each(f);
    }
    std::thread::scope(|scope| {
        let batch = items.len().div_ceil(WORKERS);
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
fn add_size(total: &mut u64, size: u64) -> Result<()> {
    *total = total.checked_add(size).context("size overflow")?;
    ensure!(*total <= MAX_BYTES, "snapshot limit is 2 GiB");
    Ok(())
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
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_data()?;
    Ok(())
}
fn entries(root: &Path, workspace: bool) -> Result<Vec<PathBuf>> {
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
        paths.push(item.path());
    }
    Ok(paths)
}
fn scan(root: &Path, workspace: bool) -> Result<Tree> {
    directory(root, false)?;
    let dev = root.metadata()?.dev();
    let mut stack = entries(root, workspace)?;
    let mut nodes = Vec::new();
    let mut total = 0;
    let mut names = 0;
    while let Some(p) = stack.pop() {
        let m = p.symlink_metadata()?;
        ensure!(m.dev() == dev, "nested mount refused");
        let mode = m.mode() & 0o7777;
        let rel = p.strip_prefix(root)?.to_owned();
        ensure!(rel.to_str().is_some(), "non-UTF8 path");
        if workspace {
            ensure!(
                !ghost_core::reserved(&rel),
                "restricted entry found. Choose a clean project workspace"
            );
        }
        let node = if m.is_symlink() {
            let link = fs::read_link(&p)?;
            names += link.as_os_str().len();
            Node::Link(link)
        } else if m.is_dir() {
            for child in fs::read_dir(&p)? {
                ensure!(
                    nodes.len() + stack.len() + 1 < MAX_NODES,
                    "too many entries"
                );
                stack.push(child?.path());
            }
            Node::Dir(mode)
        } else if m.is_file() {
            add_size(&mut total, m.len())?;
            Node::File(String::new(), mode, m.len())
        } else {
            bail!("unsupported special file: {}", p.display())
        };
        names += rel.as_os_str().len();
        ensure!(names <= MAX_INDEX / 2, "path budget exceeded");
        nodes.push((rel, node));
    }
    parallel(&mut nodes, |(p, n)| {
        if let Node::File(hash, _, _) = n {
            *hash = sha256(&root.join(p))?;
        }
        Ok(())
    })?;
    Ok(nodes.into_iter().collect())
}
fn changes(a: &Tree, b: &Tree) -> Vec<PathBuf> {
    a.keys()
        .chain(b.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|k| {
            a.get(*k) != b.get(*k)
                && !matches!(
                    (a.get(*k), b.get(*k)),
                    (Some(Node::Dir(_)), None) | (None, Some(Node::Dir(_)))
                )
        })
        .cloned()
        .collect()
}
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
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(src.as_os_str().as_bytes())?;
    let b = CString::new(dst.as_os_str().as_bytes())?;
    // Darwin sys/clonefile.h: CLONE_NOFOLLOW | CLONE_ACL | CLONE_NOFOLLOW_ANY.
    if unsafe { libc::clonefile(a.as_ptr(), b.as_ptr(), 0x0001 | 0x0004 | 0x0008) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn clone_tree(src: &Path, dst: &Path, tree: &Tree) -> Result<()> {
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
            Node::File(..) => files.push(p),
        }
    }
    if files.is_empty() {
        let seed = tempfile::NamedTempFile::new_in(dst.parent().context("missing parent")?)?;
        let probe = tempfile::tempdir_in(dst.parent().context("missing parent")?)?;
        fs::write(seed.path(), [0; 4096])?;
        let target = probe.path().join("clone");
        native_clone(seed.path(), &target)?;
        ensure!(cloned(seed.path(), &target), "no APFS clone support");
    }
    parallel(&mut files, |p| {
        let from = src.join(*p);
        let to = dst.join(*p);
        native_clone(&from, &to)?;
        if matches!(tree.get(*p),Some(Node::File(_,_,size)) if *size>0) {
            ensure!(cloned(&from, &to), "clone identity mismatch");
        }
        Ok(())
    })?;
    for (p, mode) in dirs.into_iter().rev() {
        fs::set_permissions(dst.join(p), fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}
fn replicate(
    src: &Path,
    dst: &Path,
    tree: &Tree,
    workspace: bool,
    prefer_clone: bool,
) -> Result<bool> {
    fs::create_dir(dst)?;
    #[cfg(target_os = "macos")]
    let cow = prefer_clone && clone_tree(src, dst, tree).is_ok();
    #[cfg(not(target_os = "macos"))]
    let cow = false;
    if !cow {
        if prefer_clone {
            fs::remove_dir_all(dst)?;
            fs::create_dir(dst)?;
        }
        cp(&entries(src, workspace)?, dst, false)?;
    }
    ensure!(scan(dst, false)? == *tree, "copy verification failed");
    Ok(cow)
}
// On macOS refuse symlinks in every parent and never clobber a racing writer.
#[cfg(target_os = "macos")]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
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
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}
#[cfg(not(target_os = "macos"))]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    ensure!(to.symlink_metadata().is_err(), "destination exists");
    fs::rename(from, to)?;
    Ok(())
}
// A sparse rollback is safe only if every directory and symlink is unchanged.
fn sparse_eligible(expected: &Tree, current: &Tree, changed: usize) -> bool {
    changed <= 128
        && [(expected, current), (current, expected)]
            .into_iter()
            .all(|(a, b)| {
                a.iter()
                    .all(|(p, n)| matches!(n, Node::File(..)) || b.get(p) == Some(n))
            })
}
fn stage_files(
    src: &Path,
    staged: &Path,
    old: &Path,
    expected: &Tree,
    changed: &[PathBuf],
) -> Result<()> {
    fs::create_dir(staged)?;
    let mut batches: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for p in changed {
        let parent = p.parent().context("invalid relative path")?;
        fs::create_dir_all(old.join(parent))?;
        if expected.contains_key(p) {
            batches
                .entry(staged.join(parent))
                .or_default()
                .push(src.join(p));
        }
    }
    for (dest, paths) in batches {
        fs::create_dir_all(&dest)?;
        #[cfg(target_os = "macos")]
        {
            for path in paths {
                let target = dest.join(path.file_name().context("missing file")?);
                if native_clone(&path, &target).is_err() {
                    cp(&[path], &dest, false)?;
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        cp(&paths, &dest, false)?;
    }
    for p in changed {
        if let Some(Node::File(hash, _, _)) = expected.get(p) {
            ensure!(sha256(&staged.join(p))? == *hash, "staged digest mismatch");
        }
    }
    Ok(())
}
/// A verified, immutable pre-action checkpoint.
pub struct Snapshot {
    /// Sequence number of the protected action.
    pub id: u64,
    /// True only after comparing native clone identifiers.
    pub cow: bool,
    /// This guarded checkpoint reuses a byte-identical, freshly verified data tree.
    pub reused: bool,
    /// SHA-256 of the serialized tree.
    pub digest: String,
    tree: Tree,
    root: PathBuf,
    data: PathBuf,
}
impl Snapshot {
    /// Added, modified and removed relative file names.
    pub fn diff_files(&self) -> Result<Vec<PathBuf>> {
        Ok(changes(&self.tree, &scan(&self.root, true)?))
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
            self.tree
                .iter()
                .filter(|(_, n)| matches!(n, Node::File(..)))
                .map(|(p, _)| attr(&self.data.join(p), libc::ATTR_CMNEXT_PRIVATESIZE))
                .sum()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
    /// Serialized index overhead in bytes.
    pub fn index_bytes(&self) -> Result<u64> {
        Ok(self.data.with_file_name("manifest.json").metadata()?.len())
    }
}
/// Exclusive workspace lease. A pending rewind requests cancellation from the active PTY owner.
pub struct Workspace {
    root: PathBuf,
    store: PathBuf,
    _lease: File,
    interrupt: File,
    rewinding: bool,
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
        private_dir(&store, true)?;
        let interrupt = internal_file(&meta.join("interrupt.lock"), true)?;
        let lease = internal_file(&meta.join("workspace.lock"), true)?;
        if rewinding {
            interrupt.lock()?;
            lease.lock()?
        } else {
            lease.try_lock().context("workspace busy")?
        }
        let w = Self {
            root,
            store,
            _lease: lease,
            interrupt,
            rewinding,
        };
        w.recover_pending()?;
        Ok(w)
    }
    /// Check whether a different process has requested rollback.
    pub fn interrupted(&self) -> bool {
        if self.rewinding {
            return false;
        }
        if self.interrupt.try_lock_shared().is_err() {
            return true;
        }
        self.interrupt.unlock().is_err()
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
        self.capture_impl(true, Some(action), true)
    }
    fn snapshot_data(&self, id: u64) -> Result<PathBuf> {
        let dir = self.store.join(id.to_string());
        private_dir(&dir, false)?;
        let reference = dir.join("base");
        if !reference.try_exists()? {
            return Ok(dir.join("data"));
        }
        let base: u64 = serde_json::from_slice(&metadata_bytes(&reference)?)?;
        ensure!(base > 0 && base < id, "invalid checkpoint reference");
        let dir = self.store.join(base.to_string());
        private_dir(&dir, false)?;
        // References point directly to a full checkpoint, never another reference.
        let data = dir.join("data");
        directory(&data, false)?;
        Ok(data)
    }
    fn recover_pending(&self) -> Result<()> {
        let log = self.ledger();
        let id = log.read()?.len() as u64 + 1;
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
        ensure!(
            sha256(&path)? == event.manifest_sha256,
            "pending manifest corrupted"
        );
        let tree: Tree = serde_json::from_slice(&metadata_bytes(&path)?)?;
        ensure!(
            scan(&self.snapshot_data(id)?, false)? == tree,
            "pending backup corrupted"
        );
        event.changed_files = changes(&tree, &scan(&self.root, true)?);
        log.append(event)?;
        Ok(())
    }
    fn capture(&self, prefer_clone: bool, action: Option<&Action>) -> Result<Snapshot> {
        self.capture_impl(prefer_clone, action, false)
    }
    fn capture_impl(
        &self,
        prefer_clone: bool,
        action: Option<&Action>,
        dedup: bool,
    ) -> Result<Snapshot> {
        private_dir(&self.root.join(".ghostos"), false)?;
        private_dir(&self.store, false)?;
        ensure!(
            fs::read_dir(&self.store)?.take(MAX_SNAPSHOTS).count() < MAX_SNAPSHOTS,
            "snapshot limit reached (256). Archive the project and history together."
        );
        let history = self.ledger().read()?;
        let id = history.len() as u64 + 1;
        let dest = self.store.join(id.to_string());
        ensure!(
            !dest.try_exists()?,
            "uncommitted snapshot {} exists, inspect before retrying",
            dest.display()
        );
        let tree = scan(&self.root, true)?;
        let temp = TempDir::new_in(&self.store)?;
        fs::set_permissions(
            temp.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let bytes = serde_json::to_vec(&tree)?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let previous = if dedup {
            history
                .iter()
                .rev()
                .find(|r| r.action.is_some() && r.manifest_sha256 == digest)
        } else {
            None
        };
        let mut data = dest.join("data");
        let cow = if let Some(record) = previous {
            data = self.snapshot_data(record.snapshot_id)?;
            ensure!(
                scan(&data, false)? == tree,
                "matching checkpoint failed verification"
            );
            let base = data
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .context("invalid base")?
                .parse::<u64>()?;
            save_meta(&temp.path().join("base"), &serde_json::to_vec(&base)?)?;
            false
        } else {
            replicate(
                &self.root,
                &temp.path().join("data"),
                &tree,
                true,
                prefer_clone,
            )?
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
                status: "interrupted".into(),
            };
            save_meta(
                &temp.path().join("intent.json"),
                &serde_json::to_vec(&event)?,
            )?;
        }
        move_exclusive(temp.path(), &dest)?;
        Ok(Snapshot {
            id,
            cow,
            digest,
            tree,
            root: self.root.clone(),
            data,
            reused: previous.is_some(),
        })
    }
    /// Restore the pre-step tree and record the verified rollback.
    pub fn rewind_to(&self, id: u64) -> Result<StepRecord> {
        let start = Instant::now();
        let log = self.ledger();
        let records = log.read()?;
        let origin = records
            .iter()
            .find(|s| s.step_id == id && s.snapshot_id == id && s.action.is_some())
            .context("unknown action step")?;
        private_dir(&self.store, false)?;
        let dir = self.store.join(id.to_string());
        private_dir(&dir, false)?;
        let bytes = metadata_bytes(&dir.join("manifest.json"))?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == origin.manifest_sha256,
            "manifest digest mismatch"
        );
        let expected: Tree = serde_json::from_slice(&bytes)?;
        let src = self.snapshot_data(id)?;
        let before = std::thread::scope(|scope| -> Result<Tree> {
            let handle = scope.spawn(|| scan(&src, false));
            let live = scan(&self.root, true)?;
            ensure!(
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("snapshot reader failed"))??
                    == expected,
                "snapshot SHA-256 mismatch"
            );
            Ok(live)
        })?;
        let changed_files = changes(&expected, &before);
        let temp = TempDir::new_in(&self.store)?;
        fs::set_permissions(
            temp.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let staged = temp.path().join("new");
        let old = temp.path().join("old");
        fs::create_dir(&old)?;
        let sparse = sparse_eligible(&expected, &before, changed_files.len());
        if sparse {
            stage_files(&src, &staged, &old, &expected, &changed_files)?;
        } else {
            replicate(&src, &staged, &expected, false, true)?;
        }
        // Preserve the pre-rewind tree until verification AND ledger commit succeed.
        let transaction = temp.keep();
        let mut moves = Vec::new();
        let result = (|| -> Result<()> {
            for (from, to, working) in [(&self.root, &old, true), (&staged, &self.root, false)] {
                let paths = if sparse {
                    let tree = if working { &before } else { &expected };
                    changed_files
                        .iter()
                        .filter(|p| tree.contains_key(*p))
                        .map(|p| from.join(p))
                        .collect()
                } else {
                    entries(from, working)?
                };
                for p in paths {
                    let dest = to.join(p.strip_prefix(from)?);
                    move_exclusive(&p, &dest)?;
                    moves.push((p, dest));
                }
            }
            ensure!(
                scan(&self.root, true)? == expected,
                "restored SHA-256 mismatch"
            );
            Ok(())
        })();
        if let Err(err) = result {
            for (from, to) in moves.into_iter().rev() {
                if move_exclusive(&to, &from).is_err() {
                    bail!(
                        "{err}; manual recovery required at {}",
                        transaction.display()
                    )
                }
            }
            fs::remove_dir_all(&transaction)?;
            return Err(err);
        }
        let event = StepRecord {
            step_id: records.len() as u64 + 1,
            timestamp: now()?,
            action: None,
            snapshot_id: id,
            manifest_sha256: origin.manifest_sha256.clone(),
            changed_files,
            spawned_pids: vec![],
            exit_code: Some(0),
            latency_ms: start.elapsed().as_millis(),
            status: "rewound".into(),
        };
        log.append(event.clone()).with_context(|| {
            format!(
                "workspace restored but ledger commit failed, prior data preserved at {}",
                transaction.display()
            )
        })?;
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
            status: "ok".into(),
        })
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
        fs::write(s.data.join("file"), "tampered")?;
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
    fn symlinked_metadata_rejected() -> Result<()> {
        let t = TempDir::new()?;
        let other = TempDir::new()?;
        std::os::unix::fs::symlink(other.path(), t.path().join(".ghostos"))?;
        assert!(Workspace::lock(t.path(), false).is_err());
        assert_eq!(fs::read_dir(other.path())?.count(), 0);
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
            ensure!(start.elapsed().as_secs() < 3, "no cancellation");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(w);
        let _guard = worker
            .join()
            .map_err(|_| anyhow::anyhow!("rewind failed"))??;
        Ok(())
    }

    #[test]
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
        assert_eq!(third.data, first.data);
        fs::write(&path, "now")?;
        w.rewind_to(3)?;
        assert_eq!(fs::read_to_string(&path)?, "before");
        fs::write(first.data.join("x"), "damaged")?;
        assert!(w.begin_guarded(&a).is_err());
        assert!(w.rewind_to(2).is_err());
        assert_eq!(fs::read_to_string(&path)?, "before");
        Ok(())
    }
    #[test]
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
