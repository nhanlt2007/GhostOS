//! One reviewed file per candidate. Test processes never supply the bytes merged.
use super::*;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::process::{Command, Stdio};

fn suite(root: &Path) -> Result<&'static [&'static str]> {
    if root.join("Cargo.toml").is_file() {
        Ok(&["cargo", "test", "--offline"])
    } else if root.join("package.json").is_file() {
        Ok(&["npm", "test", "--offline"])
    } else if ["pyproject.toml", "pytest.ini", "tests", "setup.py"]
        .iter()
        .any(|p| root.join(p).exists())
    {
        Ok(&["python3", "-m", "pytest", "-q"])
    } else {
        bail!("no Cargo, npm or pytest project")
    }
}
fn rate(log: &str, success: bool) -> Option<u32> {
    let re =
        regex::Regex::new(r"(?i)\b([0-9]+) (passed|failed)\b|\b(pass|fail) ([0-9]+)\b").ok()?;
    let (mut pass, mut fail) = (0u64, 0u64);
    for c in re.captures_iter(log) {
        let n = c
            .get(1)
            .or_else(|| c.get(4))?
            .as_str()
            .parse::<u32>()
            .ok()? as u64;
        if c[0].to_ascii_lowercase().contains("pass") {
            pass += n
        } else {
            fail += n
        }
    }
    if pass + fail == 0 {
        return None;
    }
    Some(((10000 * pass / (pass + fail)) as u32).min(if success { 10000 } else { 9999 }))
}
#[cfg(unix)]
fn test(root: &Path, cmd: &[&str]) -> Result<(bool, String)> {
    use std::os::unix::process::CommandExt;
    let path = std::env::var_os("PATH").context("PATH missing")?;
    let tool = std::env::split_paths(&path)
        .map(|p| p.join(cmd[0]))
        .find(|p| p.is_absolute() && p.is_file() && !p.starts_with(root))
        .context("missing test program")?;
    let tools = if cmd[0] == "cargo" && tool.canonicalize()?.ends_with("rustup") {
        let output = Command::new(tool.with_file_name("rustup"))
            .args(["which", "cargo"])
            .current_dir("/")
            .output()?;
        ensure!(output.status.success(), "no default Rust toolchain");
        PathBuf::from(String::from_utf8(output.stdout)?.trim())
    } else {
        tool.canonicalize()?
    };
    let bin = tools.parent().context("missing bin directory")?;
    let base = bin.parent().context("missing tool prefix")?;
    ensure!(
        base.parent().is_some()
            && !root.starts_with(base)
            && !std::env::var_os("HOME").is_some_and(|h| Path::new(&h).starts_with(base)),
        "unsafe toolchain prefix"
    );
    let tmp = root
        .parent()
        .context("missing sandbox directory")?
        .canonicalize()?;
    let tmp = tmp.as_path();
    let log_file = tempfile::NamedTempFile::new_in(tmp)?;
    let log = log_file.as_file().try_clone()?;
    #[cfg(target_os = "macos")]
    let mut c = {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-D").arg(format!("BOX={}",tmp.display())).arg("-D").arg(format!("TOOLS={}",base.display())).arg("-p").arg(r#"(version 1)
(deny default)
(import "system.sb")
(allow mach-bootstrap syscall*)
(allow signal (target self))
(allow process-exec process-fork sysctl-read file-map-executable mach-lookup file-read-metadata)
(allow file-read* (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/dev") (subpath "/System") (subpath "/Library/Developer") (subpath "/Applications/Xcode.app") (subpath "/private/etc") (subpath "/opt/homebrew") (subpath (param "TOOLS")))
(allow file-read* file-write* (subpath (param "BOX")) (literal "/dev/null"))
(deny network*)"#).arg(&tools);
        c
    };
    #[cfg(target_os = "linux")]
    let mut c = {
        let mut c = Command::new("/usr/bin/bwrap");
        c.args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
        ]);
        for p in [
            Path::new("/usr"),
            Path::new("/bin"),
            Path::new("/lib"),
            Path::new("/lib64"),
            base,
        ] {
            if p.exists() && p != Path::new("/") {
                c.arg("--ro-bind").arg(p).arg(p);
            }
        }
        c.arg("--bind")
            .arg(tmp)
            .arg(tmp)
            .arg("--chdir")
            .arg(root)
            .arg(&tools);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let mut c = Command::new("/unsupported-ghost-sandbox");
    c.args(&cmd[1..])
        .env_clear()
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/opt/homebrew/bin", bin.display()),
        )
        .env("HOME", tmp)
        .env("CARGO_HOME", tmp.join("cargo"))
        .env("TMPDIR", tmp)
        .env("TMP", tmp)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CI", "true")
        .process_group(0);
    // Only async-signal-safe resource limit calls between fork and exec.
    unsafe {
        c.pre_exec(|| {
            for (resource, cap) in [
                (libc::RLIMIT_CPU, 60),
                (libc::RLIMIT_FSIZE, 128 * 1024 * 1024),
            ] {
                if libc::setrlimit(
                    resource,
                    &libc::rlimit {
                        rlim_cur: cap,
                        rlim_max: cap,
                    },
                ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = c.spawn().context("sandbox unavailable")?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() > Duration::from_secs(90)
            || CANCEL.load(Ordering::SeqCst)
            || log.metadata()?.len() > 1_048_576
        {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10))
    };
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    child.wait()?;
    let mut bytes = vec![];
    use std::io::Seek;
    let mut log = log;
    log.rewind()?;
    log.take(1_048_576).read_to_end(&mut bytes)?;
    Ok((
        status
            .context("test cancelled or resource limit")?
            .success(),
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}
#[cfg(not(unix))]
fn test(_: &Path, _: &[&str]) -> Result<(bool, String)> {
    bail!("no test sandbox available")
}
struct Candidate {
    i: usize,
    pass: u32,
    elapsed: Duration,
    diff: usize,
    patch: String,
    path: PathBuf,
    content: String,
    success: bool,
}
impl Candidate {
    fn key(&self) -> (bool, std::cmp::Reverse<u32>, Duration, usize) {
        (
            !self.success,
            std::cmp::Reverse(self.pass),
            self.elapsed,
            self.diff,
        )
    }
}
fn compete(
    root: &Path,
    i: usize,
    task: &str,
    model: &str,
    endpoint: &str,
    mock: bool,
) -> Result<Candidate> {
    let start = Instant::now();
    let cmd = suite(root)?;
    let mut plan = if mock {
        vec![Action::WriteFile {
            path: "src/answer.rs".into(),
            content: format!("pub fn answer() -> i32 {{ {} }}\n", [41, 42, 42][i]),
        }]
    } else {
        LocalOpenAiClient::new(endpoint, model)?.plan(&format!(
            "Write exactly one complete source file. {}. {task}",
            [
                "Prefer a minimal solution",
                "Prefer clarity",
                "Handle edge cases"
            ][i]
        ))?
    };
    ensure!(plan.len() == 1, "expected a single edit");
    let action = plan.remove(0);
    ensure!(
        matches!(
            (SafetyPolicy {
                root,
                mode: SafetyMode::Guarded,
                cow: false
            })
            .check(&action),
            Decision::Allow
        ),
        "edit blocked by policy"
    );
    let Action::WriteFile { path, content } = action else {
        bail!("expected a file edit")
    };
    ensure!(path.is_relative() && path.components().all(|p|matches!(p,std::path::Component::Normal(n) if !n.to_string_lossy().starts_with('.'))) && matches!(path.extension().and_then(|x|x.to_str()),Some("rs"|"py"|"js"|"ts"|"jsx"|"tsx")),"requires a relative source file");
    ensure!(
        ghost_core::firewall::redact(&content) == content,
        "sensitive output cannot be reviewed"
    );
    let old = if root.join(&path).try_exists()? {
        Target::bind(root, &path, false)?.read()?
    } else {
        String::new()
    };
    ensure!(
        old != content && old.len() + content.len() <= 65536,
        "empty or oversized change"
    );
    ensure!(
        ghost_core::firewall::redact(&old) == old,
        "sensitive input cannot be reviewed"
    );
    let delta = similar::TextDiff::configure()
        .timeout(Duration::from_millis(60))
        .diff_lines(&old, &content);
    let patch = delta.unified_diff().context_radius(2).to_string();
    let diff = delta
        .iter_all_changes()
        .filter(|c| c.tag() != similar::ChangeTag::Equal)
        .map(|c| c.value().len())
        .sum();
    Target::bind(root, &path, true)?.write(&content, true)?;
    let (ok, output) = test(root, cmd)?;
    let pass = rate(&output, ok).with_context(|| {
        format!(
            "no supported test summary: {}",
            printable(&output.chars().take(320).collect::<String>())
        )
    })?;
    Ok(Candidate {
        i,
        pass,
        elapsed: start.elapsed(),
        diff,
        patch,
        path,
        content,
        success: ok && pass == 10000,
    })
}
pub(super) fn run(
    root: &Path,
    task: &str,
    models: &[String],
    endpoint: &str,
    context: Option<&Path>,
    mock: bool,
) -> Result<()> {
    ensure!(
        matches!(models.len(), 1..=3),
        "select one to three model names"
    );
    ensure!(
        cfg!(unix),
        "race requires an isolated test runner on this host"
    );
    suite(root)?;
    let w = Workspace::lock(root, false)?;
    let mut prompt = task.to_string();
    if let Some(path) = context {
        ensure!(path.is_relative(), "relative context required");
        let text = Target::bind(root, path, false)?.read()?;
        ensure!(text.len() <= 16384, "context limit 16 KiB");
        prompt.push_str(&format!("\nSource {}:\n{text}", path.display()));
    }
    let (s, d) = checkpoint(&w)?;
    let start = Instant::now();
    let dirs = (0..3)
        .map(|_| tempfile::tempdir())
        .collect::<io::Result<Vec<_>>>()?;
    let paths: Vec<_> = dirs
        .iter()
        .map(|t| {
            #[cfg(unix)]
            fs::set_permissions(
                t.path(),
                std::os::unix::fs::PermissionsExt::from_mode(0o700),
            )?;
            ghost_core::private_dir(t.path(), true)?;
            Ok(t.path().canonicalize()?.join("project"))
        })
        .collect::<Result<Vec<_>>>()?;
    let cow = std::thread::scope(|scope| {
        paths
            .iter()
            .map(|p| scope.spawn(|| s.fork(p)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| {
                h.join()
                    .map_err(|_| anyhow::anyhow!("fork worker failed"))?
            })
            .collect::<Result<Vec<_>>>()
    })?;
    println!(
        "step={} checkpoint={:.3} ms forks+verify={:.3} ms CoW={cow:?}",
        s.id,
        d.as_secs_f64() * 1000.,
        start.elapsed().as_secs_f64() * 1000.
    );
    let prompt = &prompt;
    let mut candidates = std::thread::scope(|scope| {
        let handles = paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                scope
                    .spawn(move || compete(p, i, prompt, &models[i % models.len()], endpoint, mock))
            })
            .collect::<Vec<_>>();
        let mut results = vec![];
        for h in handles {
            match h.join() {
                Ok(Ok(c)) => results.push(c),
                Ok(Err(e)) => eprintln!("candidate rejected: {e}"),
                Err(_) => eprintln!("candidate failed"),
            }
        }
        results
    });
    candidates.sort_by_key(Candidate::key);
    for c in &candidates {
        println!(
            "#{} {} {:.2}% {:.3} ms {} changed bytes",
            c.i + 1,
            if mock {
                "fixture"
            } else {
                &models[c.i % models.len()]
            },
            c.pass as f64 / 100.,
            c.elapsed.as_secs_f64() * 1000.,
            c.diff
        )
    }
    let best = candidates.first().context("no candidate completed")?;
    ensure!(best.success, "no fully passing candidate");
    println!(
        "Winner #{} {:?}\n{}",
        best.i + 1,
        best.path,
        printable(&best.patch)
    );
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        println!("Preview only");
        return Ok(());
    }
    println!("Press m to merge this file, any other key to discard");
    crossterm::terminal::enable_raw_mode()?;
    let input = (|| -> Result<crossterm::event::Event> {
        let start = Instant::now();
        while !crossterm::event::poll(Duration::from_millis(100))? {
            ensure!(
                !w.interrupted()
                    && !CANCEL.load(Ordering::SeqCst)
                    && start.elapsed() < Duration::from_secs(60),
                "merge cancelled"
            );
        }
        Ok(crossterm::event::read()?)
    })();
    crossterm::terminal::disable_raw_mode()?;
    if matches!(input?,crossterm::event::Event::Key(k) if k.code==crossterm::event::KeyCode::Char('m'))
    {
        ensure!(
            s.current()? && !w.interrupted(),
            "workspace changed, merge aborted"
        );
        let action = Action::WriteFile {
            path: best.path.clone(),
            content: best.content.clone(),
        };
        ensure!(
            matches!(
                (SafetyPolicy {
                    root,
                    mode: SafetyMode::Guarded,
                    cow: s.cow
                })
                .check(&action),
                Decision::Allow
            ),
            "merge blocked"
        );
        Target::bind(root, &best.path, true)?.write(&best.content, true)?;
        println!("Merged. Undo with ghost rewind {}", s.id)
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts() {
        assert_eq!(
            rate("test result: FAILED. 2 passed; 1 failed;", false),
            Some(6666)
        );
        assert_eq!(rate("3 passed in 0.04", true), Some(10000));
        assert_eq!(rate("3 PASSED, 1 FAILED", false), Some(7500));
        assert_eq!(rate("# pass 0\n# fail 2", false), Some(0));
        assert_eq!(rate("0 passed", true), None);
    }
}
