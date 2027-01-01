//! Foreground, bounded filesystem polling. A hint only schedules a full comparison.
use super::*;

pub(super) fn run(
    root: &Path,
    poll_ms: u64,
    verify_every: u64,
    max_checkpoints: u64,
    max_polls: u64,
) -> Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let identity = root.symlink_metadata()?;
    let (mut stamp, mut current) = {
        let w = Workspace::lock(root, false)?;
        let stamp = w.watch_stamp()?;
        let (snap, elapsed) = checkpoint(&w)?;
        report_checkpoint(&snap, elapsed);
        io::stdout().flush()?;
        (stamp, snap)
    };
    let mut saved = 1;
    let mut retry = false;
    for poll in 1..=max_polls {
        if saved >= max_checkpoints {
            break;
        }
        // Sleep without a workspace lease. Bound Ctrl+C latency between scans.
        let mut left = poll_ms;
        while left > 0 && !CANCEL.load(Ordering::SeqCst) {
            let ms = left.min(100);
            std::thread::sleep(Duration::from_millis(ms));
            left -= ms;
        }
        if CANCEL.load(Ordering::SeqCst) {
            break;
        }
        // Never silently follow a project moved or replaced between polls.
        ensure!(root.canonicalize()? == root, "watched path redirected");
        #[cfg(unix)]
        {
            let now = root.symlink_metadata()?;
            ensure!(
                (now.dev(), now.ino()) == (identity.dev(), identity.ino()),
                "watched root replaced"
            );
        }
        let w = match Workspace::lock(root, false) {
            Ok(w) => w,
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|err| err.kind() == io::ErrorKind::WouldBlock) =>
            {
                retry = true;
                continue;
            }
            Err(e) => return Err(e),
        };
        let next = w.watch_stamp()?;
        let audit = retry || poll % verify_every == 0;
        if audit || next != stamp {
            let start = Instant::now();
            let changed = !current.current()?;
            println!(
                "poll={poll} reason={} sha256_ms={:.3} changed={changed}",
                if audit { "audit" } else { "metadata" },
                start.elapsed().as_secs_f64() * 1000.
            );
            if changed {
                let (snap, elapsed) = checkpoint(&w)?;
                report_checkpoint(&snap, elapsed);
                saved += 1;
                current = snap;
            }
            io::stdout().flush()?;
        }
        retry = false;
        stamp = next;
    }
    println!("watch stopped checkpoints={saved}");
    Ok(())
}
