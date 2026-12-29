//! Compile a throwaway AppKit fixture for the terminal-hosted test.
use anyhow::{ensure, Result};
use ghost_os::Desktop;
use std::{fs, process::Command};
pub(super) fn run(external: bool) -> Result<()> {
    ensure!(!external||Desktop::trusted(),"External Accessibility unavailable. Run ghost ax-test without --external for the in-process check.");
    let temp = tempfile::tempdir()?;
    let code = temp.path().join("fixture.m");
    let binary = temp.path().join("GhostOS-AX-Window");
    fs::write(&code, include_str!("ax-window.m"))?;
    ensure!(
        Command::new("/usr/bin/clang")
            .args([
                "-fobjc-arc",
                "-framework",
                "Cocoa",
                "-Wno-deprecated-declarations"
            ])
            .arg(&code)
            .arg("-o")
            .arg(&binary)
            .status()?
            .success(),
        "cannot build AppKit test fixture"
    );
    if external {
        return ghost_os::verify_fixture(&binary);
    }
    let out = Command::new(&binary).arg("--internal").output()?;
    let stdout = String::from_utf8(out.stdout)?;
    ensure!(
        out.status.success() && stdout.lines().any(|s| s == "AX_CALLBACK_OK"),
        "internal AX test failed ({}) {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    print!("{stdout}");
    println!("PASS in-process AppKit accessibility | value and press callback | no external UI");
    Ok(())
}
