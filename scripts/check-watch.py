"""Exercise the real watcher against both a missed hint and a visible addition."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time

GHOST = "ghost.exe" if os.name == "nt" else "ghost"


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


def run(root, log, exe, count, backend):
    src = root / "src"
    src.mkdir()
    for i in range(count):
        (src / f"f{i}").write_bytes(b"0" * 1024)
    file = src / "f2"
    with log.open("w") as output:
        proc = subprocess.Popen(
            [exe, "watch", "--backend", backend, "--poll-ms", "500", "--verify-every",
             "100" if backend == "native" else "3",
             "--max-checkpoints", "3", "--max-polls", "30"],
            cwd=root, stdout=output, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
        )
        try:
            wait_for(proc, log, 1)
            # Let the initial clone burst drain. A 10k-file clone can cause
            # FSEvents to request a mandatory full rescan before the first edit.
            if backend == "native":
                time.sleep(1)
            stamp = file.stat()
            file.write_bytes(b"1" * 1024)
            os.utime(file, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            trace = wait_for(proc, log, 2)
            assert f"watch backend={backend}" in trace, trace
            if backend == "native":
                assert "reason=native" in trace and "reason=audit" not in trace, trace
            else:
                assert "reason=audit" in trace and "reason=metadata" not in trace, trace
            if backend == "native":
                time.sleep(0.5)
            (src / "extra").write_text("created")
            trace = wait_for(proc, log, 3)
            assert proc.wait(timeout=10) == 0
            assert trace.count("incremental=true") == 2, trace
            if backend == "native":
                assert trace.count("reason=native") >= 2 and "reason=audit" not in trace, trace
                assert "reason=native " in trace, trace  # at least one ordinary OS event
            else:
                assert "reason=metadata" in trace, trace
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
    print(log.read_text())
    for step in (2, 1):
        subprocess.run([exe, "rewind", str(step)], cwd=root, check=True, timeout=60)
        assert not (src / "extra").exists() and len(list(src.iterdir())) == count
        for i in range(count):
            expected = b"1" if i == 2 and step == 2 else b"0"
            assert (src / f"f{i}").read_bytes() == expected * 1024
    print(f"PASS {backend} watcher and two independent {count:,}-file checks")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run without -O to enable verification")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", choices=["poll", "native"], default="poll")
    parser.add_argument("--bin-dir", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--files", type=int, default=10_000)
    args = parser.parse_args()
    if not 128 <= args.files <= 40_000:
        parser.error("Use 128 to 40,000 files")
    with tempfile.TemporaryDirectory() as tmp:
        workspace = Path(tmp) / "repo"
        workspace.mkdir()
        run(workspace, Path(tmp) / "watch.log", (args.bin_dir / GHOST).resolve(strict=True), args.files, args.backend)
