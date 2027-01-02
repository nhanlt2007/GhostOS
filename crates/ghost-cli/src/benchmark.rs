use anyhow::{ensure, Result};
use ghost_brain::FastPathRouter;
use ghost_core::{now, Action, StepRecord};
use ghost_os::UiNode;
use ghost_rewind::Workspace;
use std::{fs, hint::black_box, path::Path, time::Instant};
pub fn run(parent: &Path) -> Result<()> {
    let temp = tempfile::tempdir_in(parent)?;
    let root = temp.path();
    let dir = root.join("src");
    fs::create_dir(&dir)?;
    for i in 0..64u8 {
        fs::write(dir.join(format!("item-{i}")), vec![i + 1; 65536])?
    }
    let w = Workspace::lock(root, false)?;
    let start = Instant::now();
    let s = w.snapshot()?;
    let snap = start.elapsed();
    println!(
        "64 files | logical={} B | backend={} | snapshot+verify={:.3} ms",
        s.bytes(),
        if !s.cow {
            "shadow"
        } else if cfg!(target_os = "linux") {
            "FICLONE"
        } else {
            "APFS CoW"
        },
        snap.as_secs_f64() * 1000.
    );
    println!(
        "private payload={} | manifest={} B",
        s.private_bytes()
            .map_or("unavailable".into(), |n| format!("{n} B")),
        s.index_bytes()?
    );
    fs::write(dir.join("item-0"), "delta")?;
    fs::remove_file(dir.join("item-1"))?;
    fs::write(dir.join("junk"), "extra")?;
    w.ledger().append(StepRecord {
        step_id: s.id,
        timestamp: now()?,
        snapshot_id: s.id,
        manifest_sha256: s.digest.clone(),
        action: Some(Action::WriteFile {
            path: "src/item-0".into(),
            content: "delta".into(),
        }),
        changed_files: s.diff_files()?,
        spawned_pids: vec![],
        exit_code: Some(0),
        latency_ms: snap.as_millis(),
        timing: Some(s.timing(snap, snap)),
        status: "fixture".into(),
    })?;
    let start = Instant::now();
    let event = w.rewind_to(s.id)?;
    let elapsed = start.elapsed();
    ensure!(
        event.changed_files.len() == 3 && s.diff_files()?.is_empty(),
        "benchmark verification failed"
    );
    println!(
        "rollback+verify={:.3} ms | 3 changes | SHA-256 verified",
        elapsed.as_secs_f64() * 1000.
    );
    let button = UiNode {
        role: "AXButton".into(),
        title: "Save".into(),
        bounds: Some([12, 34, 90, 20]),
        enabled: true,
        actions: vec!["AXPress".into()],
        children: vec![],
    };
    let tree = UiNode {
        role: "AXWindow".into(),
        title: "Sample".into(),
        children: vec![button.clone(); 100],
        actions: vec![],
        ..button
    };
    let size = tree.compact()?.len();
    let start = Instant::now();
    for _ in 0..500 {
        black_box(tree.compact()?);
    }
    println!(
        "AX JSON (101 synthetic nodes, {size} B, 500 iterations) mean={:.3} µs",
        start.elapsed().as_secs_f64() * 1e6 / 500.
    );
    let start = Instant::now();
    for _ in 0..10_000 {
        black_box(FastPathRouter.route(black_box("check port 8080")));
    }
    println!(
        "FastPath (10000 iterations) mean={:.3} µs",
        start.elapsed().as_secs_f64() * 100.
    );
    Ok(())
}
