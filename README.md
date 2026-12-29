# GhostOS

[![CI](https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml) [![Rust](https://img.shields.io/badge/Rust-1.90%2B-b7410e?logo=rust&logoColor=white)](Cargo.toml) [![MIT License](https://img.shields.io/badge/License-MIT-26855b)](LICENSE) [![macOS / APFS CoW](https://img.shields.io/badge/macOS-APFS%20CoW-1769aa?logo=apple&logoColor=white)](docs/performance.md)

**GhostOS is a copy-on-write safety net for AI coding agents on macOS.**

Before each action it runs, GhostOS checkpoints your workspace, including uncommitted and untracked files. If an edit breaks the build, a file disappears or a shell command runs away, `ghost rewind 1` stops the active GhostOS process group and restores the files from before step 1.

[Tiếng Việt](README.vi.md) · [Releases](https://github.com/nhanlt2007/GhostOS/releases) · [MIT license](LICENSE) · [Demo transcript](docs/demo.md) · [Security](SECURITY.md) · [Benchmarks](docs/performance.md) · [Changelog](CHANGELOG.md)

![Qwen repairs a missing Rust module. All 36 tests pass. GhostOS rewinds one file and verifies the original state.](docs/repair.gif)

*In this local Ollama run, `qwen2.5:7b` repairs a broken build. GhostOS takes an APFS copy-on-write snapshot in **23 ms** and rewinds the edit in **3 ms**. [Reproduce it locally](docs/demo.md).*

> [!WARNING]
> **v0.4.0 is an evaluation build for Apple Silicon.** Use a disposable copy and keep an independent backup. Rewind removes **all** later changes in the managed tree, including edits you made yourself. Git history, network requests and desktop effects stay outside the checkpoint.

## Try it without a model

Install Xcode Command Line Tools and stable Rust with Cargo. From the source directory, build the binary and run the offline demo.

```sh
cargo build --locked --release -p ghost-cli
cp "${CARGO_TARGET_DIR:-target}/release/ghost" ./ghost
./ghost demo
```

Step 1 edits a README. Step 2 deletes `src/main.rs`. The demo detects the deletion, rewinds step 2 and verifies both the restored file’s SHA-256 and the earlier README edit. It runs in a temporary project.

### Take control of a checkpoint

```sh
project="$(mktemp -d)"
./ghost run write --mock --mode plan --workspace "$project"
./ghost run write --mock --workspace "$project"
./ghost log --workspace "$project"
./ghost rewind 1 --workspace "$project"
./ghost status --workspace "$project"
```

The first command after setup previews a deterministic plan. The next creates `ghost.txt`. Check the step number in the timeline before using rewind in any other workspace.

## Run the repair from the GIF

With Python 3, Git and the built binary available, run `cargo test --workspace --locked` once to cache test dependencies. Use a local Ollama installation with `qwen2.5:7b` downloaded. Start a dedicated server only if that port is free.

```sh
OLLAMA_HOST=127.0.0.1:11434 OLLAMA_NO_CLOUD=1 ollama serve
```

In a second terminal, from this directory, run the following command.

```sh
python3 scripts/repair-demo.py
```

The script supplies the missing module’s contract, checks the proposed Rust against a narrow allowlist, applies the reviewed plan, runs offline tests and verifies Git after rewind. **Seeing the original compiler error again is the final success condition.** Stop the server you started with Ctrl+C.

## Review a plan before applying it

For your own task, inspect the saved JSON in a private file. Capture its digest **before** review. Keep both until you decide whether to proceed.

```sh
project="$(mktemp -d)"
plan="$(mktemp)"
./ghost run "Create demo.md containing exactly KIEM-TRA" --mode plan > "$plan"
digest="$(shasum -a 256 "$plan" | cut -d ' ' -f 1)"
cat "$plan"
```

If every action, path and line of content is acceptable, run the following command in the same terminal.

```sh
./ghost apply "$plan" --sha256 "$digest" --workspace "$project"
```

GhostOS reads the plan once and refuses a mismatched digest before creating state. A digest detects changed bytes. You still need to decide whether the requested action is safe.

| Mode | Behavior |
| --- | --- |
| `plan` | Print JSON without applying actions or creating project history. An unmatched task can contact the local model. |
| `guarded` · default | Create ordinary files and run a short list of inspection commands. Confirm overwrites, deletion, sensitive configuration edits, external paths, desktop effects and other shell commands at a terminal. Unattended requests requiring confirmation fail closed. |
| `autonomous` | Require a fresh verified CoW checkpoint. Allow in-project file changes including deletion. Block protected configuration edits, desktop effects, outside paths and unlisted shell commands. |

Direct commands such as `pwd`, `check port 8080` and `open file README.md` skip inference. By default a model can propose file reads and writes. The optional `--extended` flag adds shell, deletion and UI proposals. A confirmed shell runs with your account’s privileges. Read [the security boundaries](SECURITY.md) before using it.

Default settings are `GHOST_MODEL=qwen2.5:7b` and `GHOST_ENDPOINT=http://127.0.0.1:11434/v1`. A compatible server must support structured JSON output. The CLI sends the task, examples and schema. It does not attach project files or screenshots.

## How recovery works

1. **Checkpoint.** Hash the managed tree and verify APFS clones. Guarded mode can use verified copies if cloning fails, or reuse saved data after checking identical contents.
2. **Execute.** Record an intent before execution, run the action under policy, then append a redacted event and file changes to a hash-linked ledger.
3. **Rewind.** Verify the checkpoint, stage changed files where possible and check the restored tree against its manifest. The top-level `.git` and `.ghostos` directories are excluded. Git-ignored project files are included.

On one Apple M5 Pro, five runs with **5,000 files** totaling 61,967,560 bytes had median times of **646 ms** for a fresh checkpoint and **339 ms** to rewind 30 changes. [Per-run results, Git comparison and limitations](docs/performance.md).

## Verify a build

| Command | What it checks |
| --- | --- |
| `./scripts/check.sh` | Release filters, rustfmt, Cargo check, Clippy, workspace tests, demo and small benchmark |
| `cargo audit --deny warnings` | Dependencies against RustSec, with cargo-audit installed |
| `python3 scripts/source-check.py` | Git index paths, file types, common secret patterns and reviewed media hash |
| `python3 scripts/repo-check.py --replay scripts/recorded-plan.json` | Offline integration replay, including Cargo and Git |
| `python3 scripts/repo-check.py` | Live Ollama integration with an exact test fixture |
| `python3 scripts/ollama-check.py` | Ten live planning attempts in English and Vietnamese |
| `./AX-Check.command` | AppKit field and button in a private window, without global Accessibility permission |
| `./ghost bench` · `python3 benches/repo.py` | Small diagnostic and five-round source-tree benchmark |

For an unattended run, `GHOST_DEADLINE=60 ./scripts/once.py demo` closes stdin, writes a private temporary log and stops the process group on timeout. Exit code 124 means the deadline expired. Logs can contain sensitive output.

### Code map

[CLI](crates/ghost-cli/src/main.rs) · [Policy and ledger](crates/ghost-core/src/lib.rs) · [Recovery](crates/ghost-rewind/src/lib.rs) · [PTY](crates/ghost-pty/src/lib.rs) · [Planner](crates/ghost-brain/src/lib.rs) · [macOS adapter](crates/ghost-os/src/mac.rs)

See [contribution and release notes](CONTRIBUTING.md). GhostOS is available under the [MIT License](LICENSE). Third-party dependencies and model weights retain their own licenses.
