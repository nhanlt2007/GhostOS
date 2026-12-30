"""Offline regression checks for the release filter and the live demo approval rule."""
from pathlib import Path
import runpy
import unittest

scripts = Path(__file__).resolve().parent
audit = runpy.run_path(str(scripts / 'source-check.py'))
demo = runpy.run_path(str(scripts / 'repair-demo.py'))


class ReleaseTests(unittest.TestCase):
    def test_private_paths_and_content(self):
        for path in ('.env', '.ghostos/snapshots/1', 'env.sh', 'ghost', 'debug.log',
                     'crates/ghost-cli/src/other.rs.bak', 'docs/raw.gif'):
            self.assertTrue(audit['inspect'](path, b'example'))
        for data in (b'\x00', b'x' * 1_048_577, b'sk-' + b'X' * 36,
                     b'/Users' + b'/person/docs', b'http://' + b'.'.join([b'10', b'1', b'1', b'1']),
                     b'access_token=' + b'"example123"', '\u202e'.encode()):
            self.assertTrue(audit['inspect']('README.md', data))

    def test_documented_client_filename(self):
        path = b"`.claude/settings." + b"local.json`"
        self.assertFalse(audit["inspect"]("README.md",path))
        self.assertTrue(audit["inspect"]("README.md",path+b" private."+b"local"))
        name = audit["PREVIEW"]
        data = (scripts.parent / name).read_bytes()
        self.assertFalse(audit["inspect"](name,data))
        self.assertTrue(audit["inspect"](name,data+b"changed"))

    def test_only_reviewed_gif(self):
        name = audit['MEDIA']
        data = (scripts.parent / name).read_bytes()
        self.assertFalse(audit['inspect'](name, data))
        self.assertTrue(audit['inspect'](name, data + b'changed'))
        self.assertTrue(audit['inspect']('docs/other.gif', data))

    def test_lock_origins(self):
        data = b'[[package]]\nsource = "git+https://example.invalid/source"\n'
        self.assertTrue(audit['inspect']('Cargo.lock', data))
        self.assertFalse(audit['inspect']('Cargo.lock', (scripts.parent / 'Cargo.lock').read_bytes()))

    def test_review_before_compiling(self):
        code = 'use super::SafetyMode; impl Default for SafetyMode { fn default() -> Self { Self::Guarded } }'
        write = dict(op='WriteFile', path=demo['module'], content=code)
        self.assertEqual(demo['verify']([write]), code)
        for plan in ([], [write, write], [dict(write, op='RunShell')],
                     [dict(write, path='build.rs')], [dict(write, extra='field')],
                     [dict(write, content=code.replace('Guarded', 'Autonomous'))],
                     [dict(write, content=code + ' fn unrelated() {}')]):
            with self.assertRaises(RuntimeError):
                demo['verify'](plan)


if __name__ == '__main__':
    unittest.main()
