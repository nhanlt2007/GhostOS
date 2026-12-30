"""Measure complete CLI operations on disposable, equally populated Git repositories."""
import argparse, hashlib, json, math, os, shutil, subprocess, tempfile, time
from pathlib import Path

exe = Path(__file__).resolve().parents[1]/"ghost"

def run(directory, *args):
    env = {k:v for k,v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
    return subprocess.check_output(args, cwd=directory, env=env, timeout=300, text=True)

def digest(src):
    h = hashlib.sha256()
    for p in sorted(src.iterdir()):
        assert p.is_file() and not p.is_symlink()
        h.update(p.name.encode())
        h.update(hashlib.sha256(p.read_bytes()).digest())
    return h.digest()

def measure(n, rounds, tmp):
    roots = {}
    for name in ("Git","cp -r","GhostOS"):
        root = tmp/name
        roots[name] = root
        src = root/"src"
        src.mkdir(parents=True)
        for i in range(n):
            (src/f"f{i}.rs").write_bytes(f"pub const N: usize = {i};\n".encode().ljust(1024,b" "))
        run(root,"git","init","-q")
        run(root,"git","config","user.name","Benchmark")
        run(root,"git","config","user.email","bench@example.invalid")
        run(root,"git","config","core.hooksPath",os.devnull)
        run(root,"git","add","src")
        run(root,"git","commit","-qm","base")
    rows = []
    for i in range(rounds):
        order = list(roots)
        expected = None
        for name in order[i%3:]+order[:i%3]:
            root = roots[name]
            src = root/"src"
            backup = tmp/"backup"
            (src/"f0.rs").write_text(f"// checkpoint {i}\n")
            before = digest(src)
            if expected is None:
                expected = before
            assert expected==before
            start = time.perf_counter_ns()
            if name=="Git":
                run(root,"git","add","src")
                run(root,"git","commit","-qm",f"step {i}")
            elif name=="cp -r":
                run(root,"cp","-r",src,backup)
            else:
                result = run(root,exe,"checkpoint")
                if "cow=true reuse=false" not in result:
                    raise RuntimeError(f"Expected a fresh native clone, got {result}")
            save = time.perf_counter_ns()-start
            for j in range(10):
                (src/f"f{j}.rs").write_text("// modified\n")
                (src/f"f{j+10}.rs").unlink()
                (src/f"new{j}.rs").write_text("// added\n")
            start = time.perf_counter_ns()
            if name=="Git":
                run(root,"git","reset","--hard","HEAD")
                run(root,"git","clean","-fd","--","src")
            elif name=="cp -r":
                shutil.rmtree(src)
                run(root,"cp","-r",backup,src)
            else:
                run(root,exe,"rewind",result.split()[0].split("=")[1])
            restore = time.perf_counter_ns()-start
            assert digest(src)==expected
            if backup.exists():
                shutil.rmtree(backup)
            rows.append(dict(files=n,round=i+1,method=name,snapshot_ns=save,rewind_ns=restore))
            print(n,i+1,name,f"{save/1e6:.3f} ms / {restore/1e6:.3f} ms",flush=True)
    return rows

def table(data):
    print("| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |")
    print("|---:|:---|---:|---:|---:|---:|")
    for n,method in sorted({(r["files"],r["method"]) for r in data}):
        rows = [r for r in data if (r["files"],r["method"])==(n,method)]
        vals = [sorted(r[k] for r in rows)[math.ceil(len(rows)*q)-1]/1e6
                for k in ("snapshot_ns","rewind_ns") for q in (0.5,0.99)]
        print(f"| {n:,} | {method} | "+" | ".join(f"{v:.3f}" for v in vals)+" |")

if __name__=="__main__":
    ap=argparse.ArgumentParser()
    ap.add_argument("--rounds",type=int,default=10)
    ap.add_argument("--sizes",type=int,nargs="+",default=[1000,5000,10000])
    ap.add_argument("--output",type=Path,default=Path("benchmarks/results.json"))
    args=ap.parse_args()
    assert 1<=args.rounds<=100 and all(20<=s<50000 for s in args.sizes)
    data=[]
    for n in args.sizes:
        with tempfile.TemporaryDirectory() as tmp:
            data.extend(measure(n,args.rounds,Path(tmp)))
            args.output.write_text(json.dumps(data,indent=2)+"\n")
    table(data)
