"""Capture real ratatui cells and drive the interactive path in a new disposable project."""
import json, os, pty, struct, subprocess, tempfile, termios, fcntl, time, select, sys
from pathlib import Path

exe = Path("./ghost").resolve()
frames = []
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    src = root / "src"
    src.mkdir()
    main = src / "main.rs"
    code = 'fn main() {\n    println!("Hello, world!");\n}\n'
    main.write_text(code)
    def capture(label):
        cells = json.loads(subprocess.check_output([exe, "ui", "--cells"], cwd=root))
        rendered = "\n".join("".join(c[0] for c in row) for row in cells)
        print("\n".join(row.rstrip() for row in rendered.splitlines()[:13]))
        frames.append({"label": label, "cells": cells})
        return rendered

    def interact(args, prompt, key, until=None):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH",24,116,0,0))
        with subprocess.Popen([exe,*args], cwd=root, stdin=slave, stdout=slave, stderr=slave) as proc:
            def wait(marker):
                buf = b""
                end = time.monotonic()+12
                while marker not in buf:
                    if time.monotonic() > end or proc.poll() is not None:
                        raise RuntimeError(repr(buf[-360:]))
                    if select.select([master],[],[],0.1)[0]:
                        buf += os.read(master,16384)
            try:
                wait(prompt)
                os.write(master,key)
                if until:
                    wait(until)
                    os.write(master,b"q")
                assert proc.wait(timeout=8)==0
            finally:
                if proc.poll() is None:
                    proc.kill()
                os.close(master)
                os.close(slave)
    interact(["demo","--ui"],b"Timeline",b"\r",b"Restored")
    assert not (root/".ghostos").exists() and main.read_text()==code
    subprocess.run([exe,"run","write","--mock"],cwd=root,check=True)
    assert "+Hello" in capture("A new file lands in the workspace")
    interact(["run","shell: rm -rf src/"],b"Type yes",b"yes\n")
    assert not src.exists()
    assert "-fn main" in capture("An approved shell command deletes src/")
    interact(["ui"],b"Timeline",b"\r",b"Restored")
    assert main.read_text()==code and (root/"ghost.txt").is_file()
    assert "Restored" in capture("Enter restores src/ and keeps the earlier edit")
Path(sys.argv[1]).write_text(json.dumps(frames))
