"""Audit exactly the tracked or staged blobs intended for release, without printing secret values."""
from pathlib import Path
import hashlib
import re
import subprocess
import sys

ROOT=Path(__file__).resolve().parents[1]
MEDIA='docs/repair.gif'
MEDIA_SHA256='7b3194c92905ddaf6a394f2b08fbeb050da16d24602bc9ad67202db637ff559e'
PREVIEW='assets/demo_preview.gif'
PREVIEW_SHA256='b2324931cc9d6b86d791c8a2fd1bfcf44ca856bd027d76034cfdd77dbd3364da'
NAMES={'assets/logo.svg','assets/banner.svg','Formula/ghostos.rb','RESULTS.md','benchmarks/run_bench.py','benchmarks/results.json',
       'benchmarks/paired.json','benchmarks/paired-module.json','benchmarks/large.json','benchmarks/nested.json','benchmarks/apfs-10k.json','benchmarks/incremental-10k.json','benchmarks/native-10k.json','benchmarks/ledger-10k.json','benchmarks/power-10k.json','benchmarks/merkle-10k.json',
       'benchmarks/hash_scan.py','benchmarks/scan-10k.json','benchmarks/packed-10k.json','benchmarks/packed-restore-10k.json','benchmarks/hash-64m.json',
       'scripts/check-vm.py','scripts/check-race.py','scripts/check-watch.py','scripts/check-mcp.py','scripts/record-tui.py','scripts/render-tui.swift','LICENSE','CHANGELOG.md','scripts/test-release.py','docs/demo.md','.gitignore','Cargo.toml','Cargo.lock','README.md','README.vi.md','SECURITY.md','CONTRIBUTING.md',
       'AX-Check.command','.github/workflows/check.yml','benches/latency.rs','benches/repo.py',
       'scripts/source-check.py','scripts/repair-demo.py','scripts/render-demo.swift','scripts/ollama-check.py','scripts/repo-check.py',
       'scripts/once.py','scripts/recorded-plan.json','scripts/check.sh','docs/performance.md'}
CRATE=re.compile(r'crates/ghost-(core|os|cli|rewind|pty|brain)/(Cargo\.toml|(src|tests)/[a-zA-Z0-9_-]+\.(rs|m))')
PATTERNS={
    'private key':r'-----BEGIN (?:OPENSSH |EC |RSA |DSA |ENCRYPTED )?PRIVATE KEY-----',
    'API token':r'(?<![\w-])(?:gh[pousr]_[A-Za-z0-9]{25,}|github_pat_[\w]{35,}|sk-[A-Za-z0-9_-]{24,}|AKIA[A-Z0-9]{16}|xox[baprs]-[\w-]{12,})',
    'hardcoded credential':r'''(?i)(?:api[_-]?key|access[_-]?token|password|client[_-]?secret)\s*[:=]\s*["'][^"'\n]{8,}["']''',
    'home path':r'/(?:Users|home)/[^/\s]+/',
    'local hostname':r'(?i)\b[\w-]+\.local(?:\b|/)',
    'credential URL':r'https?://[^\s/@]+@[^/\s]+',
    'private address':r'(?<![\d.])(?:10\.|192\.168\.|172\.(?:1[6-9]|2\d|3[01])\.)\d{1,3}\.\d{1,3}(?:\.\d{1,3})?(?![\d.])',
}

def allowed(name):
    return name in NAMES or CRATE.fullmatch(name) is not None

def git(*args):
    return subprocess.check_output(['git',*args],cwd=ROOT)

def inspect(name,data):
    # No general binary exception. A new recording requires an explicit review.
    if name in (MEDIA,PREVIEW):
        if len(data) > 1_048_576 or hashlib.sha256(data).hexdigest() != (MEDIA_SHA256 if name==MEDIA else PREVIEW_SHA256):
            return ['unexpected demo GIF, review the media before updating its digest']
        return []
    if not allowed(name) or b'\0' in data or len(data)>1_048_576:
        return ['unapproved path, binary, or oversized file']
    try:
        content=data.decode('utf-8')
    except UnicodeError:
        return ['non-UTF-8 data']
    errors=[]
    if re.search(r'[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]',content):
        errors.append('invisible direction control')
    if name == 'Cargo.lock':
        for block in content.split('[[package]]')[1:]:
            if 'source =' in block and not (
                'source = "registry+https://github.com/rust-lang/crates.io-index"' in block
                and re.search(r'^checksum = "[0-9a-f]{64}"$',block,re.M)
            ):
                errors.append('unexpected dependency origin or missing registry checksum')
    # A literal Markdown path for Claude Code is a filename, never a host.
    if name == "README.md":
        content=content.replace("`.claude/settings."+"local.json`", "`settings-file`")
    for rule,pattern in PATTERNS.items():
        for match in re.finditer(pattern,content):
            errors.append(f'{rule} at line {content.count(chr(10),0,match.start())+1}')
    return errors

def main():
    failures=[]
    count=0
    indexed=set()
    for item in git('ls-files','--stage','-z').split(b'\0'):
        if not item:continue
        info,path=item.split(b'\t',1)
        mode,obj,stage=info.split()
        name=path.decode()
        if mode not in (b'100644',b'100755') or stage!=b'0':
            failures.append((name,'symlink, submodule or merge conflict'))
            continue
        if name in (MEDIA,PREVIEW) and mode != b'100644':
            failures.append((name,'media must be non-executable'))
        if int(git('cat-file','-s',obj.decode())) > 1_048_576:
            failures.append((name,'file larger than 1 MiB'))
            continue
        data=git('cat-file','blob',obj.decode())
        for reason in inspect(name,data):
            failures.append((name,reason))
        count+=1
        indexed.add(name)
    if not NAMES.union({MEDIA,PREVIEW}) <= indexed:
        failures.append(('index','required project files missing'))
    if failures:
        for path,reason in failures:print(repr(path),reason,file=sys.stderr)
        raise SystemExit(1)
    print(f'PASS {count} index blobs | allowlisted paths, text checks, pinned demo GIFs, secret and location patterns')
if __name__=='__main__':
    main()
