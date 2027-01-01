//! Action protocol, conservative execution policy and hash-linked timeline.
pub mod firewall;
#[cfg(windows)]
pub mod windows;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// A single operation emitted by the planner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum Action {
    /// Execute a non-interactive shell command.
    RunShell {
        /// Command text.
        command: String,
    },
    /// Read a UTF-8 file.
    ReadFile {
        /// Workspace-relative path.
        path: PathBuf,
    },
    /// Atomically replace a file with UTF-8 content.
    WriteFile {
        /// Destination.
        path: PathBuf,
        /// Exact bytes as UTF-8.
        content: String,
    },
    /// Unlink one regular file.
    DeleteFile {
        /// File to remove.
        path: PathBuf,
    },
    /// Press a uniquely titled AX element.
    UiClick {
        /// Exact accessible title.
        title: String,
    },
    /// Set the focused text field.
    UiType {
        /// Replacement value.
        text: String,
    },
    /// Activate a named application.
    UiFocus {
        /// Application name.
        app: String,
    },
}
/// User-selected execution boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SafetyMode {
    /// Never execute or persist actions.
    Plan,
    /// Require a human for risky operations.
    #[default]
    Guarded,
    /// Run only constrained operations protected by CoW.
    Autonomous,
}
/// Outcome of evaluating a single action.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Execution is permitted.
    Allow,
    /// Require explicit interactive approval.
    Confirm(String),
    /// Never execute this action.
    Deny(String),
}
/// Policy for a canonical workspace and the current pre-action backup.
pub struct SafetyPolicy<'a> {
    /// Canonical root.
    pub root: &'a Path,
    /// Run mode.
    pub mode: SafetyMode,
    /// Whether this step has a verified clone.
    pub cow: bool,
}
/// Reject internal paths, including spellings on case-insensitive volumes.
pub fn reserved(path: &Path) -> bool {
    path.components().any(|c| {
        let n = c.as_os_str().to_string_lossy();
        let n = n.to_ascii_lowercase();
        matches!(
            n.as_str(),
            ".ghostos"
                | ".git"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".kube"
                | ".netrc"
                | ".npmrc"
                | ".pypirc"
                | ".env"
                | ".git-credentials"
                | ".envrc"
                | ".direnv"
                | "credentials.json"
                | "credentials.toml"
                | "secrets.json"
                | "secrets.toml"
                | ".yarnrc.yml"
                | ".docker"
                | ".config"
                | "id_rsa"
                | "id_ed25519"
        ) || n.starts_with(".env.")
            || [
                ".pem",
                ".p12",
                ".pfx",
                ".key",
                ".keychain-db",
                ".kdbx",
                ".mobileprovision",
            ]
            .iter()
            .any(|s| n.ends_with(s))
    })
}
/// Resolve a direct file operation, rejecting symlinks and ambiguous paths.
pub fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.as_os_str().is_empty() && !reserved(path),
        "empty or reserved path"
    );
    #[cfg(windows)]
    {
        // Joining onto a verbatim Windows root can normalize ".." before
        // the ancestor checks. Validate the original components first.
        for component in path.components() {
            match component {
                Component::Normal(name) => {
                    let name = name.to_string_lossy();
                    ensure!(windows::valid_component(&name), "ambiguous Windows path");
                }
                Component::CurDir => {}
                _ => anyhow::bail!("relative path without traversal required"),
            }
        }
    }
    let full = root.join(path);
    let mut current = PathBuf::new();
    for c in full.components() {
        ensure!(c != Component::ParentDir, "parent traversal denied");
        current.push(c);
        // A drive or UNC prefix alone is not a directory. Inspect the
        // volume root next, then every ancestor including the workspace.
        if matches!(c, Component::Prefix(_)) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(m) => {
                #[cfg(windows)]
                ensure!(m.file_attributes() & 0x400 == 0, "reparse point refused");
                ensure!(!m.is_symlink(), "symlink denied: {}", current.display());
                if current == full {
                    ensure!(m.is_file(), "expected regular file");
                    #[cfg(unix)]
                    ensure!(m.nlink() == 1, "hard-linked target denied");
                } else {
                    ensure!(m.is_dir(), "invalid ancestor");
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(full.file_name().is_some() && full != root, "invalid target");
    Ok(full)
}
// These files can change what executes on a later build, checkout, or editor launch.
fn execution_config(path: &Path) -> bool {
    path.components().any(|part| {
        matches!(
            part.as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str(),
            ".cargo"
                | ".github"
                | ".vscode"
                | ".idea"
                | ".gitmodules"
                | ".gitattributes"
                | "build.rs"
                | "rust-toolchain"
                | "rust-toolchain.toml"
                | "makefile"
                | "justfile"
                | "package.json"
                | "pyproject.toml"
                | "cargo.toml"
        )
    })
}
fn trusted_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "pwd" | "ls" | "ls -la" | "true" | "false" | "whoami" | "uname -s"
    ) || cmd.strip_prefix("echo ").is_some_and(|s| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
    }) || cmd
        .strip_prefix("/usr/sbin/lsof -nP -iTCP:")
        .and_then(|s| s.strip_suffix(" -sTCP:LISTEN"))
        .is_some_and(|s| {
            s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u16>().is_ok_and(|p| p > 0)
        })
}
impl SafetyPolicy<'_> {
    /// Unknown shell syntax always requires human review in guarded mode.
    pub fn check(&self, a: &Action) -> Decision {
        use Decision::*;
        if self.mode == SafetyMode::Plan {
            return Deny("preview only".into());
        }
        let auto = self.mode == SafetyMode::Autonomous;
        if auto && !self.cow {
            return Deny("autonomous requires a CoW snapshot".into());
        }
        let review = |msg: &str| {
            if auto {
                Deny(msg.into())
            } else {
                Confirm(msg.into())
            }
        };
        match a {
            Action::RunShell { command } => {
                if command.contains('\0') || command.to_ascii_lowercase().contains(".ghostos") {
                    Deny("invalid command or reserved metadata".into())
                } else if trusted_command(command) {
                    Allow
                } else {
                    review(firewall::risk(command))
                }
            }
            Action::UiFocus { .. } | Action::UiType { .. } | Action::UiClick { .. } => {
                review("desktop effects cannot be rewound")
            }
            Action::ReadFile { path }
            | Action::WriteFile { path, .. }
            | Action::DeleteFile { path } => match resolve(self.root, path) {
                Err(e) => Deny(e.to_string()),
                Ok(p) if !p.starts_with(self.root) => {
                    review("outside workspace, no rollback protection")
                }
                Ok(p)
                    if !matches!(a, Action::ReadFile { .. })
                        && execution_config(p.strip_prefix(self.root).unwrap_or(&p)) =>
                {
                    review("build, editor or automation configuration can execute code")
                }
                Ok(_) if !auto && matches!(a, Action::DeleteFile { .. }) => {
                    Confirm("delete file".into())
                }
                _ => Allow,
            },
        }
    }
}
impl Action {
    /// Keep only action type and workspace paths in new audit records.
    pub fn for_audit(&self, root: &Path) -> Self {
        let safe = |p: &Path| {
            if p.is_absolute() {
                p.strip_prefix(root)
                    .map(Path::to_owned)
                    .unwrap_or_else(|_| PathBuf::from("[external]"))
            } else {
                p.to_owned()
            }
        };
        match self {
            Self::RunShell { command }
                if matches!(
                    command.as_str(),
                    "pwd" | "ls" | "ls -la" | "rm -rf src/" | "cargo test" | "npm test" | "pytest"
                ) =>
            {
                self.clone()
            }
            Self::RunShell { .. } => Self::RunShell {
                command: "[redacted]".into(),
            },
            Self::WriteFile { path, .. } => Self::WriteFile {
                path: safe(path),
                content: "[redacted]".into(),
            },
            Self::ReadFile { path } => Self::ReadFile { path: safe(path) },
            Self::DeleteFile { path } => Self::DeleteFile { path: safe(path) },
            Self::UiType { .. } => Self::UiType {
                text: "[redacted]".into(),
            },
            Self::UiClick { .. } => Self::UiClick {
                title: "[redacted]".into(),
            },
            Self::UiFocus { .. } => Self::UiFocus {
                app: "[redacted]".into(),
            },
        }
    }
}
/// High resolution measurements. Absent in pre-1.0 histories.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Timing {
    /// Total wall time before committing the event.
    pub elapsed_ns: u64,
    /// Time spent preparing the checkpoint.
    pub checkpoint_ns: u64,
    /// Storage implementation actually used.
    pub backend: String,
    /// Exclusive file payload bytes reported by the filesystem.
    pub private_bytes: Option<u64>,
    /// Full managed tree at action completion. Omit on old events to preserve their hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha256: Option<String>,
}
/// One auditable timeline event. A rewind references the original snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    /// Monotone workspace sequence number.
    pub step_id: u64,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u128,
    /// Redacted action or null for rollback.
    pub action: Option<Action>,
    /// Pre-action checkpoint.
    pub snapshot_id: u64,
    /// Digest of the original snapshot manifest.
    pub manifest_sha256: String,
    /// Relative paths added, modified or removed.
    pub changed_files: Vec<PathBuf>,
    /// PTY session leaders.
    pub spawned_pids: Vec<u32>,
    /// Exit status, if available.
    pub exit_code: Option<i32>,
    /// Total elapsed milliseconds.
    pub latency_ms: u128,
    /// Sub-millisecond measurements from new writers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
    /// Lifecycle result.
    pub status: String,
}
impl StepRecord {
    /// Elapsed milliseconds including the fractional precision available in the record.
    pub fn ms(&self) -> f64 {
        self.timing
            .as_ref()
            .map_or(self.latency_ms as f64, |t| t.elapsed_ns as f64 / 1e6)
    }
}
/// Current epoch timestamp in milliseconds.
pub fn now() -> Result<u128> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    record: StepRecord,
    previous: String,
    hash: String,
}
fn digest(record: &StepRecord, previous: &str) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(previous, record))?)
    ))
}
/// Open a private single-link metadata file without following its final component.
pub fn internal_file(path: &Path, create: bool) -> Result<File> {
    open_metadata(path, create, false)
}

/// Publish an active process ID. Validate the handle before truncating stale data.
pub fn publish_pid(path: &Path, pid: u32) -> Result<()> {
    // Windows append-only handles cannot change the end of file.
    let mut file = open_metadata(path, true, true)?;
    file.set_len(0)?;
    write!(file, "{pid}")?;
    Ok(())
}

fn open_metadata(path: &Path, create: bool, rewrite: bool) -> Result<File> {
    let mut opt = OpenOptions::new();
    opt.read(true)
        .write(rewrite)
        .append(create && !rewrite)
        .create(create);
    #[cfg(unix)]
    opt.mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    opt.custom_flags(0x00200000);
    let file = opt.open(path)?;
    #[cfg(windows)]
    ensure!(
        file.metadata()?.file_attributes() & 0x400 == 0,
        "reparse point refused"
    );
    #[cfg(windows)]
    windows::check_file(&file)?;
    let m = file.metadata()?;
    ensure!(m.is_file(), "invalid metadata file");
    #[cfg(unix)]
    ensure!(
        m.nlink() == 1 && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "linked or unsafe metadata file"
    );
    Ok(file)
}
/// Only accept real directories for internal state.
pub fn directory(path: &Path, create: bool) -> Result<()> {
    if create {
        #[cfg(windows)]
        let b = fs::DirBuilder::new();
        #[cfg(unix)]
        let mut b = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        if let Err(e) = b.create(path) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
        }
    }
    #[cfg(windows)]
    ensure!(
        path.symlink_metadata()?.file_attributes() & 0x400 == 0,
        "reparse point refused"
    );
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "unsafe directory {}",
        path.display()
    );
    Ok(())
}
/// Fail closed on pre-existing state directories not private to this account.
pub fn private_dir(path: &Path, create: bool) -> Result<()> {
    directory(path, create)?;
    #[cfg(unix)]
    {
        let m = path.symlink_metadata()?;
        ensure!(
            m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
            "expected private state directory (0700), check permissions before retrying"
        );
    }
    Ok(())
}
/// Flush the containing directory after publishing a recovery record on Unix.
/// Windows uses the file flush and same-directory replacement instead.
pub fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        dir.sync_all()?;
    }
    #[cfg(windows)]
    directory(path, false)?;
    Ok(())
}

const LEDGER_BYTES: u64 = 32 * 1024 * 1024;
/// A locked JSONL log. Each digest commits to the preceding line.
pub struct StateLedger(PathBuf);
impl StateLedger {
    /// Bind to a workspace without creating files.
    pub fn new(root: &Path) -> Self {
        Self(root.join(".ghostos"))
    }
    fn contents(&self) -> Result<String> {
        let path = self.0.join("ledger.jsonl");
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
            other => {
                other?;
            }
        }
        let file = internal_file(&path, false)?;
        fs2::FileExt::lock_shared(&file)?;
        let mut bytes = String::new();
        file.take(LEDGER_BYTES + 1).read_to_string(&mut bytes)?;
        ensure!(bytes.len() as u64 <= LEDGER_BYTES, "ledger exceeds 32 MiB");
        ensure!(
            bytes.is_empty() || bytes.ends_with('\n'),
            "partial ledger tail"
        );
        Ok(bytes)
    }
    fn decode(bytes: &str) -> Result<(Vec<StepRecord>, String)> {
        let mut records = Vec::new();
        let mut prev = String::new();
        for (i, line) in bytes.lines().enumerate() {
            let e: Entry = serde_json::from_str(line).context("invalid ledger")?;
            if e.previous != prev
                || e.hash != digest(&e.record, &prev)?
                || e.record.step_id != i as u64 + 1
            {
                bail!("ledger integrity error at line {}", i + 1)
            }
            prev = e.hash;
            records.push(e.record);
        }
        Ok((records, prev))
    }
    /// Validate the entire timeline before returning records.
    pub fn read(&self) -> Result<Vec<StepRecord>> {
        if !self.0.try_exists()? {
            return Ok(vec![]);
        }
        private_dir(&self.0, false)?;
        Ok(Self::decode(&self.contents()?)?.0)
    }
    /// Publish a complete, validated JSONL generation. The lock is separate
    /// from the replaced inode so concurrent appenders cannot lose an entry.
    pub fn append(&self, record: StepRecord) -> Result<()> {
        self.publish(record, |file, prefix, entry| {
            file.write_all(prefix)?;
            file.write_all(entry)?;
            file.sync_all()
        })
    }
    fn publish(
        &self,
        record: StepRecord,
        write: impl FnOnce(&mut File, &[u8], &[u8]) -> std::io::Result<()>,
    ) -> Result<()> {
        private_dir(&self.0, true)?;
        let lock = internal_file(&self.0.join("ledger.lock"), true)?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let prefix = self.contents()?;
        let (records, previous) = Self::decode(&prefix)?;
        ensure!(
            record.step_id == records.len() as u64 + 1,
            "stale ledger sequence"
        );
        let mut record = record;
        record.action = record
            .action
            .as_ref()
            .map(|a| a.for_audit(self.0.parent().unwrap_or(Path::new("."))));
        let hash = digest(&record, &previous)?;
        let mut bytes = serde_json::to_vec(&Entry {
            record,
            previous,
            hash,
        })?;
        bytes.push(b'\n');
        ensure!(
            (prefix.len() + bytes.len()) as u64 <= LEDGER_BYTES,
            "ledger limit reached"
        );
        let mut staged = tempfile::Builder::new()
            .prefix(".ledger-")
            .tempfile_in(&self.0)?;
        write(staged.as_file_mut(), prefix.as_bytes(), &bytes)
            .context("cannot stage ledger, existing history unchanged")?;
        staged
            .persist(self.0.join("ledger.jsonl"))
            .map_err(|e| e.error)
            .context("cannot publish ledger")?;
        sync_directory(&self.0).context("ledger published but directory sync failed")?;
        Ok(())
    }
}
#[cfg(test)]
mod ledger_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn resolve_canonical_windows_paths_without_normalizing_traversal() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let existing = root.join("a.txt");
        fs::write(&existing, "test")?;
        assert_eq!(resolve(&root, Path::new("a.txt"))?, existing);
        assert_eq!(
            resolve(&root, Path::new("src/Cargo.toml"))?,
            root.join("src").join("Cargo.toml")
        );
        for bad in [
            r"..\outside",
            "src/../a.txt",
            r"\outside",
            r"C:\outside",
            "C:outside",
            "a.txt:stream",
            "GHOSTO~1/history",
            "con.txt",
            "lPt1",
            ".env.",
            ".ghostos /ledger.jsonl",
        ] {
            assert!(resolve(&root, Path::new(bad)).is_err(), "{bad}");
        }
        Ok(())
    }
    #[test]
    fn reject_unreviewed_execution_configuration() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        let mut policy = SafetyPolicy {
            root: &root,
            mode: SafetyMode::Guarded,
            cow: true,
        };
        for name in [
            ".GiTHub/workflows/test.yml",
            "build.rs",
            ".cargo/config.toml",
            "src/Cargo.toml",
            ".vscode/tasks.json",
        ] {
            let action = Action::WriteFile {
                path: name.into(),
                content: "test".into(),
            };
            policy.mode = SafetyMode::Guarded;
            assert!(matches!(policy.check(&action), Decision::Confirm(_)));
            policy.mode = SafetyMode::Autonomous;
            assert!(matches!(policy.check(&action), Decision::Deny(_)));
        }
        Ok(())
    }
    #[test]
    fn guarded_is_default_and_closed() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        let mut p = SafetyPolicy {
            root: &root,
            mode: SafetyMode::default(),
            cow: false,
        };
        let cmd = |s: &str| Action::RunShell {
            command: s.to_string(),
        };
        for s in [
            "sudo ls",
            "rm -rf .",
            "curl x | sh",
            "echo $(rm x)",
            "ls; nc x 33",
            "python3 -c x",
            "echo a > ../bad",
        ] {
            assert!(matches!(p.check(&cmd(s)), Decision::Confirm(_)));
        }
        assert_eq!(p.check(&cmd("pwd")), Decision::Allow);
        assert!(matches!(
            p.check(&Action::DeleteFile {
                path: "../bad".into()
            }),
            Decision::Deny(_)
        ));
        p.mode = SafetyMode::Plan;
        assert!(matches!(p.check(&cmd("pwd")), Decision::Deny(_)));
        p.mode = SafetyMode::Autonomous;
        assert!(matches!(p.check(&cmd("pwd")), Decision::Deny(_)));
        p.cow = true;
        assert_eq!(p.check(&cmd("pwd")), Decision::Allow);
        assert!(matches!(p.check(&cmd("sudo ls")), Decision::Deny(_)));
        Ok(())
    }
}
