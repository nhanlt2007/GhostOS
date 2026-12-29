//! GhostOS command line.
#[cfg(target_os = "macos")]
mod ax_check;
mod benchmark;
mod files;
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
    /// Verify the ledger and print a timeline.
    Log,
    /// Restore the state immediately before an action.
    Rewind { step_id: u64 },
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
    Demo,
}
fn main() -> Result<()> {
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
                    "{}\t{}\t{}\t{}\t{:?}\t{}\t{:?}",
                    s.step_id,
                    s.snapshot_id,
                    s.latency_ms,
                    s.status,
                    s.exit_code,
                    action,
                    s.changed_files
                );
            }
            Ok(())
        }
        Cmd::Status { ui } => {
            let log = StateLedger::new(&root).read()?;
            println!("workspace={root:?} events={} ledger=verified", log.len());
            if ui {
                println!(
                    "{}",
                    printable(&String::from_utf8(desktop.tree()?.compact()?)?)
                )
            }
            Ok(())
        }
        Cmd::Rewind { step_id } => rewind(&root, step_id),
        #[cfg(target_os = "macos")]
        Cmd::AxTest { external } => ax_check::run(external),
        Cmd::Bench => benchmark::run(&root),
        Cmd::Demo => demo(),
    }
}
fn rewind(root: &Path, step: u64) -> Result<()> {
    let s = Workspace::lock(root, true)?.rewind_to(step)?;
    println!(
        "Rewound before step {step} | restored={} | SHA-256 verified | {} ms",
        s.changed_files.len(),
        s.latency_ms
    );
    Ok(())
}
// Keep terminal controls in untrusted output visible, including bidi overrides.
fn printable(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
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
    eprint!(
        "Review {}\n{reason}\nType yes to approve this action only: ",
        printable(&serde_json::to_string(a)?)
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
        println!("{}", serde_json::to_string_pretty(&actions)?);
        return Ok(());
    }
    for a in &actions {
        match a {
            Action::UiFocus { app } => {
                desktop.require(Some(app))?;
            }
            Action::UiClick { .. } | Action::UiType { .. } => {
                desktop.require(None)?;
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
        let snapshot_ms = start.elapsed().as_secs_f64() * 1000.;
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
        let diff = snap.diff_files();
        if let Ok(files) = &diff {
            record.changed_files = files.clone()
        }
        if result.is_ok() && diff.is_ok() {
            record.status = "ok".into();
            record.exit_code = Some(0)
        }
        record.latency_ms = start.elapsed().as_millis();
        w.ledger().append(record.clone())?;
        println!(
            "step={} {} {} ms backup={} snapshot_ms={snapshot_ms:.3} changes={:?}",
            snap.id,
            record.status,
            record.latency_ms,
            if snap.reused {
                "verified-reuse"
            } else if snap.cow {
                "CoW"
            } else {
                "shadow"
            },
            record.changed_files
        );
        result?;
        diff?;
    }
    Ok(())
}
fn demo() -> Result<()> {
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
    rewind(&root, 2)?;
    ensure!(
        sha256(&src)? == before
            && fs::read_to_string(root.join("README.md"))? == "# Updated project\n",
        "recovery mismatch"
    );
    println!("PASS src/main.rs restored 100% | SHA-256 {before} | step 1 preserved");
    Ok(())
}
