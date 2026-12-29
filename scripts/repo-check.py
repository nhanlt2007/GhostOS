"""Run a live or previously captured exact plan in a disposable Git copy."""
import hashlib,json,os,runpy,shutil,subprocess,tempfile,sys
from pathlib import Path
lib=runpy.run_path(str(Path(__file__).with_name('ollama-check.py')))
root=lib['ROOT']

def command(*args, cwd, capture=False):
    proc=subprocess.run(args,cwd=cwd,stdout=subprocess.PIPE,text=True,timeout=240)
    if not capture or proc.returncode:
        print(proc.stdout,flush=True)
    proc.check_returncode()
    return proc.stdout.strip()

def git(repo,*args):
    return command('git','-c','core.hooksPath=/dev/null','-c','core.fsmonitor=false',
                   '-c','commit.gpgsign=false','-c','user.name=GhostOS test',
                   '-c','user.email=local@example.invalid',*args,cwd=repo,capture=True)

def check(cond,message):
    if not cond:
        raise RuntimeError(message)

def isolate_git():
    # Keep personal hooks, attributes and credential helpers out of this disposable commit.
    os.environ.update(GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL=os.devnull)
    for key in ('GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR','GIT_OBJECT_DIRECTORY','GIT_ALTERNATE_OBJECT_DIRECTORIES','GIT_CONFIG_COUNT','GIT_CONFIG_PARAMETERS','GIT_TEMPLATE_DIR'):
        os.environ.pop(key,None)

def copy_sources(repo):
    policy=runpy.run_path(str(root/'scripts/source-check.py'))
    candidates=[root/name for name in policy['NAMES']]
    for crate in (root/'crates').glob('ghost-*'):
        candidates.extend([crate/'Cargo.toml',*(crate/'src').glob('*'),*(crate/'tests').glob('*')])
    for src in candidates:
        if not src.is_file(): continue
        rel=src.relative_to(root)
        if not policy['allowed'](str(rel)):continue
        check(src.resolve()==src,'symlink in project source')
        dest=repo/rel
        dest.parent.mkdir(parents=True,exist_ok=True)
        shutil.copy(src,dest)

def baseline(repo):
    git(repo,'init','-q')
    git(repo,'add','--force','.')
    git(repo,'commit','-qm','GhostOS integration baseline')
    check(not git(repo,'status','--porcelain'),'dirty baseline')

def main():
    isolate_git()
    with tempfile.TemporaryDirectory(prefix='ghost-integration-') as temp:
        repo=Path(temp)/'ghostos'
        copy_sources(repo)
        baseline(repo)
        print('Git baseline clean',git(repo,'rev-parse','--short','HEAD'),flush=True)
        if len(sys.argv)==3 and sys.argv[1]=='--replay':
            plan=json.loads(Path(sys.argv[2]).read_text())
            print('Offline replay of recorded response')
        elif len(sys.argv)==1:
            plan=lib['plan'](lib['PROMPT'],repo)
            print('Live model plan')
        else:
            raise ValueError('usage: repo-check.py [--replay file.json]')
        check(plan==lib['CASES'][1][1],'unexpected model code, refused')
        file=Path(temp)/'approved.json'
        data=json.dumps(plan).encode()
        file.write_bytes(data)
        print('Verified model action',plan,flush=True)
        command(root/'ghost','apply',file,'--sha256',hashlib.sha256(data).hexdigest(),cwd=repo)
        status=git(repo,'status','--porcelain','--untracked-files=all')
        print('git status',status,flush=True)
        check(status=='?? '+lib['PATH'],'unplanned files')
        check((repo/lib['PATH']).read_text()==lib['TEST'],'source mismatch')
        os.environ['CARGO_TARGET_DIR']=str(Path(temp)/'build')
        result=command('cargo','test','--workspace','--locked','--offline',cwd=repo,capture=True)
        check('test defaults_to_guarded ... ok' in result,'generated test did not run')
        print('PASS cargo test --workspace including defaults_to_guarded',result.count(' ... ok'),'tests',flush=True)
        after=git(repo,'status','--porcelain','--untracked-files=all')
        check(after==status,'unexpected cargo or git changes')
        print('git status after cargo test',after,flush=True)
        command(root/'ghost','rewind','1',cwd=repo)
        check(not git(repo,'status','--porcelain','--untracked-files=all'),'dirty after rewind')
        check(not (repo/lib['PATH']).exists(),'test still exists')
        print('PASS git status clean after rewind',flush=True)
if __name__=='__main__':
    main()
