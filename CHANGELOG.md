# Changelog

## [0.4.0](https://github.com/nhanlt2007/GhostOS/releases/tag/v0.4.0) · 2026-12-29

- Add optional `ghost apply PLAN --sha256 DIGEST` verification over the exact bytes passed to the parser. Reject linked plan files.
- Require Guarded confirmation for direct edits to selected build, automation and editor settings. Autonomous mode denies these edits.
- Reject additional credential filenames and private metadata accessible by group or others. Display terminal controls visibly in file and PTY output and in action approval prompts.
- Demonstrate an Ollama repair in a disposable copy of GhostOS. Verify the generated Rust, workspace tests, Git delta, rewind and the original compiler diagnostic.
- Add a Swift renderer for the recorded demo and regression tests for source filtering. Check dependencies against RustSec in a separate CI job.

### Upgrade notes

Keep a private backup of your project and its complete history. Start with a fresh disposable copy. State files created with group or other access may now be refused. If an existing history fails validation, stop writers and inspect ownership, permissions and backups before proceeding. Scripts modifying protected build configuration without a terminal will now stop.

## 0.3.0

Added native APFS clones, bounded parallel verification, identical checkpoint reuse in Guarded mode and selective restoration of small changes. Introduced a default in-process AppKit check, explicit application selection, redacted audit arguments and resource limits.
