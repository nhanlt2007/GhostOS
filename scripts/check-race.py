"""End-to-end race, merge and rollback on a dependency-free disposable Rust crate."""
import json, os, pty, select, subprocess, sys, tempfile, time
from pathlib import Path

exe = Path("ghost").resolve()
with tempfile.TemporaryDirectory() as d:
    root = Path(d)
    (root/"Cargo.toml").write_text('[package]\nname="check_race"\nversion="0.1.0"\nedition="2021"\n')
    (root/"src").mkdir()
    (root/"src/lib.rs").write_text('mod answer;\n#[test] fn works(){assert_eq!(answer::answer(),42)}\n')
    # Same synthetic path inside the original project must be inaccessible to each fork.
    canary = root.resolve()/"original.txt"
    canary.write_text("untouched")
    with (root/"src/lib.rs").open("a") as source:
        source.write("#[test] fn isolated() { let file = "+json.dumps(str(canary))+";"
                     'assert!(std::fs::read(file).is_err());'
                     'assert!(std::fs::write(file,b"modified").is_err());'
                     'assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err()); }')
    argv = [exe, "race", "Write src/answer.rs with exactly this Rust source: pub fn answer() -> i32 { 42 }"]
    if "--live" not in sys.argv:
        argv.append("--mock")
    m,s = pty.openpty()
    with subprocess.Popen(argv,stdin=s,stdout=s,stderr=s,cwd=d) as p:
        out = b""
        deadline = time.monotonic()+130
        try:
            while time.monotonic()<deadline:
                if select.select([m],[],[],0.2)[0]:
                    out += os.read(m,8192)
                    if b"Press m" in out:
                        time.sleep(0.1)
                        os.write(m,b"m")
                        break
                elif p.poll() is not None:
                    break
            print(out.decode(errors="replace"),flush=True)
            assert p.wait(timeout=5)==0
        finally:
            if p.poll() is None:
                p.kill()
            os.close(m)
            os.close(s)
    answer = root/"src/answer.rs"
    assert canary.read_text()=="untouched"
    assert "42" in answer.read_text()
    assert not (root/"target").exists()
    subprocess.run([exe,"rewind","1"],check=True,cwd=root)
    assert not answer.exists()
