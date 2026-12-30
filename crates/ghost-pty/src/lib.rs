//! Non-interactive PTY sessions with bounded capture and group cleanup.
use anyhow::Result;
#[cfg(unix)]
use anyhow::{ensure, Context};
#[cfg(unix)]
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(unix)]
use std::{
    io::{ErrorKind, Read},
    thread,
    time::Instant,
};
/// Result of one shell session.
#[derive(Debug)]
pub struct Output {
    /// Terminal output (including terminal newline translation).
    pub stdout: String,
    /// Separate shell diagnostics.
    pub stderr: String,
    /// Shell status, 124 for timeout or 130 for cancellation.
    pub exit_code: i32,
    /// Wall clock duration.
    pub duration_ms: f64,
    /// Leader of the newly created process group.
    pub pid: u32,
    /// Initial working directory.
    pub cwd: PathBuf,
    /// Whether the deadline expired.
    pub timed_out: bool,
    /// Whether the caller stopped the command.
    pub cancelled: bool,
}
/// Replaceable terminal implementation.
pub trait Terminal {
    /// Run until completion, deadline, or cancellation.
    fn run(
        &self,
        cwd: &Path,
        command: &str,
        limit: Duration,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Output>;
}
/// Native PTY on Unix. Each spawn creates a fresh session via setsid.
pub struct UnixPty;
#[cfg(unix)]
struct Active(std::path::PathBuf);
#[cfg(unix)]
impl Active {
    fn publish(root: &Path, pid: u32) -> Result<Option<Self>> {
        use std::io::Write;
        let meta = root.join(".ghostos");
        if !meta.try_exists()? {
            return Ok(None);
        }
        ghost_core::private_dir(&meta, false)?;
        let path = meta.join("active.pid");
        let mut f = ghost_core::internal_file(&path, true)?;
        f.set_len(0)?;
        write!(f, "{pid}")?;
        Ok(Some(Self(path)))
    }
}
#[cfg(unix)]
impl Drop for Active {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
#[cfg(unix)]
const MAX: usize = 1024 * 1024;
#[cfg(unix)]
struct Group {
    id: i32,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reaped: bool,
}
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // Only target a fresh, locally owned session. Never replay ledger PIDs.
        unsafe {
            libc::killpg(self.id, libc::SIGKILL);
        }
        if !self.reaped {
            let _ = self.child.wait();
        }
    }
}
#[cfg(unix)]
fn drain(reader: &mut dyn Read, bytes: &mut Vec<u8>) -> Result<()> {
    let mut buf = [0; 16384];
    for _ in 0..128 {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n.min(MAX - bytes.len())]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
#[cfg(unix)]
impl Terminal for UnixPty {
    fn run(
        &self,
        cwd: &Path,
        command: &str,
        limit: Duration,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Output> {
        let start = Instant::now();
        let cwd = cwd.canonicalize()?;
        // A private FIFO bounds stderr storage even if a process emits unbounded data.
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        let temp = tempfile::tempdir()?;
        let errors = temp.path().join("stderr");
        let name = std::ffi::CString::new(errors.as_os_str().as_bytes())?;
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut diagnostics = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&errors)?;
        let mut err = Vec::new();
        let pair = native_pty_system().openpty(PtySize::default())?;
        let fd = pair.master.as_raw_fd().context("missing PTY descriptor")?;
        // The duplicate reader shares file status flags with this descriptor.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        ensure!(
            flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0,
            "cannot configure PTY"
        );
        let mut reader = pair.master.try_clone_reader()?;
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("TERM", "dumb");
        cmd.cwd(&cwd);
        cmd.args(["-c", r#"exec /bin/sh -c "$1" 2>"$2""#, "ghost", command]);
        cmd.arg(&errors);
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let pid = child
            .process_id()
            .filter(|p| *p > 1 && *p <= i32::MAX as u32)
            .context("missing PTY PID")?;
        let mut group = Group {
            id: pid as i32,
            child,
            reaped: false,
        };
        let _published = Active::publish(&cwd, pid)?;
        let mut bytes = Vec::new();
        let (exit_code, timed_out, cancelled) = loop {
            drain(&mut reader, &mut bytes)?;
            drain(&mut diagnostics, &mut err)?;
            if let Some(status) = group.child.try_wait()? {
                group.reaped = true;
                break (status.exit_code() as i32, false, false);
            }
            if cancel() {
                break (130, false, true);
            }
            if start.elapsed() >= limit {
                break (124, true, false);
            }
            thread::sleep(Duration::from_millis(4));
        };
        drop(group);
        drain(&mut reader, &mut bytes)?;
        drain(&mut diagnostics, &mut err)?;

        Ok(Output {
            stdout: String::from_utf8_lossy(&bytes).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
            pid,
            cwd,
            exit_code,
            timed_out,
            cancelled,
            duration_ms: start.elapsed().as_secs_f64() * 1e3,
        })
    }
}
#[cfg(windows)]
impl Terminal for UnixPty {
    fn run(&self, _: &Path, _: &str, _: Duration, _: &dyn Fn() -> bool) -> Result<Output> {
        anyhow::bail!("PTY unavailable on Windows")
    }
}
#[cfg(all(unix, test))]
mod tests {
    use super::*;
    #[test]
    fn captures_channels_and_status() -> Result<()> {
        let t = tempfile::tempdir()?;
        let out = UnixPty.run(
            t.path(),
            "printf hi; printf err >&2; exit 7",
            Duration::from_secs(3),
            &|| false,
        )?;
        assert_eq!(
            (&*out.stdout, &*out.stderr, out.exit_code),
            ("hi", "err", 7)
        );
        assert_eq!(out.cwd, t.path().canonicalize()?);
        Ok(())
    }
    #[test]
    fn caps_large_diagnostics() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let out = UnixPty.run(
            temp.path(),
            "head -c 1100000 /dev/zero >&2; printf done",
            Duration::from_secs(5),
            &|| false,
        )?;
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stderr.len(), MAX);
        assert_eq!(out.stdout, "done");
        Ok(())
    }
    #[test]
    fn kills_on_timeout_and_cancel() -> Result<()> {
        let t = tempfile::tempdir()?;
        for c in [false, true] {
            let out = UnixPty.run(
                t.path(),
                "sleep 10 & wait",
                Duration::from_millis(100),
                &|| c,
            )?;
            assert_eq!(out.cancelled, c);
            assert_eq!(out.timed_out, !c);
            assert!(out.duration_ms < 3000.0);
            for _ in 0..50 {
                if unsafe { libc::killpg(out.pid as i32, 0) } != 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            assert_ne!(unsafe { libc::killpg(out.pid as i32, 0) }, 0);
        }
        Ok(())
    }
}
