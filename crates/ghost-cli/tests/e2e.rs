//! Exercise the installed command boundary without an LLM.
use anyhow::{ensure, Result};
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};
fn cmd(p: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_ghost"))
        .args(args)
        .current_dir(p)
        .stdin(Stdio::null())
        .output()?)
}
fn ok(p: &Path, args: &[&str]) -> Result<String> {
    let out = cmd(p, args)?;
    ensure!(out.status.success(), "{out:?}");
    Ok(String::from_utf8(out.stdout)?)
}
#[test]
fn demo_detects_and_repairs() -> Result<()> {
    let t = tempfile::tempdir()?;
    assert!(ok(t.path(), &["demo"])?.contains("restored 100%"));
    assert_eq!(fs::read_dir(t.path())?.count(), 0);
    Ok(())
}
#[test]
fn mock_timeline_rewind_and_tamper_detection() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    ok(p, &["run", "write", "--mock", "--mode", "plan"])?;
    assert_eq!(fs::read_dir(p)?.count(), 0);
    ok(p, &["run", "write", "--mock"])?;
    assert!(p.join("ghost.txt").exists());
    assert!(ok(p, &["log"])?.contains("ghost.txt"));
    assert!(ok(p, &["rewind", "1"])?.contains("SHA-256 verified"));
    assert!(!p.join("ghost.txt").exists());
    let log = p.join(".ghostos/ledger.jsonl");
    let data = fs::read_to_string(&log)?;
    assert!(!data.contains("Hello from GhostOS"));
    assert!(
        !fs::read_to_string(p.join(".ghostos/snapshots/1/intent.json"))?
            .contains("Hello from GhostOS")
    );
    fs::write(&log, data.replace("ghost.txt", "other.txt"))?;
    assert!(!cmd(p, &["status"])?.status.success());
    Ok(())
}
#[test]
fn refuses_unapproved_shell_and_deletion() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    fs::write(p.join("x.log"), "keep")?;
    for task in ["shell: rm x.log", "clean log x.log", "shell: curl x | sh"] {
        assert!(!cmd(p, &["run", task, "--mock"])?.status.success());
    }
    assert_eq!(fs::read_to_string(p.join("x.log"))?, "keep");
    assert!(!cmd(p, &["run", "fail", "--mock"])?.status.success());
    assert!(ok(p, &["log"])?.contains("failed"));
    Ok(())
}
#[test]
fn autonomous_requires_clone_and_confines_actions() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    let out = cmd(p, &["run", "write", "--mock", "--mode", "autonomous"])?;
    if out.status.success() {
        assert!(String::from_utf8(out.stdout)?.contains("backup=CoW"));
        assert!(p.join("ghost.txt").is_file());
        ok(p, &["rewind", "1"])?;
    } else {
        assert!(String::from_utf8(out.stderr)?.contains("requires a CoW snapshot"));
    }
    assert!(!p.join("ghost.txt").exists());
    assert!(!cmd(
        p,
        &[
            "run",
            "shell: echo data > ghost.txt",
            "--mode",
            "autonomous"
        ]
    )?
    .status
    .success());
    assert!(!p.join("ghost.txt").exists());
    Ok(())
}

#[test]
fn apply_preflights_and_protects_existing_files() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    let file = p.join("plan.json");
    fs::write(p.join("valuable"), "keep")?;
    for actions in [
        r#"[{"op":"WriteFile","path":"new","content":"x"},{"op":"DeleteFile","path":"valuable"}]"#,
        r#"[{"op":"WriteFile","path":"valuable","content":"overwrite"}]"#,
        r#"[{"op":"WriteFile","path":"new","content":""}]"#,
        r#"[{"op":"WriteFile","path":"new","content":"x"},{"op":"WriteFile","path":"new","content":"y"}]"#,
        r#"[{"op":"WriteFile","path":"new","content":"x"},{"op":"WriteFile","path":"../escape","content":"y"}]"#,
    ] {
        fs::write(&file, actions)?;
        assert!(!cmd(p, &["apply", "plan.json"])?.status.success());
        assert!(!p.join("new").exists());
        assert_eq!(fs::read_to_string(p.join("valuable"))?, "keep");
    }
    Ok(())
}

#[test]
fn no_desktop_access_by_default_or_for_sensitive_apps() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    let err = cmd(p, &["status", "--ui"])?;
    assert!(!err.status.success());
    assert!(String::from_utf8(err.stderr)?.contains("desktop access disabled"));
    #[cfg(not(target_os = "macos"))]
    for args in [
        vec!["status", "--ui", "--allow-app", "TextEdit"],
        vec!["run", "open app TextEdit", "--allow-app", "TextEdit"],
    ] {
        let out = cmd(p, &args)?;
        assert!(!out.status.success());
        assert!(String::from_utf8(out.stderr)?.contains("Accessibility requires macOS"));
        assert!(!p.join(".ghostos").exists());
    }
    for args in [
        vec!["run", "open app Safari", "--allow-app", "TextEdit"],
        vec!["run", "open app Terminal", "--allow-app", "Terminal"],
        vec!["run", "open app Calculator"],
    ] {
        assert!(!cmd(p, &args)?.status.success());
    }
    assert!(!p.join(".ghostos").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn private_metadata_secret_files_and_redaction() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let t = tempfile::tempdir()?;
    let p = t.path();
    fs::write(p.join(".env"), "private")?;
    assert!(!cmd(p, &["run", "pwd"])?.status.success());
    assert_eq!(fs::read_dir(p.join(".ghostos/snapshots"))?.count(), 0);
    fs::remove_file(p.join(".env"))?;
    ok(p, &["run", "shell: echo secretmarker"])?;
    for path in [
        ".ghostos",
        ".ghostos/snapshots",
        ".ghostos/snapshots/1",
        ".ghostos/ledger.jsonl",
        ".ghostos/snapshots/1/intent.json",
        ".ghostos/snapshots/1/manifest.json",
    ] {
        assert_eq!(p.join(path).metadata()?.mode() & 0o077, 0, "{path}");
    }
    for path in [".ghostos/ledger.jsonl", ".ghostos/snapshots/1/intent.json"] {
        assert!(!fs::read_to_string(p.join(path))?.contains("secretmarker"));
    }
    Ok(())
}

#[test]
fn digest_pins_the_exact_reviewed_plan_before_any_side_effect() -> Result<()> {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir()?;
    let p = temp.path();
    let plan = r#"[{"op":"WriteFile","path":"result","content":"approved"}]"#;
    let digest = format!("{:x}", Sha256::digest(plan.as_bytes()));
    let args = ["apply", "plan.json", "--sha256", &digest];
    fs::write(p.join("plan.json"), format!("{plan}\n"))?;
    let denied = cmd(p, &args)?;
    assert!(!denied.status.success());
    assert!(String::from_utf8(denied.stderr)?.contains("SHA-256 mismatch"));
    assert!(!p.join(".ghostos").exists());
    fs::write(p.join("plan.json"), plan)?;
    ok(p, &args)?;
    assert_eq!(fs::read_to_string(p.join("result"))?, "approved");
    Ok(())
}

#[cfg(unix)]
#[test]
fn rejects_linked_plans_and_insecure_metadata() -> Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let temp = tempfile::tempdir()?;
    let p = temp.path();
    fs::write(
        p.join("source"),
        r#"[{"op":"WriteFile","path":"new","content":"ok"}]"#,
    )?;
    symlink("source", p.join("sym"))?;
    fs::hard_link(p.join("source"), p.join("hard"))?;
    for link in ["sym", "hard"] {
        assert!(!cmd(p, &["apply", link])?.status.success());
    }
    assert!(!p.join(".ghostos").exists());
    fs::remove_file(p.join("hard"))?;
    fs::remove_file(p.join("sym"))?;
    ok(p, &["run", "pwd"])?;
    fs::set_permissions(
        p.join(".ghostos/ledger.jsonl"),
        fs::Permissions::from_mode(0o644),
    )?;
    assert!(!cmd(p, &["status"])?.status.success());
    Ok(())
}

#[test]
fn refuses_configuration_before_creating_any_files_in_plan() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    for path in [
        ".cargo/config.toml",
        ".github/workflows/check.yml",
        "build.rs",
        "credentials.json",
        ".envrc",
    ] {
        let plan = serde_json::json!([
            {"op":"WriteFile","path":"first","content":"x"},
            {"op":"WriteFile","path":path,"content":"test"}
        ]);
        fs::write(p.join("plan.json"), plan.to_string())?;
        assert!(!cmd(p, &["apply", "plan.json"])?.status.success());
        assert!(!p.join("first").exists());
        assert!(!p.join(path).exists());
    }
    Ok(())
}

#[test]
fn reading_untrusted_text_never_emits_terminal_control_sequences() -> Result<()> {
    let t = tempfile::tempdir()?;
    let p = t.path();
    let text = "log\x1b[31m\x07\r\u{202e}visible\n";
    fs::write(p.join("untrusted"), text)?;
    let out = ok(p, &["run", "read untrusted"])?;
    assert!(!out.contains(['\x1b', '\x07', '\r', '\u{202e}']));
    assert!(out.contains("visible"));
    assert_eq!(fs::read_to_string(p.join("untrusted"))?, text);
    Ok(())
}

#[test]
fn implicit_rewind_protects_manual_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    ok(root, &["run", "write", "--mock"])?;
    let file = root.join("ghost.txt");
    fs::write(&file, "manual change")?;
    let before = ok(root, &["log"])?;
    assert!(!cmd(root, &["rewind"])?.status.success());
    assert_eq!(fs::read_to_string(&file)?, "manual change");
    assert_eq!(ok(root, &["log"])?, before);
    ok(root, &["rewind", "1"])?;
    assert!(!file.exists());
    Ok(())
}

#[test]
fn implicit_rewind_never_replays_an_undone_action() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    ok(root, &["run", "write", "--mock"])?;
    ok(root, &["rewind"])?;
    let later = root.join("my-work");
    fs::create_dir(&later)?;
    assert!(!cmd(root, &["rewind"])?.status.success());
    assert!(later.is_dir());
    Ok(())
}

#[test]
fn implicit_rewind_detects_unrelated_new_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    ok(root, &["run", "write", "--mock"])?;
    fs::write(root.join("draft.md"), "keep me")?;
    assert!(!cmd(root, &["rewind"])?.status.success());
    assert_eq!(fs::read_to_string(root.join("draft.md"))?, "keep me");
    fs::remove_file(root.join("draft.md"))?;
    ok(root, &["rewind"])?;
    assert!(!root.join("ghost.txt").exists());
    Ok(())
}

#[test]
fn explicit_checkpoints_require_review_before_destructive_restore() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let file = root.join("draft.txt");
    fs::write(&file, "before\n")?;
    ok(root, &["checkpoint"])?;
    fs::write(&file, "after\nAPI_KEY=private_value\n")?;
    assert!(!cmd(root, &["rewind"])?.status.success());
    let before = ok(root, &["log"])?;
    let preview = ok(root, &["diff", "1"])?;
    assert!(preview.contains("-before") && preview.contains("+after"));
    assert!(!preview.contains("private_value") && preview.contains("REDACTED"));
    assert_eq!(before, ok(root, &["log"])?);
    ok(root, &["rewind", "1"])?;
    assert_eq!(fs::read_to_string(file)?, "before\n");
    Ok(())
}

#[cfg(feature = "ui")]
#[test]
fn empty_timeline_offers_disposable_demo_without_creating_state() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    assert!(ok(root, &["ui", "--once"])?.contains("ghost demo --ui"));
    assert!(!root.join(".ghostos").exists());
    Ok(())
}

#[test]
fn nested_agent_write_then_rewind() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = tmp.path();
    fs::create_dir(p.join("src"))?;
    fs::write(p.join("src/keep.rs"), "existing")?;
    fs::write(
        p.join("plan.json"),
        r#"[{"op":"WriteFile","path":"src/新/lib.rs","content":"guarded"}]"#,
    )?;
    ok(p, &["apply", "plan.json"])?;
    assert_eq!(fs::read_to_string(p.join("src/新/lib.rs"))?, "guarded");
    ok(p, &["rewind"])?;
    assert!(!p.join("src/新").exists());
    assert_eq!(fs::read_to_string(p.join("src/keep.rs"))?, "existing");
    Ok(())
}

#[cfg(windows)]
#[test]
fn refuses_junctions_and_unsupported_actions_before_edit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let p = tmp.path();
    fs::write(
        p.join("plan.json"),
        r#"[{"op":"WriteFile","path":"new","content":"edit"},{"op":"RunShell","command":"unsupported.exe"}]"#,
    )?;
    assert!(!cmd(p, &["apply", "plan.json"])?.status.success());
    assert!(!p.join("new").exists());
    ensure!(
        Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(p.join("link"))
            .arg(outside.path())
            .status()?
            .success(),
        "could not create disposable test junction"
    );
    fs::write(
        p.join("plan.json"),
        r#"[{"op":"WriteFile","path":"link/out","content":"edit"}]"#,
    )?;
    assert!(!cmd(p, &["apply", "plan.json"])?.status.success());
    assert!(!cmd(p, &["checkpoint"])?.status.success());
    assert!(!outside.path().join("out").exists());
    fs::remove_dir(p.join("link"))?;
    Ok(())
}

#[test]
fn watch_audits_idle_workspace_without_duplicate_checkpoints() -> Result<()> {
    let t = tempfile::tempdir()?;
    let root = t.path();
    fs::write(root.join("original"), "data")?;
    let out = ok(
        root,
        &[
            "watch",
            "--backend",
            "poll",
            "--poll-ms",
            "100",
            "--verify-every",
            "1",
            "--max-polls",
            "1",
        ],
    )?;
    assert!(out.contains("reason=audit") && out.contains("changed=false"));
    assert!(out.contains("watch stopped checkpoints=1"));
    assert!(!cmd(root, &["watch", "--verify-every", "0"])?
        .status
        .success());
    Ok(())
}

#[test]
fn incremental_diff_reads_each_backing_tree_and_omits_deleted_files() -> Result<()> {
    let t = tempfile::tempdir()?;
    let root = t.path();
    for i in 0..140 {
        fs::write(root.join(format!("f{i}")), "base text\n")?;
    }
    ok(root, &["checkpoint"])?;
    fs::write(root.join("f1"), "patched text\n")?;
    fs::remove_file(root.join("f2"))?;
    let saved = ok(root, &["checkpoint"])?;
    assert!(saved.contains("incremental=true patch_files=1"));
    for i in 0..3 {
        fs::write(root.join(format!("f{i}")), "live text\n")?;
    }
    let diff = ok(root, &["diff", "2"])?;
    assert!(
        diff.contains("-patched text") && diff.matches("-base text").count() == 1,
        "{diff}"
    );
    ok(root, &["rewind", "2"])?;
    assert_eq!(fs::read_to_string(root.join("f1"))?, "patched text\n");
    assert!(!root.join("f2").exists());
    Ok(())
}

#[test]
fn status_without_history_is_read_only() -> Result<()> {
    let t = tempfile::tempdir()?;
    assert!(ok(t.path(), &["status"])?.contains("pending=none"));
    assert!(!t.path().join(".ghostos").exists());
    Ok(())
}

#[cfg(unix)]
fn limited_write(root: &Path, args: &[&str], limit: usize) -> Result<Output> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(env!("CARGO_BIN_EXE_ghost"));
    command.args(args).current_dir(root).stdin(Stdio::null());
    // SAFETY: only async-signal-safe calls in the forked child. Neither
    // resource limits nor signal handlers in the parent are changed.
    unsafe {
        command.pre_exec(move || {
            let cap = libc::rlimit {
                rlim_cur: limit as libc::rlim_t,
                rlim_max: limit as libc::rlim_t,
            };
            if libc::signal(libc::SIGXFSZ, libc::SIG_IGN) == libc::SIG_ERR
                || libc::setrlimit(libc::RLIMIT_FSIZE, &cap) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command.output()?)
}

#[cfg(unix)]
#[test]
fn file_limit_during_checkpoint_keeps_prior_history_and_recovers_once() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let live = root.join("a");
    fs::write(&live, "first")?;
    ok(root, &["checkpoint"])?;
    let ledger = root.join(".ghostos/ledger.jsonl");
    let before = fs::read(&ledger)?;
    fs::write(&live, "next")?;
    let failed = limited_write(root, &["checkpoint"], before.len() + 40)?;
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)?.contains("cannot stage ledger"));
    for _ in 0..2 {
        assert!(ok(root, &["status"])?.contains("pending=checkpoint"));
        assert_eq!(fs::read(&ledger)?, before);
        assert_eq!(fs::read(&live)?, b"next");
    }
    assert!(ok(root, &["checkpoint"])?.contains("step=3 "));
    let log = ok(root, &["log"])?;
    assert_eq!(log.matches("interrupted").count(), 1);
    assert!(log.contains("unknown\tinterrupted"));
    assert!(fs::read(&ledger)?.starts_with(&before));
    assert!(ok(root, &["status"])?.contains("pending=none"));
    fs::write(&live, "newer")?;
    ok(root, &["rewind", "2"])?;
    assert_eq!(fs::read(&live)?, b"next");
    Ok(())
}

#[cfg(unix)]
#[test]
fn file_limit_after_moves_blocks_new_edits_until_explicit_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let live = root.join("a");
    fs::write(&live, "first")?;
    ok(root, &["checkpoint"])?;
    let ledger = root.join(".ghostos/ledger.jsonl");
    let before = fs::read(&ledger)?;
    fs::write(&live, "next")?;
    let failed = limited_write(root, &["rewind", "1"], before.len() + 40)?;
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)?.contains("ledger commit failed"));
    assert_eq!(fs::read(&live)?, b"first");
    assert!(ok(root, &["status"])?.contains("pending=rewind"));
    assert!(!cmd(root, &["checkpoint"])?.status.success());
    assert_eq!(fs::read(&ledger)?, before);
    let saved = fs::read_dir(root.join(".ghostos/snapshots"))?
        .flatten()
        .flat_map(|entry| [entry.path().join("old/a"), entry.path().join("new/a")])
        .find(|p| fs::read(p).is_ok_and(|bytes| bytes == b"next"));
    let saved = saved.ok_or_else(|| anyhow::anyhow!("prior file missing"))?;
    ok(root, &["rewind", "1"])?;
    assert_eq!(fs::read(saved)?, b"next");
    assert_eq!(ok(root, &["log"])?.matches("rewound").count(), 1);
    assert!(ok(root, &["status"])?.contains("pending=none"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn file_limit_on_unchanged_rewind_keeps_history_without_pending_moves() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let live = root.join("a");
    fs::write(&live, "unchanged")?;
    ok(root, &["checkpoint"])?;
    let ledger = root.join(".ghostos/ledger.jsonl");
    let before = fs::read(&ledger)?;
    let failed = limited_write(root, &["rewind", "1"], before.len() + 40)?;
    assert!(!failed.status.success());
    assert_eq!(fs::read(&ledger)?, before);
    assert_eq!(fs::read(&live)?, b"unchanged");
    assert!(ok(root, &["status"])?.contains("pending=none"));
    assert_eq!(fs::read_dir(root.join(".ghostos/snapshots"))?.count(), 1);
    assert!(ok(root, &["rewind", "1"])?.contains("restored=0"));
    assert_eq!(ok(root, &["log"])?.matches("rewound").count(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn packed_cli_preview_reuse_and_rewind() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let path = root.join("file");
    fs::write(&path, "before packed\n")?;
    let result = ok(root, &["checkpoint", "--pack-base"])?;
    assert!(result.contains("packed_base=true") && result.contains("cow=false"));
    assert!(ok(root, &["checkpoint"])?.contains("reuse=true"));
    fs::write(&path, "after packed\n")?;
    let diff = ok(root, &["diff", "2"])?;
    assert!(
        diff.contains("-before packed") && diff.contains("+after packed"),
        "{diff}"
    );
    ok(root, &["rewind", "2"])?;
    assert_eq!(fs::read(&path)?, b"before packed\n");
    Ok(())
}
