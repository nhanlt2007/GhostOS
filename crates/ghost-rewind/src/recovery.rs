//! Fence interrupted multi-path rewinds. A marker carries only sequence numbers.
//! It never supplies paths to delete, rename, or follow on restart.
use super::*;

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

impl Workspace {
    /// Read-only observation for status. A pending publication may still be
    /// active. Do not acquire a workspace lease or replay an intent here.
    pub fn pending_operation(root: &Path, committed: usize) -> Result<Option<&'static str>> {
        let meta = root.join(".ghostos");
        if !exists(&meta)? {
            return Ok(None);
        }
        private_dir(&meta, false)?;
        if exists(&meta.join("rewind.pending"))? {
            return Ok(Some("rewind"));
        }
        let store = meta.join("snapshots");
        if exists(&store)? {
            private_dir(&store, false)?;
            if exists(&store.join((committed + 1).to_string()))? {
                return Ok(Some("checkpoint"));
            }
        }
        Ok(None)
    }

    fn marker(&self) -> PathBuf {
        self.root.join(".ghostos/rewind.pending")
    }

    pub(super) fn interrupted_rewind(&self) -> Result<Option<u64>> {
        let marker = self.marker();
        match marker.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => {
                other?;
            }
        }
        let (sequence, target): (u64, u64) = serde_json::from_slice(&metadata_bytes(&marker)?)?;
        let rows = self.ledger().read()?;
        ensure!(
            target > 0
                && target < sequence
                && sequence <= rows.len() as u64 + 1
                && rows
                    .iter()
                    .any(|r| r.step_id == target && r.action.is_some() && r.snapshot_id == target),
            "invalid pending rewind"
        );
        if let Some(record) = rows.iter().find(|r| r.step_id == sequence) {
            ensure!(
                record.action.is_none()
                    && record.snapshot_id == target
                    && record.status == "rewound",
                "unexpected ledger record for pending rewind"
            );
            // The ledger was committed before the process died. Never replay
            // it over edits made later or delete the abandoned transaction.
            self.clear_marker()?;
            return Ok(None);
        }
        Ok(Some(target))
    }

    #[cfg(unix)]
    pub(super) fn sync_live_parents(
        &self,
        roots: &BTreeSet<PathBuf>,
        expected: &Tree,
        retry: bool,
    ) -> Result<()> {
        if retry {
            // The original move set may have been partly persisted. The
            // marker intentionally contains no paths to trust after restart.
            for (path, node) in expected.iter().rev() {
                if matches!(node, Node::Dir(_)) {
                    ghost_core::sync_directory(&self.root.join(path))?;
                }
            }
            return ghost_core::sync_directory(&self.root);
        }
        let parents: BTreeSet<_> = roots.iter().filter_map(|p| p.parent()).collect();
        for parent in parents.into_iter().rev() {
            ghost_core::sync_directory(&self.root.join(parent))?;
        }
        Ok(())
    }

    pub(super) fn start_rewind(&self, staging: &Path, sequence: u64, target: u64) -> Result<()> {
        let path = staging.join("rewind.json");
        save_meta(&path, &serde_json::to_vec(&(sequence, target))?)?;
        move_exclusive(&path, &self.marker())?;
        ghost_core::sync_directory(&self.root.join(".ghostos"))
            .context("rewind marker published but directory sync failed")
    }

    pub(super) fn clear_marker(&self) -> Result<()> {
        fs::remove_file(self.marker())?;
        ghost_core::sync_directory(&self.root.join(".ghostos"))
            .context("rewind marker removed but directory sync failed")
    }
}

#[cfg(test)]
pub(super) fn pause_for_kill(point: &str) {
    if std::env::var("GHOST_TEST_PAUSE").as_deref() != Ok(point) {
        return;
    }
    // Only compiled in the library test harness. The parent kills this
    // subprocess after observing the marker. Bound orphan lifetime on errors.
    if let Some(signal) = std::env::var_os("GHOST_TEST_READY") {
        if fs::write(signal, point).is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Command, Stdio},
        time::Duration,
    };

    #[test]
    fn child() -> Result<()> {
        let Some(root) = std::env::var_os("GHOST_TEST_ROOT") else {
            return Ok(());
        };
        let w = Workspace::lock(Path::new(&root), true)?;
        if std::env::var("GHOST_TEST_PAUSE")? == "published" {
            w.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        } else {
            let step = std::env::var("GHOST_TEST_STEP").unwrap_or_else(|_| "1".into());
            w.rewind_to(step.parse()?)?;
        }
        bail!("child resumed unexpectedly")
    }

    fn kill_at(root: &Path, point: &str) -> Result<()> {
        let signal = root.with_file_name("ready");
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "recovery::tests::child", "--nocapture"])
            .env("GHOST_TEST_PAUSE", point)
            .env("GHOST_TEST_ROOT", root)
            .env("GHOST_TEST_READY", &signal)
            .stdout(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        while !signal.is_file() && start.elapsed() < Duration::from_secs(12) {
            ensure!(child.try_wait()?.is_none(), "child exited before {point}");
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill()?;
        let status = child.wait()?;
        ensure!(
            !status.success() && signal.is_file(),
            "failed to interrupt {point}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(libc::SIGKILL));
        }
        Ok(())
    }

    fn project() -> Result<(TempDir, PathBuf)> {
        let t = TempDir::new()?;
        let root = t.path().canonicalize()?.join("repo");
        fs::create_dir(&root)?;
        for path in ["a", "b"] {
            fs::write(root.join(path), "original")?;
        }
        Ok((t, root))
    }

    #[test]
    fn invalid_marker_cannot_trigger_recovery_or_hide_later_edits() -> Result<()> {
        let (_t, root) = project()?;
        let w = Workspace::lock(&root, false)?;
        let marker = w.marker();
        w.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        drop(w);
        drop(Workspace::lock(&root, false)?);
        fs::write(root.join("a"), "later")?;
        save_meta(&marker, b"[2,2]")?;
        for (bad, rewinding) in [(b"[2,2]", true), (b"[3,1]", false)] {
            fs::write(&marker, bad)?;
            let error = Workspace::lock(&root, rewinding)
                .err()
                .context("invalid marker accepted")?;
            assert!(
                error.to_string().contains("invalid pending rewind"),
                "{error:#}"
            );
        }
        fs::write(&marker, b"[2,")?;
        assert!(Workspace::lock(&root, true).is_err());
        assert_eq!(fs::read(root.join("a"))?, b"later");
        Ok(())
    }

    #[test]
    fn killed_after_publish_recovers_once() -> Result<()> {
        let (_t, root) = project()?;
        kill_at(&root, "published")?;
        fs::write(root.join("a"), "after")?;
        for _ in 0..2 {
            let w = Workspace::lock(&root, false)?;
            let log = w.ledger().read()?;
            assert_eq!(log.len(), 1);
            assert_eq!(log[0].status, "interrupted");
            assert_eq!(log[0].changed_files, [PathBuf::from("a")]);
        }
        Workspace::lock(&root, true)?.rewind_to(1)?;
        assert_eq!(fs::read(root.join("a"))?, b"original");
        Ok(())
    }

    #[test]
    fn killed_mid_move_requires_explicit_retry_and_preserves_prior_files() -> Result<()> {
        let (_t, root) = project()?;
        // Recover a published but unfinished action to seed the ledger.
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        for path in ["a", "b"] {
            fs::write(root.join(path), "edited")?;
        }
        kill_at(&root, "first-move")?;
        assert!(!root.join("a").exists());
        assert!(Workspace::lock(&root, false).is_err());
        let w = Workspace::lock(&root, true)?;
        assert!(w.rewind_to(2).is_err());
        assert!(w.rewind_reviewed(1, "unreviewed").is_err());
        assert_eq!(fs::read(root.join("b"))?, b"edited");
        w.rewind_to(1)?;
        assert!(w.inspect(1)?.current()?);
        assert_eq!(w.ledger().read()?.len(), 2);
        assert!(fs::read_dir(&w.store)?
            .flatten()
            .any(|d| fs::read(d.path().join("old/a")).is_ok_and(|bytes| bytes == b"edited")));
        drop(w);
        Workspace::lock(&root, false)?;
        Ok(())
    }

    #[test]
    fn retry_with_no_remaining_moves_still_finishes_transaction() -> Result<()> {
        let (_t, root) = project()?;
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        fs::write(root.join("a"), "edited")?;
        kill_at(&root, "before-sync")?;
        assert_eq!(fs::read(root.join("a"))?, b"original");
        assert!(Workspace::lock(&root, false).is_err());
        let w = Workspace::lock(&root, true)?;
        assert!(w.rewind_to(1)?.changed_files.is_empty());
        assert!(!w.marker().exists());
        drop(w);
        assert_eq!(Workspace::lock(&root, false)?.ledger().read()?.len(), 2);
        Ok(())
    }

    #[test]
    fn killed_after_commit_never_replays_over_later_edits() -> Result<()> {
        let (_t, root) = project()?;
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        fs::write(root.join("a"), "edited")?;
        kill_at(&root, "committed")?;
        assert_eq!(fs::read(root.join("a"))?, b"original");
        fs::write(root.join("a"), "later")?;
        let w = Workspace::lock(&root, false)?;
        assert_eq!(w.ledger().read()?.len(), 2);
        assert!(!w.marker().exists());
        assert_eq!(fs::read(root.join("a"))?, b"later");
        Ok(())
    }
    // Simulate writeback loss in a disposable project only. Killing the
    // child alone would leave all dirty directory entries in the OS cache.
    #[test]
    fn power_loss_partial_directory_writeback() -> Result<()> {
        let (_t, root) = project()?;
        let total = if std::env::var_os("GHOST_TEST_LARGE").is_some() {
            10_000
        } else {
            600
        };
        let src = root.join("src");
        fs::create_dir(&src)?;
        for i in 2..total {
            fs::write(src.join(i.to_string()), format!("source {i}"))?;
        }
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        drop(Workspace::lock(&root, false)?);
        fs::write(root.join("a"), "edited")?;
        fs::remove_file(root.join("b"))?;
        fs::write(src.join("2"), "changed")?;
        fs::write(src.join("extra"), "new")?;
        kill_at(&root, "before-sync")?;
        let store = root.join(".ghostos/snapshots");
        let old = fs::read_dir(&store)?
            .filter_map(Result::ok)
            .map(|e| e.path().join("old"))
            .find(|p| p.join("a").is_file())
            .context("missing pre-rewind files")?;
        assert_eq!(fs::read(root.join("a"))?, b"original");
        assert_eq!(fs::read(root.join("b"))?, b"original");
        // Only src made it to disk. Reconstruct the prior root entries
        // from the actual displaced inode and missing file.
        fs::remove_file(root.join("a"))?;
        fs::rename(old.join("a"), root.join("a"))?;
        fs::remove_file(root.join("b"))?;
        assert_eq!(fs::read(src.join("2"))?, b"source 2");
        assert!(!src.join("extra").exists());
        assert_eq!(Workspace::pending_operation(&root, 1)?, Some("rewind"));
        assert!(Workspace::lock(&root, false).is_err());
        let w = Workspace::lock(&root, true)?;
        assert_eq!(w.ledger().read()?.len(), 1);
        assert!(w.rewind_to(2).is_err());
        assert_eq!(fs::read(root.join("a"))?, b"edited");
        let start = Instant::now();
        let record = w.rewind_to(1)?;
        eprintln!(
            "power recovery {total} files {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.
        );
        assert_eq!(
            record.changed_files,
            [PathBuf::from("a"), PathBuf::from("b")]
        );
        assert_eq!(fs::read(root.join("a"))?, b"original");
        assert_eq!(fs::read(root.join("b"))?, b"original");
        assert_eq!(fs::read_dir(&src)?.count(), total - 2);
        for i in 2..total {
            assert_eq!(
                fs::read(src.join(i.to_string()))?,
                format!("source {i}").as_bytes()
            );
        }
        assert_eq!(fs::read(old.join("src/2"))?, b"changed");
        assert_eq!(fs::read(old.join("src/extra"))?, b"new");
        drop(w);
        let w = Workspace::lock(&root, false)?;
        assert_eq!(w.ledger().read()?.len(), 2);
        assert!(!w.marker().exists());
        Ok(())
    }

    #[test]
    fn power_loss_torn_incremental_payload_blocks_publication() -> Result<()> {
        let (_t, root) = project()?;
        for i in 0..140 {
            fs::write(root.join(i.to_string()), "unchanged")?;
        }
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        drop(Workspace::lock(&root, false)?);
        fs::write(root.join("a"), "new version")?;
        let ledger = root.join(".ghostos/ledger.jsonl");
        let committed = fs::read(&ledger)?;
        kill_at(&root, "published")?;
        let patch = root.join(".ghostos/snapshots/2/patch/a");
        assert_eq!(fs::read(&patch)?, b"new version");
        File::options().write(true).open(&patch)?.set_len(3)?;
        for retry in [false, true] {
            let err = Workspace::lock(&root, retry)
                .err()
                .context("torn patch accepted")?;
            assert!(
                err.to_string().contains("pending backup corrupted"),
                "{err:#}"
            );
            assert_eq!(fs::read(&ledger)?, committed);
            assert_eq!(fs::read(root.join("a"))?, b"new version");
        }
        assert_eq!(Workspace::pending_operation(&root, 1)?, Some("checkpoint"));
        Ok(())
    }

    #[test]
    fn power_loss_torn_ledger_keeps_marker_and_later_edits() -> Result<()> {
        let (_t, root) = project()?;
        Workspace::lock(&root, false)?.begin_guarded(&Action::ReadFile { path: "a".into() })?;
        fs::write(root.join("a"), "edited")?;
        kill_at(&root, "committed")?;
        let ledger = root.join(".ghostos/ledger.jsonl");
        let len = ledger.metadata()?.len();
        File::options()
            .write(true)
            .open(&ledger)?
            .set_len(len - 12)?;
        let damaged = fs::read(&ledger)?;
        fs::write(root.join("a"), "later")?;
        for retry in [false, true] {
            assert!(Workspace::lock(&root, retry).is_err());
            assert_eq!(fs::read(&ledger)?, damaged);
            assert_eq!(fs::read(root.join("a"))?, b"later");
            assert!(root.join(".ghostos/rewind.pending").is_file());
        }
        Ok(())
    }
}
