//! Windows ConPTY runner for the portable, non-interactive command subset.
use super::*;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    mem::size_of_val,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    thread,
    time::Instant,
};
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
    SystemInformation::GetSystemDirectoryW,
};

fn builtin(command: &str) -> Result<&str> {
    match command {
        "pwd" => Ok("cd"),
        "ls" => Ok("dir /b"),
        "ls -la" => Ok("dir /a"),
        "true" => Ok("exit /b 0"),
        "false" => Ok("exit /b 1"),
        s if s.len() <= 1024
            && s.strip_prefix("echo ").is_some_and(|text| {
                text.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
            }) =>
        {
            Ok(s)
        }
        _ => anyhow::bail!("unsupported Windows terminal command"),
    }
}
/// Check the complete plan before an earlier operation can modify a file.
pub fn validate_command(command: &str) -> Result<()> {
    builtin(command).map(|_| ())
}
fn job() -> Result<OwnedHandle> {
    // SAFETY: anonymous job with default security, owned only by this call.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: typed structure and live handle for the duration of the call.
    if unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(job)
}
fn system_directory() -> Result<PathBuf> {
    let mut buf = [0u16; 1024];
    // SAFETY: buffer length is specified in UTF-16 code units.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(n > 0 && n < buf.len(), "system directory unavailable");
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}

impl Terminal for UnixPty {
    fn run(
        &self,
        cwd: &Path,
        command: &str,
        limit: Duration,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Output> {
        let line = builtin(command)?;
        let start = Instant::now();
        let cwd = cwd.canonicalize()?;
        let system = system_directory()?;
        let shell = system.join("cmd.exe");
        let job = job().context("configure Windows job")?;
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 32,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("open ConPTY")?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("open ConPTY reader")?;
        let mut writer = pair.master.take_writer().context("open ConPTY writer")?;
        let mut cmd = CommandBuilder::new(&shell);
        cmd.env_clear();
        cmd.env(
            "SystemRoot",
            system.parent().context("missing Windows root")?,
        );
        cmd.env("COMSPEC", &shell);
        cmd.env("PATH", &system);
        cmd.env("PROMPT", "$G");
        cmd.cwd(&cwd);
        // Disable AutoRun. Supply no input until the process is contained.
        cmd.args(["/d", "/q", "/v:off", "/k"]);
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .context("start Windows command interpreter")?;
        let assigned = child.as_raw_handle().is_some_and(|process| {
            // SAFETY: both handles are owned and still live here.
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) != 0 }
        });
        if !assigned {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error).context("assign terminal to Windows job");
        }
        let pid = child.process_id().context("missing Windows PID")?;
        let _active = Active::publish(&cwd, pid)?;
        let pump = thread::spawn(move || -> io::Result<Vec<u8>> {
            let mut buf = [0; 16384];
            let mut data = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => data.extend_from_slice(&buf[..n.min(MAX - data.len())]),
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(data)
        });
        if !cancel() && start.elapsed() < limit {
            // portable-pty requests PSEUDOCONSOLE_INHERIT_CURSOR. This
            // headless terminal starts at row 1, column 1.
            write!(writer, "\x1b[1;1R{line}\rexit %errorlevel%\r").context("send ConPTY input")?;
            writer.flush().context("flush ConPTY input")?;
        }
        let (exit_code, timed_out, cancelled) = loop {
            if cancel() {
                break (130, false, true);
            }
            if start.elapsed() >= limit {
                break (124, true, false);
            }
            if let Some(status) = child.try_wait()? {
                break (status.exit_code() as i32, false, false);
            }
            thread::sleep(Duration::from_millis(4));
        };
        drop(job);
        drop(writer);
        drop(pair);
        child.wait().context("wait for Windows terminal")?;
        let data = pump
            .join()
            .map_err(|_| anyhow::anyhow!("terminal reader failed"))?
            .context("read ConPTY output")?;
        Ok(Output {
            stdout: String::from_utf8_lossy(&data).into_owned(),
            stderr: String::new(),
            exit_code,
            duration_ms: start.elapsed().as_secs_f64() * 1000.,
            pid,
            cwd,
            timed_out,
            cancelled,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_terminal_status_and_cleanup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join(".ghostos"))?;
        let run = |text: &str, timeout: Duration, stop: bool| {
            UnixPty.run(dir.path(), text, timeout, &|| stop)
        };
        let limit = Duration::from_secs(10);
        let out = run("echo ghost-check", limit, false).context("echo")?;
        assert!(out.stdout.contains("ghost-check"));
        assert_eq!(out.exit_code, 0);
        assert_eq!(
            run("false", limit, false)
                .context("nonzero status")?
                .exit_code,
            1
        );
        assert!(
            run("pwd", Duration::ZERO, false)
                .context("timeout")?
                .timed_out
        );
        assert!(run("pwd", limit, true).context("cancel")?.cancelled);
        assert!(run("echo ok & dir", limit, false).is_err());
        assert!(!dir.path().join(".ghostos/active.pid").exists());
        Ok(())
    }
}
