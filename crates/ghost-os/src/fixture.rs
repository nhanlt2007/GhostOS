//! Live, single-purpose AppKit smoke test with strict target identity checks.
use crate::Desktop;
use anyhow::{ensure, Context, Result};
use std::{
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
/// Launch a dedicated test fixture and verify the button callback after AXValue and AXPress.
pub fn verify_fixture(binary: &std::path::Path) -> Result<()> {
    ensure!(Desktop::trusted(), "Accessibility permission missing");
    let mut child = Fixture(Command::new(binary).stdout(Stdio::piped()).spawn()?);
    let start = Instant::now();
    let (tree, read_ms) = loop {
        ensure!(child.0.try_wait()?.is_none(), "AppKit test window exited");
        let t = Instant::now();
        match Desktop::test_tree(child.0.id()) {
            Ok(tree) => break (tree, t.elapsed().as_secs_f64() * 1000.),
            Err(e) if start.elapsed() >= Duration::from_secs(8) => {
                return Err(e.context("test window unavailable"))
            }
            Err(_) => {}
        }
        thread::sleep(Duration::from_millis(80));
    };
    let size = tree.compact()?.len();
    let t = Instant::now();
    for _ in 0..500 {
        std::hint::black_box(tree.compact()?);
    }
    println!(
        "AX tree read={read_ms:.3} ms | JSON={size} B | serialize mean={:.3} us",
        t.elapsed().as_secs_f64() * 2000.
    );
    Desktop::verify_window(child.0.id())?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.0.try_wait()? {
            ensure!(status.success(), "test window rejected the value: {status}");
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(5),
            "AXPress callback timeout"
        );
        thread::sleep(Duration::from_millis(30));
    }
    use std::io::Read;
    let mut callback = String::new();
    child
        .0
        .stdout
        .take()
        .context("missing callback")?
        .read_to_string(&mut callback)?;
    ensure!(
        callback.trim() == "AX_CALLBACK_OK",
        "missing callback confirmation"
    );
    println!("PASS Accessibility | AXFocusedWindow | AXValue | AXPress | AppKit callback");
    Ok(())
}
