//! Native notifications wake the foreground loop. Only content scans decide
//! whether to publish a checkpoint. No event path is opened by the callback.
use super::*;
use notify::{
    event::{AccessKind, AccessMode},
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use std::sync::{atomic::AtomicU8, Arc};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum Backend {
    /// Prefer OS events and switch to polling on driver errors.
    Auto,
    /// Fail if the native driver is unavailable.
    Native,
    /// Compare metadata at fixed intervals.
    Poll,
}

const DIRTY: u8 = 1;
const RESCAN: u8 = 2;
const FAILED: u8 = 4;

fn classify(root: &Path, event: &Event) -> u8 {
    if event.need_rescan() || event.paths.is_empty() {
        return RESCAN;
    }
    // Ignore read traffic from verification itself. A writer closing a file
    // can be the only useful event delivered by inotify.
    if let EventKind::Access(kind) = event.kind {
        if !matches!(kind, AccessKind::Close(AccessMode::Write)) {
            return 0;
        }
    }
    if event.paths.iter().all(|path| {
        path.strip_prefix(root)
            .ok()
            .and_then(|p| p.components().next())
            .is_some_and(|part| {
                let n = part.as_os_str();
                n.eq_ignore_ascii_case(".ghostos") || n.eq_ignore_ascii_case(".git")
            })
    }) {
        0
    } else {
        DIRTY
    }
}

fn subscribe(root: &Path, flags: Arc<AtomicU8>) -> notify::Result<RecommendedWatcher> {
    let directory = root.to_owned();
    let owner = std::thread::current();
    let mut watcher = RecommendedWatcher::new(
        move |msg: notify::Result<Event>| {
            let bits = msg.map_or(FAILED, |event| classify(&directory, &event));
            if bits != 0 && flags.fetch_or(bits, Ordering::Release) == 0 {
                owner.unpark();
            }
        },
        Config::default().with_follow_symlinks(false),
    )?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

fn wait(flags: &AtomicU8, delay: Duration) -> u8 {
    let start = Instant::now();
    while !CANCEL.load(Ordering::SeqCst) {
        if flags.load(Ordering::Acquire) != 0 {
            // Coalesce editor save bursts without an unbounded pathname queue.
            std::thread::sleep(Duration::from_millis(40));
            break;
        }
        let left = delay.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        std::thread::park_timeout(left.min(Duration::from_millis(100)));
    }
    flags.swap(0, Ordering::AcqRel)
}

pub(super) fn run(
    root: &Path,
    backend: Backend,
    poll_ms: u64,
    verify_every: u64,
    max_checkpoints: u64,
    max_polls: u64,
) -> Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let identity = root.symlink_metadata()?;
    let flags = Arc::new(AtomicU8::new(0));
    let initial = Workspace::lock(root, false)?;
    // Subscribe before the initial checkpoint so saves during capture wake us.
    let mut watcher = if backend == Backend::Poll {
        None
    } else {
        match subscribe(root, flags.clone()) {
            Ok(w) => Some(w),
            Err(_) if backend == Backend::Auto => {
                eprintln!("Native watcher unavailable. Falling back to polling.");
                None
            }
            Err(err) => return Err(err.into()),
        }
    };
    let mut stamp = if watcher.is_none() {
        Some(initial.watch_stamp()?)
    } else {
        None
    };
    let (mut current, elapsed) = checkpoint(&initial)?;
    drop(initial);
    println!(
        "watch backend={}",
        if watcher.is_some() { "native" } else { "poll" }
    );
    report_checkpoint(&current, elapsed);
    io::stdout().flush()?;
    let mut saved = 1;
    let mut retry = false;
    for poll in 1..=max_polls {
        if saved >= max_checkpoints {
            break;
        }
        let bits = wait(&flags, Duration::from_millis(poll_ms));
        if CANCEL.load(Ordering::SeqCst) {
            break;
        }
        if bits & FAILED != 0 {
            if backend == Backend::Native {
                bail!("native filesystem watcher failed. Check the workspace and restart with --backend poll");
            }
            watcher = None;
            eprintln!("Native watcher failed. Auditing and switching to polling.");
        }
        ensure!(root.canonicalize()? == root, "watched path redirected");
        #[cfg(unix)]
        {
            let now = root.symlink_metadata()?;
            ensure!(
                (now.dev(), now.ino()) == (identity.dev(), identity.ino()),
                "watched root replaced"
            );
        }
        let audit = retry || bits & (RESCAN | FAILED) != 0 || poll % verify_every == 0;
        if watcher.is_some() && !audit && bits == 0 {
            continue;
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
        let reason = if watcher.is_some() {
            "native"
        } else {
            let next = w.watch_stamp()?;
            if !audit && stamp.as_ref() == Some(&next) {
                continue;
            }
            stamp = Some(next);
            "metadata"
        };
        let start = Instant::now();
        let timestamp = now()?;
        let action = Action::RunShell {
            command: "checkpoint".into(),
        };
        let next = w.begin_if_changed(&action, &current)?;
        let changed = next.is_some();
        println!(
            "poll={poll} reason={} scan_and_capture_ms={:.3} changed={changed}",
            if bits & RESCAN != 0 {
                "native-rescan"
            } else if audit {
                "audit"
            } else {
                reason
            },
            start.elapsed().as_secs_f64() * 1000.
        );
        if let Some(snap) = next {
            let (snap, elapsed) = finish_checkpoint(&w, snap, action, timestamp, start)?;
            saved += 1;
            current = snap;
            report_checkpoint(&current, elapsed);
        }
        retry = false;
        io::stdout().flush()?;
    }
    println!("watch stopped checkpoints={saved}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignore_internal_traffic_but_rescan_overflow_and_crossing_renames() {
        use notify::event::Flag;
        let root = Path::new("repo");
        let internal = Event::new(EventKind::Any).add_path(root.join(".ghostos/data"));
        assert_eq!(classify(root, &internal), 0);
        assert_eq!(
            classify(root, &internal.clone().set_flag(Flag::Rescan)),
            RESCAN
        );
        assert_eq!(
            classify(root, &internal.add_path(root.join("src/from-editor"))),
            DIRTY
        );
        assert_eq!(
            classify(
                root,
                &Event::new(EventKind::Access(AccessKind::Open(AccessMode::Read)))
                    .add_path(root.join("src/file"))
            ),
            0
        );
    }
}
