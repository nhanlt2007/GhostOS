"""Exercise the real watcher against both a missed hint and a visible addition."""
import os
from pathlib import Path
import subprocess
import tempfile
import time

EXE = Path(__file__).resolve().parents[1] / ("ghost.exe" if os.name == "nt" else "ghost")
COUNT = 10_000


def wait_for(proc, log, step):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        text = log.read_text()
        if f"step={step} " in text:
            return text
        if proc.poll() is not None:
            break
        time.sleep(0.02)
    raise RuntimeError(log.read_text())


def run(root, log):
    src = root / "src"
    src.mkdir()
    for i in range(COUNT):
        (src / f"f{i}").write_bytes(b"0" * 1024)
    file = src / "f2"
    with log.open("w") as output:
        proc = subprocess.Popen(
            [EXE, "watch", "--poll-ms", "500", "--verify-every", "3",
             "--max-checkpoints", "3", "--max-polls", "10"],
            cwd=root, stdout=output, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
        )
        try:
            wait_for(proc, log, 1)
            stamp = file.stat()
            file.write_bytes(b"1" * 1024)
            os.utime(file, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            trace = wait_for(proc, log, 2)
            assert "reason=audit" in trace and "reason=metadata" not in trace, trace
            (src / "extra").write_text("created")
            trace = wait_for(proc, log, 3)
            assert proc.wait(timeout=10) == 0
            assert "reason=metadata" in trace and trace.count("incremental=true") == 2, trace
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
    print(log.read_text())
    for step in (2, 1):
        subprocess.run([EXE, "rewind", str(step)], cwd=root, check=True, timeout=60)
        assert not (src / "extra").exists() and len(list(src.iterdir())) == COUNT
        for i in range(COUNT):
            expected = b"1" if i == 2 and step == 2 else b"0"
            assert (src / f"f{i}").read_bytes() == expected * 1024
    print("PASS watcher and two independent 10,000-file checks")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run without -O to enable verification")
    with tempfile.TemporaryDirectory() as tmp:
        workspace = Path(tmp) / "repo"
        workspace.mkdir()
        run(workspace, Path(tmp) / "watch.log")
