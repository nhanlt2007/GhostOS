"""Compare recovery in isolated throwaway Git worktrees populated with local source."""
from pathlib import Path
from time import perf_counter
from statistics import median
import hashlib, json, os, shutil, subprocess, tempfile, argparse

ROOT=Path(__file__).resolve().parents[1]
def run(*args,cwd):
    result=subprocess.run(args,cwd=cwd,capture_output=True,text=True,timeout=120)
    if result.returncode:raise RuntimeError(result.stderr[:600])
    return result.stdout

def git(root,*args):
    return run('/usr/bin/git','-c','gc.auto=0','-c','core.hooksPath=/dev/null','-c','commit.gpgsign=false',
               '-c','core.fsmonitor=false','-c','user.email=local@example.invalid',
               '-c','user.name=GhostOS benchmark',*args,cwd=root)

def populate(root):
    cargo=Path(os.environ.get('CARGO_HOME',Path.home()/'.cargo'))/'registry/src'
    sdk=Path(run('xcrun','--show-sdk-path',cwd=root).strip())/'usr/include'
    count=total=0
    for name,base in [('rust',cargo),('headers',sdk)]:
        for src in sorted(base.rglob('*')):
            if src.is_symlink() or not src.is_file() or src.suffix not in ('.rs','.c','.h','.toml','.md','.json','.txt','.cpp','.hpp'):
                continue
            dest=root/'source'/name/src.relative_to(base)
            if any(s in ('.git','.ghostos') for s in dest.parts):
                continue
            dest.parent.mkdir(parents=True,exist_ok=True)
            shutil.copyfile(src,dest)
            count+=1
            total+=dest.stat().st_size
            if count==5000:
                return count,total
    raise RuntimeError(f'Only {count} files. Populate the Cargo registry and install macOS SDK.')

def manifest(root):
    return {str(p.relative_to(root)):hashlib.sha256(p.read_bytes()).digest()
            for p in (root/'source').rglob('*') if p.is_file()}

def measure(fn):
    start=perf_counter()
    result=fn()
    return round((perf_counter()-start)*1000,3), result

def main():
    os.environ.update(GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL=os.devnull)
    for key in ('GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR','GIT_OBJECT_DIRECTORY','GIT_ALTERNATE_OBJECT_DIRECTORIES','GIT_CONFIG_COUNT','GIT_CONFIG_PARAMETERS','GIT_TEMPLATE_DIR'):
        os.environ.pop(key,None)
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline",type=Path,help="Optional trusted local GhostOS binary with snapshot_ms instrumentation")
    args=parser.parse_args()
    engines={'ghost':ROOT/'ghost'}
    if args.baseline:
        engines['baseline']=args.baseline.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='ghost-bench-') as folder:
        root=Path(folder)/'git'
        root.mkdir()
        count,total=populate(root)
        reference=manifest(root)
        print(json.dumps(dict(files=count,bytes=total)),flush=True)
        git(root,'init','-q')
        git(root,'add','--force','source')
        git(root,'commit','-qm','baseline')
        if int(git(root,'ls-files','-z').count(chr(0)))!=count:
            raise RuntimeError('Git baseline is incomplete')
        roots={'git':root}
        for key in engines:
            dest=Path(folder)/key
            shutil.copytree(root/'source',dest/'source',copy_function=shutil.copyfile)
            if manifest(dest)!=reference:raise RuntimeError('fixture mismatch')
            roots[key]=dest
        paths=sorted(reference)
        def change():
            for p in paths[:10]: (root/p).write_bytes(b'modified')
            for p in paths[10:20]: (root/p).unlink()
            for i in range(10): (root/'source'/f'new-{i}').write_bytes(b'added')
        def restore_git():
            git(root,'restore','--source=HEAD','--worktree','--','source')
            for i in range(10): (root/'source'/f'new-{i}').unlink()
        def check():
            if manifest(root)!=reference: raise RuntimeError('unexpected file delta')
        rows=[]
        for i in range(5):
            row={}
            order=['git',*engines]
            # Force a fresh tree for every measured full snapshot.
            marker=paths[-1]
            payload=f'iteration-{i}'.encode()
            original=reference[marker]
            for key in engines:
                (roots[key]/marker).write_bytes(payload)
            reference[marker]=hashlib.sha256(payload).digest()
            for engine in (order if i%2==0 else reversed(order)):
                root=roots[engine]
                reference[marker]=original if engine=='git' else hashlib.sha256(payload).digest()
                if engine in engines:
                    ms,out=measure(lambda:run(engines[engine],'run','pwd',cwd=root))
                    if 'backup=CoW' not in out and 'backup=verified-reuse' not in out: raise RuntimeError(out)
                    row[engine+'_reused']=int('verified-reuse' in out)
                    row[engine+'_pwd_ms']=ms
                    if 'snapshot_ms=' in out:
                        row[engine+'_snapshot_ms']=float(out.split('snapshot_ms=')[1].split()[0])
                    step=out.split('step=')[-1].split()[0]
                    change()
                    row[engine+'_rewind_ms'],out=measure(lambda:run(engines[engine],'rewind',step,cwd=root))
                    if 'restored=30 ' not in out: raise RuntimeError(out)
                    check()
                else:
                    row['git_status_ms'],_=measure(lambda:git(root,'status','--porcelain','--','source'))
                    change()
                    row['git_restore_ms'],_=measure(restore_git)
                    row['sha256_scan_ms'],_=measure(check)
            root=roots['ghost']
            reference[marker]=hashlib.sha256(payload).digest()
            if row['ghost_reused']:raise RuntimeError('full checkpoint silently reused')
            _,out=measure(lambda:run(engines['ghost'],'run','pwd',cwd=root))
            if 'backup=verified-reuse' not in out:raise RuntimeError(out)
            row['repeat_snapshot_ms']=float(out.split('snapshot_ms=')[1].split()[0])
            check()
            reference[marker]=original
            rows.append(row)
            print(json.dumps(row),flush=True)
        print(json.dumps({'median_ms':{k:median(r[k] for r in rows) for k in rows[0] if k.endswith('_ms')}}))

if __name__=='__main__':
    main()
