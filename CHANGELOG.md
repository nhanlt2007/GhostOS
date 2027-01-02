# Changelog

## 1.0.0 · Unreleased

- Parallelized packed restores in the staging directory and added a benchmark that removes all 10,000 source files.

- Added an optional Unix base format for many small files. Run `ghost checkpoint --pack-base` once, then use regular checkpoints. Back up first. Earlier versions and Windows cannot restore steps that depend on a packed base.

- Enabled runtime SHA-256 acceleration on Apple Silicon and bounded scan concurrency by CPU count. Rewinds that already match a verified checkpoint can skip staging. Pending recovery still runs the full transaction.

- Added compact Merkle manifests for sparse checkpoints and an isolated QEMU power-cut test. Readers still accept prior JSON tree manifests. Older readers cannot restore the new format. Keep a separate backup when upgrading.

- Overlapped directory enumeration with bounded SHA-256 workers on large trees. Added Unix writeback checks for staged files and restored directories, plus power-loss simulations for partial moves and torn data.

- Restored nested directories independently from unchanged siblings. Added paired APFS benchmarks for large workspaces and nested module deletion.
- Added guarded Windows file operations, reviewed plans, a restricted ConPTY command runner and native NTFS tests. Windows race execution remains disabled.

- Reduced filesystem calls during hashing and staged only affected top-level paths on structural rewind. Both the stored checkpoint and the restored workspace still undergo full verification.
- Added paired CLI benchmarks and an MCP directory recovery test on macOS, Ubuntu and Windows.
- Added `ghost diff`, an interactive disposable demo and checks against overwriting newer work during implicit rewind. MCP rewind requires a current preview revision.
- Added `ghost ui`, explicit checkpoints, default rewind of the most recent action and bounded unified diffs.
- Added local three-way single-file races, isolated test processes and reviewed merge.
- Added stdio MCP tools and opt-in destructive rewind. Added pattern filtering before model calls and previews.
- Added Linux reflinks and experimental Windows shadow copies. See [verification and limitations](RESULTS.md).
- The full CLI requires Rust 1.88. The build without the UI supports Rust 1.85. Back up older histories before upgrading.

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
