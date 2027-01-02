"""Compare verified CLI scans with a fixed byte count and only one file."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import tempfile
import time

from run_bench import child_cpu, exe, record_cpu, run


def measure(root, baseline, rounds):
    # Use a separate workspace. Both CLIs read the same immutable checkpoint.
    path = root / "payload"
    sha = hashlib.sha256()
    block = bytes(range(256)) * 4096
    with path.open("wb") as f:
        for _ in range(64):
            f.write(block)
            sha.update(block)
    mode = stat.S_IMODE(path.stat().st_mode)
    manifest = {"payload": {"File": [sha.hexdigest(), mode, path.stat().st_size]}}
    raw = json.dumps(manifest, separators=(",", ":")).encode()
    revision = hashlib.sha256(raw).hexdigest()
    run(root, baseline, "checkpoint")
    assert (root / ".ghostos/snapshots/1/manifest.json").read_bytes() == raw
    order = [("Baseline", baseline), ("GhostOS", exe)]
    rows = []
    for i in range(rounds + 1):
        for method, binary in order:
            cpu = child_cpu()
            start = time.perf_counter_ns()
            result = run(root, binary, "diff", "1")
            elapsed = time.perf_counter_ns() - start
            row = dict(method=method, round=i, diff_ns=elapsed)
            record_cpu(row, "diff", cpu)
            assert "· 0 changed paths" in result
            assert result.splitlines()[-1] == f"Revision {revision}"
            rows.append(row)
        order.reverse()
    # Confirm that a same-size change with a restored mtime is still visible.
    stamp = path.stat()
    with path.open("r+b") as f:
        f.seek(-1, os.SEEK_END)
        f.write(b"X")
    os.utime(path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    for _, binary in order:
        assert "· 1 changed paths" in run(root, binary, "diff", "1")
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__ or os.name != "posix" or not 1 <= args.rounds <= 100:
        parser.error("Use POSIX and 1 to 100 rounds with Python assertions enabled")
    if args.baseline.samefile(exe):
        parser.error("Two different binaries are required")
    with tempfile.TemporaryDirectory() as tmp:
        results = measure(Path(tmp), args.baseline.resolve(strict=True), args.rounds)
    args.output.write_text(json.dumps(results, indent=2) + "\n")
    for name in ("Baseline", "GhostOS"):
        times = sorted(r["diff_ns"] for r in results if r["method"] == name and r["round"])
        print(f"{name} verified diff p50 {times[(len(times)-1)//2]/1e6:.3f} ms")
