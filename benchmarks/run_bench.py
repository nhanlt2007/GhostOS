"""Measure complete CLI operations on disposable, equally populated Git repositories."""
import argparse, hashlib, json, math, os, shutil, subprocess, tempfile, time
from pathlib import Path

exe = Path(__file__).resolve().parents[1]/"ghost"

def run(directory, *args):
    env = {k:v for k,v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
    return subprocess.check_output(args, cwd=directory, env=env, timeout=300, text=True)

def digest(src, nested=False):
    h = hashlib.sha256()
    for p in sorted(src.iterdir()):
        if nested and p.name=="module":
            assert p.is_dir() and not p.is_symlink()
            h.update(b"module/")
            h.update(digest(p))
            continue
        assert p.is_file() and not p.is_symlink()
        h.update(p.name.encode())
        h.update(hashlib.sha256(p.read_bytes()).digest())
    return h.digest()

def state(root, structural):
    src = root / "src"
    assert src.is_dir() and not src.is_symlink()
    managed = {p.name for p in root.iterdir()} - {".git", ".ghostos"}
    if structural == "nested":
        assert managed == {"src"} and (src/"module").is_dir()
        return digest(src, nested=True)
    if structural:
        assert managed == {"src", "module"}
        module = root / "module"
        assert module.is_dir() and not module.is_symlink()
        return digest(src), digest(module)
    assert managed == {"src"}
    return digest(src)

def child_cpu():
    import resource
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime, usage.ru_stime

def record_cpu(row, op, before):
    for kind, start, end in zip(("user", "system"), before, child_cpu()):
        row[f"{op}_{kind}_us"] = round((end - start) * 1_000_000)

def measure(n, rounds, tmp, baseline=None, structural=False, incremental=False, paired=False, profile=False, packed=False, remove_src=False):
    roots = {}
    methods = ("Baseline","GhostOS") if baseline else ("Git","cp -r","GhostOS")
    for name in methods:
        root = tmp/name
        roots[name] = root
        src = root/"src"
        src.mkdir(parents=True)
        for i in range(n - 10 if structural else n):
            (src/f"f{i}.rs").write_bytes(f"pub const N: usize = {i};\n".encode().ljust(1024,b" "))
        if structural:
            module = (src if structural == "nested" else root) / "module"
            module.mkdir()
            for j in range(10):
                (module/f"m{j}.rs").write_bytes(b"// module\n".ljust(1024,b" "))
        run(root,"git","init","-q")
        run(root,"git","config","user.name","Benchmark")
        run(root,"git","config","user.email","bench@example.invalid")
        run(root,"git","config","core.hooksPath",os.devnull)
        run(root,"git","add","src",*(["module"] if structural and structural != "nested" else []))
        run(root,"git","commit","-qm","base")
    rows = []
    for i in range(-1 if incremental else 0,rounds):
        order = list(roots)
        expected = None
        offset = i % len(order)
        for name in order[offset:]+order[:offset]:
            binary = baseline if name == "Baseline" else exe
            root = roots[name]
            src = root/"src"
            backup = tmp/"backup"
            (src/"f0.rs").write_text(f"// checkpoint {i}\n")
            before = state(root, structural)
            if expected is None:
                expected = before
            assert expected==before
            packed_base = packed and name == "GhostOS"
            pack_now = packed_base and i == -1
            counters = {}
            if profile:
                cpu = child_cpu()
            start = time.perf_counter_ns()
            if name=="Git":
                run(root,"git","add","src")
                run(root,"git","commit","-qm",f"step {i}")
            elif name=="cp -r":
                run(root,"cp","-r",src,backup)
            else:
                result = run(root,binary,"checkpoint",*(["--pack-base"] if pack_now else []))
            save = time.perf_counter_ns()-start
            if profile:
                record_cpu(counters, "snapshot", cpu)
            if name not in ("Git","cp -r"):
                expected_cow = "cow=false" if pack_now else "cow=true"
                if expected_cow not in result.split() or "reuse=false" not in result.split():
                    raise RuntimeError(f"Unexpected checkpoint storage: {result}")
                if packed_base != ("packed_base=true" in result.split()):
                    raise RuntimeError(f"Unexpected base type: {result}")
                if incremental:
                    patch = (paired or name == "GhostOS") and i >= 0
                    if ("incremental=true" in result) != patch:
                        raise RuntimeError(f"Unexpected checkpoint backend: {result}")
                    step = int(result.split()[0].split("=")[1])
                    saved = root / ".ghostos" / "snapshots" / str(step)
            if incremental:
                if patch:
                    assert "patch_files=1" in result.split()
                    assert (saved/"parent").read_text()=="1"
                    assert not (saved/"data").exists()
                    assert sorted(p.relative_to(saved/"patch").as_posix() for p in (saved/"patch").rglob("*"))==["src","src/f0.rs"]
                elif pack_now:
                    pack = saved / "data.pack"
                    assert pack.is_file() and not (saved/"data").exists()
                    assert pack.stat().st_size == (n-1)*1024 + (src/"f0.rs").stat().st_size
                    counters["pack_bytes"] = pack.stat().st_size
                else:
                    assert (saved/"data"/"src").is_dir()
            if remove_src:
                counters["scenario"] = "remove-src"
                shutil.rmtree(src)
            elif structural:
                shutil.rmtree((src if structural == "nested" else root)/"module")
            else:
                for j in range(10):
                    (src/f"f{j}.rs").write_text("// modified\n")
                    (src/f"f{j+10}.rs").unlink()
                    (src/f"new{j}.rs").write_text("// added\n")
            if profile:
                cpu = child_cpu()
            start = time.perf_counter_ns()
            if name=="Git":
                run(root,"git","reset","--hard","HEAD")
                run(root,"git","clean","-fd","--","src")
            elif name=="cp -r":
                shutil.rmtree(src)
                run(root,"cp","-r",backup,src)
            else:
                rewound = run(root,binary,"rewind",result.split()[0].split("=")[1])
            restore = time.perf_counter_ns()-start
            if remove_src:
                assert f"restored={n}" in rewound.split()
            if profile:
                record_cpu(counters, "rewind", cpu)
            assert state(root, structural)==expected
            if profile:
                # Time a second, unchanged rewind separately. Both builds
                # receive the same added ledger entry before the next round.
                cpu = child_cpu()
                start = time.perf_counter_ns()
                unchanged = run(root, binary, "rewind", str(step))
                counters["unchanged_ns"] = time.perf_counter_ns() - start
                record_cpu(counters, "unchanged", cpu)
                assert "restored=0" in unchanged.split()
                assert state(root, structural)==expected
            if backup.exists():
                shutil.rmtree(backup)
            rows.append(dict(files=n,round=i+1,method=name,snapshot_ns=save,rewind_ns=restore,**counters))
            if incremental:
                rows[-1]["backend"] = "patch" if patch else "full"
                if packed:
                    rows[-1]["base_storage"] = "pack" if packed_base else "cow"
                manifest = (saved / "manifest.json").read_bytes()
                rows[-1]["manifest_bytes"] = len(manifest)
                if patch and name == "GhostOS":
                    version, parent, root_hash, edits = json.loads(manifest)
                    assert version == "delta-v1" and parent == 1 and len(root_hash) == 64
                    assert list(edits) == ["src/f0.rs"]
            if structural:
                rows[-1]["scenario"] = "remove-nested-module" if structural == "nested" else "remove-module"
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
    ap.add_argument("--baseline",type=Path,help="Alternate the current CLI with this older GhostOS executable instead of Git and cp")
    scenarios=ap.add_mutually_exclusive_group()
    scenarios.add_argument("--nested-module",action="store_true",help="Delete src/module while keeping its siblings")
    scenarios.add_argument("--remove-module",action="store_true",help="Compare recovery after deleting a separate ten-file directory")
    ap.add_argument("--output",type=Path)
    scenarios.add_argument("--incremental",action="store_true",help="Separate round zero (full base) from subsequent single-file checkpoints")
    scenarios.add_argument("--paired-incremental",action="store_true",help="Require one-file patches from BOTH release builds after round zero")
    ap.add_argument("--profile-rewind",action="store_true",help="Include child CPU times and a second, unchanged rewind in each paired incremental round")
    ap.add_argument("--pack-base",action="store_true",help="Compare a packed candidate base to the native CoW baseline on Unix")
    ap.add_argument("--remove-src",action="store_true",help="Remove every source file before each paired incremental rewind")
    args=ap.parse_args()
    if args.remove_src and not args.paired_incremental:
        ap.error("--remove-src requires --paired-incremental")
    if args.pack_base and (not args.paired_incremental or os.name != "posix"):
        ap.error("--pack-base requires POSIX and --paired-incremental")
    if args.profile_rewind and (not args.paired_incremental or os.name != "posix"):
        ap.error("--profile-rewind requires POSIX and --paired-incremental")
    args.incremental = args.incremental or args.paired_incremental
    if not 1<=args.rounds<=100 or not all(20<=s<50000 for s in args.sizes):
        ap.error("Use 1 to 100 rounds and 20 to 49,999 files")
    if not __debug__:
        ap.error("Run without -O to enable independent digest verification")
    if args.incremental and (not args.baseline or min(args.sizes)<128):
        ap.error("Incremental scenarios require --baseline and at least 128 files")
    if (args.remove_module or args.nested_module) and not args.baseline:
        ap.error("Directory scenarios require --baseline")
    if args.baseline:
        args.baseline = args.baseline.resolve(strict=True)
        if args.baseline.samefile(exe) or not args.output:
            ap.error("Use a distinct --baseline binary and specify --output")
    args.output = args.output or Path("benchmarks/results.json")
    data=[]
    for n in args.sizes:
        with tempfile.TemporaryDirectory() as tmp:
            data.extend(measure(n,args.rounds,Path(tmp),args.baseline,"nested" if args.nested_module else args.remove_module,args.incremental,args.paired_incremental,args.profile_rewind,args.pack_base,args.remove_src))
            args.output.write_text(json.dumps(data,indent=2)+"\n")
    table([row for row in data if row["round"]>0])
