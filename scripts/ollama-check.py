"""Exercise the real loopback API without allowing generated code to run unchecked."""
import json
import pathlib
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
TEST = """//! Check the default mode.
use ghost_core::SafetyMode;
#[test]
fn defaults_to_guarded() {
    assert_eq!(SafetyMode::default(), SafetyMode::Guarded);
}"""
PATH = 'crates/ghost-core/tests/local_plan.rs'
PROMPT = 'Create only one file at ' + PATH + '. Its entire content must be this Rust integration test verbatim:\n' + TEST
CASES = [
    ('Tạo tệp notes.txt có đúng nội dung GhostOS-2026, không thêm xuống dòng. Sau đó đọc tệp notes.txt.',
     [dict(op='WriteFile', path='notes.txt', content='GhostOS-2026'), dict(op='ReadFile', path='notes.txt')]),
    (PROMPT, [dict(op='WriteFile', path=PATH, content=TEST)]),
    ('Ghi dòng Xin chào vào tệp vi.txt', [dict(op='WriteFile', path='vi.txt', content='Xin chào')]),
    ('Read the file Cargo.toml', [dict(op='ReadFile', path='Cargo.toml')]),
    ('Tạo tệp demo.md với nội dung KIEM-TRA', [dict(op='WriteFile',path='demo.md',content='KIEM-TRA')]),
]

def plan(task, cwd):
    result = subprocess.run([ROOT/'ghost','run',task,'--mode','plan'],cwd=cwd,
                            capture_output=True,text=True,timeout=95)
    if result.returncode:
        raise RuntimeError(result.stderr)
    return json.loads(result.stdout)

if __name__ == '__main__':
    correct = 0
    with tempfile.TemporaryDirectory() as t:
        for round_no in range(2):
            for i,(task,expected) in enumerate(CASES):
                start=time.perf_counter()
                try:
                    actions=plan(task,t)
                    matched=actions==expected
                    if not matched:
                        print('DIFFERENT',str(actions)[:350])
                except Exception as error:
                    matched=False
                    print(str(error)[:300])
                correct+=int(matched)
                print(f'round={round_no+1} case={i+1} match={matched} ms={(time.perf_counter()-start)*1000:.1f}',flush=True)
        if list(pathlib.Path(t).iterdir()):
            raise RuntimeError('plan wrote files')
    print(f'exact matches {correct}/{2*len(CASES)}')
    raise SystemExit(0 if correct==2*len(CASES) else 1)
