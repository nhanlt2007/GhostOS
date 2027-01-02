//! GhostOS command line.
#[cfg(target_os = "macos")]
mod ax_check;
mod benchmark;
#[cfg(unix)]
mod files;
#[cfg(windows)]
#[path = "windows.rs"]
mod files;
mod mcp;
mod race;
mod tui;
mod watch;
use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use files::Target;
use ghost_brain::{FastPathRouter, LocalOpenAiClient, MockBackend, ModelBackend};
use ghost_core::{now, Action, Decision, SafetyMode, SafetyPolicy, StateLedger, StepRecord};
use ghost_os::{Desktop, UiPerception};
use ghost_pty::{Terminal, UnixPty};
use ghost_rewind::{sha256, Workspace};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

static CANCEL: AtomicBool = AtomicBool::new(false);
#[derive(Parser)]
#[command(version, about = "Local, checkpointed agent runtime")]
struct Args {
    /// Existing project directory, or parent of a temporary benchmark.
    #[arg(long, global = true, default_value = ".")]
    workspace: PathBuf,
    /// Opt into one approved desktop app for this invocation only.
    #[arg(long, global=true, value_parser=["TextEdit","Calculator"])]
    allow_app: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Plan,
    Guarded,
    Autonomous,
}
impl From<Mode> for SafetyMode {
    fn from(v: Mode) -> Self {
        match v {
            Mode::Plan => Self::Plan,
            Mode::Guarded => Self::Guarded,
            Mode::Autonomous => Self::Autonomous,
        }
    }
}
#[derive(Subcommand)]
enum Cmd {
    /// Plan or execute a local task.
    Run {
        task: String,
        #[arg(long, value_enum, default_value = "guarded")]
        mode: Mode,
        /// Use deterministic offline plans for unmatched tasks.
        #[arg(long)]
        mock: bool,
        /// Let the model propose shell, deletion or desktop actions, subject to policy.
        #[arg(long)]
        extended: bool,
        #[arg(
            long,
            env = "GHOST_ENDPOINT",
            default_value = "http://127.0.0.1:11434/v1"
        )]
        endpoint: String,
        #[arg(long, env = "GHOST_MODEL", default_value = "qwen2.5:7b")]
        model: String,
        /// Per-shell timeout in seconds.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Execute a previously reviewed JSON plan without regenerating actions.
    Apply {
        plan: PathBuf,
        /// Require an exact match with the SHA-256 of the reviewed plan bytes.
        #[arg(long)]
        sha256: Option<String>,
        #[arg(long, value_enum, default_value = "guarded")]
        mode: Mode,
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Save an explicit checkpoint before an external edit.
    Checkpoint {
        /// Force a new Unix base for small files (64 KiB each, 64 MiB total).
        #[arg(long)]
        pack_base: bool,
    },
    /// Save an initial checkpoint and follow persistent changes until Ctrl+C or a limit.
    Watch {
        /// Filesystem event source.
        #[arg(long, value_enum, default_value = "auto")]
        backend: watch::Backend,
        /// Idle interval or delay between metadata polls in milliseconds.
        #[arg(long, default_value_t = 1000, value_parser=clap::value_parser!(u64).range(100..=60000))]
        poll_ms: u64,
        /// Rehash even if metadata is unchanged after this many polls.
        #[arg(long, default_value_t = 30,value_parser=clap::value_parser!(u64).range(1..=3600))]
        verify_every: u64,
        /// Stop after this many checkpoints, counting the initial one.
        #[arg(long, default_value_t = 32,value_parser=clap::value_parser!(u64).range(1..=256))]
        max_checkpoints: u64,
        /// Stop after this many polls even if no files changed.
        #[arg(long, default_value_t = 3600,value_parser=clap::value_parser!(u64).range(1..))]
        max_polls: u64,
    },
    /// Serve four local tools over JSON-RPC stdio.
    Mcp {
        #[arg(long)]
        allow_rewind: bool,
    },
    /// Try three single-file solutions in separate workspaces.
    Race {
        task: String,
        /// Comma-separated loopback models. One model runs three prompted variants.
        #[arg(
            long,
            env = "GHOST_MODEL",
            default_value = "qwen2.5:7b",
            value_delimiter = ','
        )]
        models: Vec<String>,
        #[arg(
            long,
            env = "GHOST_ENDPOINT",
            default_value = "http://127.0.0.1:11434/v1"
        )]
        endpoint: String,
        /// Include this one project source file in the local prompt.
        #[arg(long)]
        context: Option<PathBuf>,
        /// Deterministic src/answer.rs fixture for offline tests.
        #[arg(long)]
        mock: bool,
    },
    /// Verify the ledger and print a timeline.
    Log,
    /// Preview the current workspace against a checkpoint without restoring files.
    Diff { step_id: Option<u64> },
    /// Undo the latest verified action. An explicit STEP discards all later edits.
    Rewind { step_id: Option<u64> },
    /// Inspect the timeline and recover the selected checkpoint with Enter.
    #[cfg(feature = "ui")]
    Ui {
        /// Print the selected state instead of entering raw mode.
        #[arg(long)]
        once: bool,
        /// Initially select this action.
        #[arg(long)]
        step: Option<u64>,
        /// Export terminal cells for reproducible demo recordings.
        #[arg(long, hide = true)]
        cells: bool,
    },
    /// Inspect local state or print the compact foreground UI.
    Status {
        #[arg(long)]
        ui: bool,
    },
    /// Verify Accessibility with a dedicated AppKit text field and button.
    #[cfg(target_os = "macos")]
    AxTest {
        /// Use authorized cross-process AX APIs instead of the default in-app check.
        #[arg(long)]
        external: bool,
    },
    /// Measure a temporary fixture without changing the project.
    Bench,
    /// Demonstrate recovery inside a disposable mock project.
    Demo {
        /// Open the recovery timeline inside a temporary project.
        #[cfg(feature = "ui")]
        #[arg(long)]
        ui: bool,
    },
}
fn main() -> std::process::ExitCode {
    match start() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {}", printable(&format!("{err:#}")));
            std::process::ExitCode::FAILURE
        }
    }
}
fn start() -> Result<()> {
    let args = Args::parse();
    let root = args
        .workspace
        .canonicalize()
        .context("workspace must already exist")?;
    ensure!(root.is_dir(), "expected a directory");
    ctrlc::set_handler(|| CANCEL.store(true, Ordering::SeqCst))?;
    let desktop = Desktop::new(args.allow_app.as_deref())?;
    match args.cmd {
        Cmd::Run {
            task,
            mode,
            mock,
            extended,
            endpoint,
            model,
            timeout,
        } => {
            let actions = if let Some(a) = FastPathRouter.route(&task) {
                vec![a]
            } else if mock {
                MockBackend.plan(&task)?
            } else {
                LocalOpenAiClient::new(&endpoint, &model)?
                    .extended(extended)
                    .plan(&task)?
            };
            run(
                &root,
                actions,
                mode.into(),
                Duration::from_secs(timeout),
                &desktop,
                false,
            )
        }
        Cmd::Apply {
            plan,
            sha256: reviewed,
            mode,
            timeout,
        } => {
            let data = files::reviewed_plan(&plan, reviewed.as_deref())?;
            let actions = ghost_brain::decode_plan(&data)?;
            run(
                &root,
                actions,
                mode.into(),
                Duration::from_secs(timeout),
                &desktop,
                false,
            )
        }
        Cmd::Watch {
            backend,
            poll_ms,
            verify_every,
            max_checkpoints,
            max_polls,
        } => watch::run(
            &root,
            backend,
            poll_ms,
            verify_every,
            max_checkpoints,
            max_polls,
        ),
        Cmd::Checkpoint { pack_base } => {
            let w = Workspace::lock(&root, false)?;
            let (s, d) = save_checkpoint(&w, pack_base)?;
            report_checkpoint(&s, d);
            Ok(())
        }
        Cmd::Race {
            task,
            models,
            endpoint,
            context,
            mock,
        } => race::run(&root, &task, &models, &endpoint, context.as_deref(), mock),
        Cmd::Mcp { allow_rewind } => mcp::serve(&root, allow_rewind),
        Cmd::Log => {
            println!("STEP\tSNAP\tMS\tSTATUS\tEXIT\tACTION\tCHANGES");
            for s in StateLedger::new(&root).read()? {
                let action = s
                    .action
                    .as_ref()
                    .map(|a| match a {
                        Action::RunShell { .. } => "shell",
                        Action::ReadFile { .. } => "read",
                        Action::WriteFile { .. } => "write",
                        Action::DeleteFile { .. } => "delete",
                        Action::UiFocus { .. } => "focus",
                        Action::UiClick { .. } => "click",
                        Action::UiType { .. } => "type",
                    })
                    .unwrap_or("rewind");
                println!(
                    "{}\t{}\t{}\t{}\t{:?}\t{}\t{}",
                    s.step_id,
                    s.snapshot_id,
                    if s.status == "interrupted" && s.timing.is_none() {
                        "unknown".to_owned()
                    } else {
                        format!("{:.3}", s.ms())
                    },
                    s.status,
                    s.exit_code,
                    action,
                    printable(&format!("{:?}", s.changed_files))
                );
            }
            Ok(())
        }
        Cmd::Status { ui } => {
            let log = StateLedger::new(&root).read()?;
            let pending = Workspace::pending_operation(&root, log.len())?;
            println!(
                "workspace={root:?} events={} ledger=verified pending={}",
                log.len(),
                pending.unwrap_or("none")
            );
            if pending.is_some() {
                eprintln!("Publication in progress or interrupted. If no writer is active, preserve the workspace and .ghostos before recovery.");
            }
            if ui {
                println!(
                    "{}",
                    printable(&String::from_utf8(desktop.tree()?.compact()?)?)
                )
            }
            Ok(())
        }
        #[cfg(feature = "ui")]
        Cmd::Ui { once, step, cells } => tui::run(&root, once, step, cells),
        Cmd::Rewind { step_id } => {
            let w = Workspace::lock(&root, true)?;
            show_rewind(match step_id {
                Some(id) => w.rewind_to(id)?,
                None => w.undo_latest()?,
            })
        }
        Cmd::Diff { step_id } => {
            let w = Workspace::lock(&root, false)?;
            let id = match step_id {
                Some(id) => id,
                None => {
                    w.ledger()
                        .read()?
                        .last()
                        .context("empty timeline")?
                        .snapshot_id
                }
            };
            let snap = w.inspect(id)?;
            let (paths, revision) = snap.delta()?;
            println!(
                "Checkpoint #{id} → current workspace · {} changed paths",
                paths.len()
            );
            print!("{}", tui::diff(&root, &snap, &paths));
            println!("Revision {revision}");
            Ok(())
        }
        #[cfg(target_os = "macos")]
        Cmd::AxTest { external } => ax_check::run(external),
        Cmd::Bench => benchmark::run(&root),
        #[cfg(feature = "ui")]
        Cmd::Demo { ui } => demo(ui),
        #[cfg(not(feature = "ui"))]
        Cmd::Demo {} => demo(false),
    }
}
fn rewind(root: &Path, step: u64) -> Result<()> {
    show_rewind(Workspace::lock(root, true)?.rewind_to(step)?)
}
fn show_rewind(s: StepRecord) -> Result<()> {
    let step = s.snapshot_id;
    println!(
        "Rewound before step {step} | restored={} | SHA-256 verified | {:.3} ms",
        s.changed_files.len(),
        s.ms()
    );
    Ok(())
}
// Keep terminal controls in untrusted output visible, including bidi overrides.
fn printable(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in ghost_core::firewall::redact(value).chars() {
        match ch {
            '\n' | '\t' => out.push(ch),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                out.extend(ch.escape_unicode());
            }
            c if c.is_control() => out.extend(c.escape_default()),
            _ => out.push(ch),
        }
    }
    out
}
fn confirm(a: &Action, reason: &str) -> Result<()> {
    ensure!(
        io::stdin().is_terminal(),
        "confirmation required ({reason}), non-interactive execution refused"
    );
    let raw = serde_json::to_string(a)?;
    ensure!(
        ghost_core::firewall::redact(&raw) == raw,
        "secret detected, refusing an obscured approval"
    );
    eprint!(
        "╭─ GhostOS firewall · one action only\n│ Review {}\n│ {reason}\n╰─ Type yes to approve this action only: ",
        printable(&raw)
    );
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    ensure!(line.trim() == "yes", "declined");
    Ok(())
}
fn run(
    root: &Path,
    actions: Vec<Action>,
    mode: SafetyMode,
    timeout: Duration,
    desktop: &Desktop,
    disposable_demo: bool,
) -> Result<()> {
    if mode == SafetyMode::Plan {
        let plan = serde_json::to_string_pretty(&actions)?;
        ensure!(
            plan == ghost_core::firewall::redact(&plan),
            "sensitive plan refused"
        );
        println!("{plan}");
        return Ok(());
    }
    for a in &actions {
        match a {
            #[cfg(windows)]
            Action::RunShell { command } => ghost_pty::validate_command(command)?,
            Action::UiFocus { app } => {
                desktop.preflight(Some(app))?;
            }
            Action::UiClick { .. } | Action::UiType { .. } => {
                desktop.preflight(None)?;
            }
            _ => {}
        }
    }
    let w = Workspace::lock(root, false)?;
    // Fail the whole plan before the first side effect on a known denial.
    for a in &actions {
        let decision = SafetyPolicy {
            root,
            mode,
            cow: true,
        }
        .check(a);
        if let Decision::Deny(reason) = decision {
            bail!("denied: {reason}")
        }
        if !disposable_demo && mode == SafetyMode::Guarded && !io::stdin().is_terminal() {
            ensure!(
                !matches!(decision, Decision::Confirm(_))
                    && !matches!(a,Action::WriteFile{path,..} if root.join(path).exists()),
                "confirmation required, non-interactive execution refused"
            );
        }
    }
    let cancelled = || CANCEL.load(Ordering::SeqCst) || w.interrupted();
    for action in actions {
        ensure!(!cancelled(), "cancelled");
        let policy = SafetyPolicy {
            root,
            mode,
            cow: true,
        };
        // Bind overwrite permission to the decision made before checkpointing.
        let replace = mode == SafetyMode::Autonomous
            || disposable_demo
            || matches!(&action,Action::WriteFile{path,..} if root.join(path).try_exists()?);
        match policy.check(&action) {
            Decision::Deny(reason) => bail!("denied: {reason}"),
            Decision::Allow if mode == SafetyMode::Guarded && !disposable_demo && replace => {
                confirm(&action, "overwrite existing file")?
            }
            Decision::Confirm(_)
                if disposable_demo
                    && matches!(&action, Action::DeleteFile{path} if path==Path::new("src/main.rs")) =>
                {}
            Decision::Confirm(reason) => confirm(&action, &reason)?,
            _ => {}
        }
        let start = Instant::now();
        let timestamp = now()?;
        let snap = if mode == SafetyMode::Guarded {
            w.begin_guarded(&action)?
        } else {
            w.begin(&action)?
        };
        let checkpoint = start.elapsed();
        let snapshot_ms = checkpoint.as_secs_f64() * 1000.;
        let mut record = StepRecord {
            step_id: snap.id,
            timestamp,
            action: Some(action.clone()),
            snapshot_id: snap.id,
            manifest_sha256: snap.digest.clone(),
            changed_files: vec![],
            spawned_pids: vec![],
            exit_code: None,
            latency_ms: 0,
            timing: None,
            status: "failed".into(),
        };
        let result = (|| -> Result<()> {
            if let Decision::Deny(why) = (SafetyPolicy {
                root,
                mode,
                cow: snap.cow,
            })
            .check(&action)
            {
                bail!("denied: {why}")
            }
            ensure!(!cancelled(), "cancelled");
            match action {
                Action::WriteFile { path, content } => {
                    Target::bind(root, &path, true)?.write(&content, replace)?
                }
                Action::ReadFile { path } => {
                    println!("{}", printable(&Target::bind(root, &path, false)?.read()?))
                }
                Action::DeleteFile { path } => Target::bind(root, &path, false)?.delete()?,
                Action::UiClick { title } => desktop.click(&title)?,
                Action::UiFocus { app } => desktop.focus(&app)?,
                Action::UiType { text } => desktop.type_text(&text)?,
                Action::RunShell { command } => {
                    let out = UnixPty.run(root, &command, timeout, &cancelled)?;
                    record.spawned_pids.push(out.pid);
                    record.exit_code = Some(out.exit_code);
                    print!("{}", printable(&out.stdout.replace("\r\n", "\n")));
                    eprint!("{}", printable(&out.stderr));
                    if out.timed_out {
                        record.status = "timeout".into();
                        bail!("PTY timeout")
                    }
                    if out.cancelled {
                        record.status = "cancelled".into();
                        bail!("PTY cancelled")
                    }
                    ensure!(out.exit_code == 0, "command exited {}", out.exit_code);
                }
            }
            Ok(())
        })();
        let diff = snap.delta();
        if let Ok((files, _)) = &diff {
            record.changed_files = files.clone()
        }
        if result.is_ok() && diff.is_ok() {
            record.status = "ok".into();
            record.exit_code = Some(0)
        }
        if let Ok((paths, _)) = &diff {
            if tui::save_diff(root, &snap, paths).is_err() {
                eprintln!("Preview unavailable");
            }
        }
        record.latency_ms = start.elapsed().as_millis();
        let mut timing = snap.timing(start.elapsed(), checkpoint);
        timing.after_sha256 = diff.as_ref().ok().map(|(_, digest)| digest.clone());
        record.timing = Some(timing);
        w.ledger().append(record.clone())?;
        println!(
            "step={} {} {:.3} ms backup={} snapshot_ms={snapshot_ms:.3} changes={}",
            snap.id,
            record.status,
            record.ms(),
            if snap.reused {
                "verified-reuse"
            } else if snap.patch_files().is_some() {
                "incremental"
            } else if snap.cow {
                "CoW"
            } else {
                "shadow"
            },
            printable(&format!("{:?}", record.changed_files))
        );
        result?;
        diff?;
    }
    Ok(())
}
fn demo(interactive: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let src = root.join("src/main.rs");
    fs::create_dir(root.join("src"))?;
    fs::write(&src, "fn main() { println!(\"GhostOS\"); }\n")?;
    fs::write(root.join("README.md"), "# Starter\n")?;
    let before = sha256(&src)?;
    println!("Offline mock project | src/main.rs SHA-256 {before}");
    run(
        &root,
        MockBackend.plan("accident")?,
        SafetyMode::Guarded,
        Duration::from_secs(5),
        &Desktop::default(),
        true,
    )?;
    ensure!(!src.try_exists()?, "expected missing src/main.rs");
    println!("Detected missing src/main.rs");
    if interactive {
        #[cfg(feature = "ui")]
        tui::run(&root, false, Some(2), false)?;
        if !src.try_exists()?
            || fs::read_to_string(root.join("README.md"))? != "# Updated project\n"
        {
            println!("Demo closed. The temporary project will be removed. Choose #2 and press Enter to keep the README edit.");
            return Ok(());
        }
    } else {
        rewind(&root, 2)?;
    }
    ensure!(
        sha256(&src)? == before
            && fs::read_to_string(root.join("README.md"))? == "# Updated project\n",
        "recovery mismatch"
    );
    println!("PASS src/main.rs restored 100% | SHA-256 {before} | step 1 preserved");
    Ok(())
}

fn report_checkpoint(s: &ghost_rewind::Snapshot, d: Duration) {
    println!(
        "step={} checkpoint={:.3} ms cow={} reuse={} incremental={} patch_files={} packed_base={}",
        s.id,
        d.as_secs_f64() * 1000.,
        s.cow,
        s.reused,
        s.patch_files().is_some() && !s.reused,
        s.patch_files().filter(|_| !s.reused).unwrap_or(0),
        s.packed_base()
    );
}

fn checkpoint(w: &Workspace) -> Result<(ghost_rewind::Snapshot, Duration)> {
    save_checkpoint(w, false)
}
fn save_checkpoint(w: &Workspace, pack_base: bool) -> Result<(ghost_rewind::Snapshot, Duration)> {
    let now = now()?;
    let start = Instant::now();
    let a = Action::RunShell {
        command: "checkpoint".into(),
    };
    let s = if pack_base {
        w.begin_packed(&a)?
    } else {
        w.begin_guarded(&a)?
    };
    finish_checkpoint(w, s, a, now, start)
}

fn finish_checkpoint(
    w: &Workspace,
    s: ghost_rewind::Snapshot,
    a: Action,
    now: u128,
    start: Instant,
) -> Result<(ghost_rewind::Snapshot, Duration)> {
    let d = start.elapsed();
    w.ledger().append(StepRecord {
        step_id: s.id,
        timestamp: now,
        action: Some(a),
        snapshot_id: s.id,
        manifest_sha256: s.digest.clone(),
        changed_files: vec![],
        spawned_pids: vec![],
        exit_code: Some(0),
        latency_ms: d.as_millis(),
        timing: Some(s.timing(d, d)),
        status: "checkpoint".into(),
    })?;
    Ok((s, start.elapsed()))
}
