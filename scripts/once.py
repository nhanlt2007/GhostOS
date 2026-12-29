#!/usr/bin/env python3
"""Noninteractive one-shot GhostOS launcher. Each invocation owns one process group."""
import os
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

def run_once(command, seconds, log):
    child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log,
                             stderr=subprocess.STDOUT, start_new_session=True)
    def send(sig):
        try:
            os.killpg(child.pid, sig)
        except ProcessLookupError:
            pass

    def interrupt(signum, frame):
        raise KeyboardInterrupt

    previous = {sig: signal.signal(sig, interrupt)
                for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        try:
            rc = child.wait(timeout=seconds)
            return rc if rc >= 0 else 128 - rc
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as e:
            # SIGINT lets the Rust runtime cancel and reap its separate PTY session.
            send(signal.SIGINT)
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                send(signal.SIGTERM)
                try:
                    child.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    send(signal.SIGKILL)
            return 124 if isinstance(e, subprocess.TimeoutExpired) else 130
    finally:
        send(signal.SIGKILL)
        child.wait()
        for sig, handler in previous.items():
            signal.signal(sig, handler)

def main():
    args=sys.argv[1:]
    if not args:
        sys.exit('Usage: scripts/once.py run "task" --mode plan | ax-test | demo | bench')
    seconds=int(os.environ.get('GHOST_DEADLINE', '30' if args==['ax-test'] else '300'))
    if seconds<=0:
        sys.exit('GHOST_DEADLINE must be positive')
    with tempfile.NamedTemporaryFile(prefix='ghost-',suffix='.log',delete=False) as log:
        print('Log',log.name,flush=True)
        rc=run_once([ROOT/'ghost',*args],seconds,log)
        log.write(f'\nexit={rc}\n'.encode())
    sys.stdout.buffer.write(Path(log.name).read_bytes())
    return rc

if __name__=='__main__':
    sys.exit(main())
