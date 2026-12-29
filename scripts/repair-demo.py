"""Repair a deliberately incomplete Rust refactor in a disposable copy, then undo it."""
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name('repo-check.py')))
root, git, check = (helpers[k] for k in ('root', 'git', 'check'))
module = 'crates/ghost-core/src/default_mode.rs'
prompt = (
    f'Create one Rust file at {module}. Implement the Default trait for SafetyMode. '
    'Import the enum from super using use super::SafetyMode; . '
    'The default() method must return Self::Guarded. '
    'Use the signature fn default() -> Self. No comments, markup or other code.'
)
# Only this implementation may reach Cargo. Whitespace is irrelevant between tokens.
approved = re.compile(
    r'\s*use\s+super\s*::\s*SafetyMode\s*;\s*'
    r'impl\s+Default\s+for\s+SafetyMode\s*\{\s*'
    r'fn\s+default\s*\(\s*\)\s*->\s*Self\s*\{\s*'
    r'(?:return\s+(?:Self|SafetyMode)\s*::\s*Guarded\s*;|(?:Self|SafetyMode)\s*::\s*Guarded)\s*\}\s*\}\s*',
    re.ASCII,
)

def emit(text):
    print(text, flush=True)

def verify(plan):
    check(isinstance(plan, list) and len(plan) == 1 and isinstance(plan[0], dict),
          'Expected one model action')
    action = plan[0]
    check(set(action) == {'op', 'path', 'content'} and action['op'] == 'WriteFile'
          and action['path'] == module, 'Unapproved operation or path')
    code = action['content']
    check(isinstance(code, str) and len(code) <= 360 and approved.fullmatch(code),
          'Unreviewed source refused before compilation')
    return code

def prepare(repo):
    helpers['copy_sources'](repo)
    lib = repo / 'crates/ghost-core/src/lib.rs'
    source = lib.read_text()
    marker = '#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]\npub enum SafetyMode'
    check(source.count(marker) == 1 and not (repo / module).exists(), 'Unexpected source layout')
    source = source.replace(marker, marker.replace(', Default', '')).replace('    #[default]\n    Guarded,','    Guarded,')
    lib.write_text(source + '\nmod default_mode;\n')
    helpers['baseline'](repo)

def diagnose(repo):
    run = subprocess.run(['cargo', 'check', '-p', 'ghost-core', '--locked', '--offline'],
                         cwd=repo, capture_output=True, text=True, timeout=180)
    errors = [line for line in run.stderr.splitlines() if line.startswith('error[E')]
    check(run.returncode != 0 and len(errors) == 1 and errors[0].startswith('error[E0583]')
          and 'default_mode' in errors[0], 'Expected only the missing-module diagnostic')
    return errors[0]

def main():
    helpers['isolate_git']()
    os.environ.update(GHOST_MODEL='qwen2.5:7b', GHOST_ENDPOINT='http://127.0.0.1:11434/v1',
                      CARGO_TERM_COLOR='never', CARGO_NET_OFFLINE='true')
    with tempfile.TemporaryDirectory(prefix='ghost-repair-') as temp:
        os.environ['CARGO_TARGET_DIR'] = str(Path(temp) / 'build')
        repo = Path(temp) / 'ghostos'
        prepare(repo)
        baseline = git(repo, 'rev-parse', '--short', 'HEAD')
        emit('## Reproduce')
        emit('Git baseline  ' + baseline + '  /  disposable GhostOS copy')
        emit('$ cargo check -p ghost-core --locked --offline')
        error = diagnose(repo)
        emit(error)
        emit('Missing file  ' + module)
        emit('## Repair')
        emit('Ollama  /  qwen2.5:7b  /  local plan')
        plan = helpers['lib']['plan'](prompt, repo)
        code = verify(plan)
        emit('+ ' + module)
        for line in code.strip().splitlines():
            if line.strip():
                emit('+ ' + line.rstrip())
        data = json.dumps(plan, ensure_ascii=False).encode()
        digest = hashlib.sha256(data).hexdigest()
        plan_file = Path(temp) / 'reviewed.json'
        plan_file.write_bytes(data)
        emit('## Verify')
        emit('$ ghost apply reviewed.json --sha256 ' + digest[:12] + '...')
        out = helpers['command'](root/'ghost', 'apply', plan_file, '--sha256', digest,
                                 cwd=repo, capture=True)
        check('step=1 ok' in out and (repo/module).read_bytes() == code.encode(), 'Apply failed')
        emit(out.split(' changes=')[0])
        emit('$ cargo test --workspace --locked --offline')
        result = helpers['command']('cargo','test','--workspace','--locked','--offline',
                                    cwd=repo, capture=True)
        check('test tests::guarded_is_default_and_closed ... ok' in result, 'Missing policy test')
        counts = re.findall(r'test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;', result)
        check(counts and all(f == i == '0' for _, f, i in counts), 'Unexpected Cargo results')
        emit(f'PASS  {sum(int(c[0]) for c in counts)} tests  /  0 failed')
        emit('$ git status --porcelain --untracked-files=all')
        status = git(repo,'status','--porcelain','--untracked-files=all')
        check(status == '?? ' + module, 'Unexpected working tree changes')
        emit(status)
        emit('## Rewind')
        emit('$ ghost rewind 1')
        restored = helpers['command'](root/'ghost', 'rewind', '1', cwd=repo, capture=True)
        check('restored=1' in restored and 'SHA-256 verified' in restored, 'Unverified rewind')
        emit(restored)
        emit('$ git status --porcelain --untracked-files=all')
        check(not git(repo,'status','--porcelain','--untracked-files=all') and
              not (repo/module).exists() and git(repo,'rev-parse','--short','HEAD') == baseline,
              'Rewind did not restore the baseline')
        emit('PASS  clean working tree  /  HEAD ' + baseline)
        check(diagnose(repo) == error, 'The initial compiler diagnostic changed')
        emit('PASS  original E0583 reproduced after rewind')

if __name__ == '__main__':
    main()
