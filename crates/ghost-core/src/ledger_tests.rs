//! Faults act only on the staged generation inside a private test directory.
use super::*;
use std::io::{Error, ErrorKind};

fn record(step_id: u64) -> StepRecord {
    StepRecord {
        step_id,
        timestamp: 1,
        action: Some(Action::ReadFile {
            path: "src/lib.rs".into(),
        }),
        snapshot_id: step_id,
        manifest_sha256: "0".repeat(64),
        changed_files: vec![],
        spawned_pids: vec![],
        exit_code: Some(0),
        latency_ms: 1,
        timing: None,
        status: "checkpoint".into(),
    }
}

#[test]
fn short_writes_and_flush_errors_leave_the_previous_generation_intact() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = StateLedger::new(temp.path());
    let path = log.0.join("ledger.jsonl");
    log.append(record(1))?;
    let before = fs::read(&path)?;
    for phase in 0..4 {
        let result = log.publish(record(2), |file, prefix, row| {
            match phase {
                0 => file.write_all(&prefix[..prefix.len() / 2])?,
                1 => file.write_all(prefix)?,
                2 => {
                    file.write_all(prefix)?;
                    file.write_all(&row[..row.len() / 2])?;
                }
                _ => {
                    file.write_all(prefix)?;
                    file.write_all(row)?;
                }
            }
            // Simulate capacity errors at different boundaries and a final
            // I/O error after a complete write, before publication.
            Err(Error::from(if phase == 3 {
                ErrorKind::Other
            } else {
                ErrorKind::StorageFull
            }))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path)?, before);
        assert_eq!(log.read()?.len(), 1);
        assert!(!fs::read_dir(&log.0)?
            .flatten()
            .any(|i| i.file_name().to_string_lossy().starts_with(".ledger-")));
    }
    log.append(record(2))?;
    assert!(fs::read(&path)?.starts_with(&before));
    assert_eq!(log.read()?.len(), 2);
    Ok(())
}

#[test]
fn truncated_or_tampered_history_is_never_silently_repaired() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = StateLedger::new(temp.path());
    log.append(record(1))?;
    let path = log.0.join("ledger.jsonl");
    let bytes = fs::read_to_string(&path)?;
    for invalid in [
        bytes.trim_end().to_owned(),
        bytes.replace("checkpoint", "changed"),
        format!("{bytes}{{"),
    ] {
        fs::write(&path, &invalid)?;
        assert!(log.read().is_err());
        assert!(log.append(record(2)).is_err());
        assert_eq!(fs::read_to_string(&path)?, invalid);
    }
    Ok(())
}

#[test]
fn concurrent_publishers_cannot_both_commit_the_same_sequence() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = StateLedger::new(temp.path());
    log.append(record(1))?;
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| -> Result<()> {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    log.append(record(2))
                })
            })
            .collect();
        let mut winners = 0;
        for h in handles {
            match h.join().map_err(|_| anyhow::anyhow!("publisher panic"))? {
                Ok(()) => winners += 1,
                Err(e) => assert!(e.to_string().contains("stale ledger sequence"), "{e:#}"),
            }
        }
        assert_eq!(winners, 1);
        Ok(())
    })?;
    assert_eq!(log.read()?.len(), 2);
    Ok(())
}

#[test]
fn readers_see_only_whole_generations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = StateLedger::new(temp.path());
    log.append(record(1))?;
    log.publish(record(2), |file, prefix, row| {
        file.write_all(prefix)?;
        file.write_all(&row[..4])?;
        assert_eq!(log.read().map_err(Error::other)?.len(), 1);
        file.write_all(&row[4..])?;
        file.sync_all()
    })?;
    assert_eq!(log.read()?.len(), 2);
    Ok(())
}

#[cfg(unix)]
#[test]
fn dangling_ledger_and_lock_symlinks_are_refused() -> Result<()> {
    use std::os::unix::fs::symlink;
    for name in ["ledger.jsonl", "ledger.lock"] {
        let temp = tempfile::tempdir()?;
        let log = StateLedger::new(temp.path());
        private_dir(&log.0, true)?;
        let target = temp.path().join("missing");
        let path = log.0.join(name);
        symlink(&target, &path)?;
        assert!(log.append(record(1)).is_err());
        assert!(path.is_symlink());
        assert!(!target.try_exists()?);
    }
    Ok(())
}

// Re-enter the test binary so an actual process can die with a partial write
// and a live ledger lock. No test hooks or environment switches exist in the CLI.
#[test]
fn kill_during_staging_leaves_readable_and_appendable_history() -> Result<()> {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    const CHILD: &str = "GHOST_TEST_LEDGER_WRITER";
    if std::env::var_os(CHILD).is_some() {
        let log = StateLedger::new(&std::env::current_dir()?);
        return log.publish(record(2), |file, prefix, row| {
            file.write_all(prefix)?;
            file.write_all(&row[..row.len() / 2])?;
            file.sync_all()?;
            fs::write("ready", b"staged")?;
            std::thread::sleep(Duration::from_secs(20));
            Err(Error::other("test parent failed to terminate writer"))
        });
    }
    let temp = tempfile::tempdir()?;
    let log = StateLedger::new(temp.path());
    log.append(record(1))?;
    let path = log.0.join("ledger.jsonl");
    let before = fs::read(&path)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "ledger_tests::kill_during_staging_leaves_readable_and_appendable_history",
        ])
        .current_dir(temp.path())
        .env(CHILD, "1")
        .stdout(Stdio::null())
        .spawn()?;
    let signal = temp.path().join("ready");
    let start = Instant::now();
    while !signal.is_file() && start.elapsed() < Duration::from_secs(12) {
        ensure!(
            child.try_wait()?.is_none(),
            "staging child exited prematurely"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill()?;
    let status = child.wait()?;
    assert!(signal.is_file() && !status.success());
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }
    assert_eq!(fs::read(&path)?, before);
    assert_eq!(log.read()?.len(), 1);
    log.append(record(2))?;
    assert_eq!(log.read()?.len(), 2);
    assert!(fs::read(&path)?.starts_with(&before));
    Ok(())
}
