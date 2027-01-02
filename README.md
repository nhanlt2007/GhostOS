<p align="center"><img src="assets/banner.svg" width="100%" alt="GhostOS · The Git for your computer"></p>
<p align="center"><img src="assets/logo.svg" width="72" alt="GhostOS"></p>
<h1 align="center">GhostOS</h1>
<p align="center"><strong>Let the agent try. Keep the moment before.</strong></p>
<p align="center">
<a href="https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml"><img alt="CI status on main" src="https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml/badge.svg?branch=main"></a>
<a href="Cargo.toml"><img alt="Rust 1.85+ core, 1.88+ UI" src="https://img.shields.io/badge/Rust-1.85%2B_core_%7C_1.88%2B_UI-B54729"></a>
<a href="#mcp"><img alt="MCP stdio" src="https://img.shields.io/badge/MCP-Ready-6457be"></a>
<a href="#platforms"><img alt="macOS, Linux, Windows support matrix" src="https://img.shields.io/badge/macOS_Linux_Windows-support_matrix-28628b"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-14856a"></a>
</p>

**GhostOS is a copy-on-write safety net for AI coding agents.** It saves your workspace before each action it runs. Recover broken edits and deleted files with `ghost rewind`, or press Enter on a checkpoint in `ghost ui`. Rewind also requests cancellation of the active GhostOS terminal process group.

**Try it in a throwaway project** with `cargo run --locked --release -p ghost-cli -- demo --ui`. Press Enter on step 2, then q. The deleted file returns and the earlier README edit survives.

[![Actual GhostOS timeline, deletion diff and Enter recovery](assets/demo_preview.gif)](#timeline)

*Press Enter in `ghost ui` to recover a deleted source directory. The disposable project above took 9.754 ms to checkpoint before deletion and 2.338 ms to rewind. [Compare runs on 1,000 to 10,000 files.](RESULTS.md#repository-benchmarks)*

[Tiếng Việt](README.vi.md) · [Benchmarks](RESULTS.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md)

> [!WARNING]
> Plain `ghost rewind` stops if your managed files changed after the latest recorded action. An explicit `ghost rewind STEP` discards all later edits, including yours. Review `ghost diff STEP` first. Keep independent backups. Start in a disposable project. Network, desktop and Git history changes are outside recovery.

## Quickstart

From this checkout, install the CLI with Rust 1.88 or newer and your system compiler. For Rust 1.85–1.87, append `--no-default-features` to omit the TUI.

```sh
cargo install --locked --path crates/ghost-cli
```

The Homebrew [formula](Formula/ghostos.rb) is staged for the public `v1.0.0` tag. Once the formula and tag are public, use this command on macOS.

```sh
brew tap nhanlt2007/ghostos https://github.com/nhanlt2007/GhostOS.git && brew install nhanlt2007/ghostos/ghostos
```

Try the built-in demo and measure a disposable 64-file workspace.

```sh
ghost demo
ghost bench
```

The offline demo uses a throwaway project. It keeps a README edit while restoring a deleted Rust file. No model or Accessibility permission required.

## Timeline

Simulate an external edit in a temporary project on macOS or Linux.

```sh
cd "$(mktemp -d)" && mkdir src
printf 'fn main() {}\n' > src/main.rs
ghost checkpoint
printf 'fn main() { panic!() }\n' > src/main.rs
ghost diff 1
ghost ui
```

Use ↑ and ↓ to choose a step and Page Up or Page Down to scroll its diff. Enter restores the selected pre-action state. Press `r` for a fresh preview. Older entries and explicit checkpoints ask for `y`. The review expires if files change before confirmation. Press `q` to leave. Use `ghost ui --once` for a terminal snapshot or `ghost log` for the ledger. A rewind creates a new event. The next edit branches from the restored state.

The inspector shows the active PTY leader and private file payload measured at capture. APFS can share file data while still allocating metadata. The local ledger omits most command arguments. Historic previews are bounded, sensitive data is filtered and entries predating previews may have no diff.

## Incremental checkpoints and file watching

In a disposable project, run the following in one terminal and edit files in another.

```sh
ghost watch --poll-ms 1000 --verify-every 30 --max-checkpoints 32
```

Wait for the first checkpoint before editing. The default `--backend auto` uses FSEvents on macOS, inotify on Linux and ReadDirectoryChangesW on Windows. It switches to metadata polling if the driver fails. Select `--backend native` to require OS events or `--backend poll` for a polling-only session. The CLI prints the active backend.

GhostOS groups save bursts over 40 ms. A notification or an OS rescan request triggers SHA-256 verification. On an idle native tick the watcher skips the directory walk, except for a full audit every 30 iterations. A polling session also checks metadata each tick. Press Ctrl+C to stop. The defaults stop after 32 checkpoints including the initial one, or 3,600 iterations. Busy editors can reach those limits earlier.

A transient edit can disappear before a scan. Run `ghost checkpoint` immediately before an external command when the exact pre-command state matters. Stop writers and review `ghost diff STEP` before `ghost rewind STEP`.

**After a write failure**, run `ghost status`. This reads the committed history without starting recovery. A pending step may still be in progress. If no writer is active, preserve the project and its entire `.ghostos` directory before retrying. With `pending=checkpoint`, the next operation that acquires the workspace checks the saved intent and payload before recording the interrupted step. If the ledger itself fails validation, stop and preserve the files. [Storage and recovery](SECURITY.md#ledger-publication)

**After an interrupted rewind**, preserve a separate copy of the entire project including `.ghostos`. If GhostOS reports an unfinished rewind, only the explicit `ghost rewind STEP` for the indicated target can resume recovery. This discards subsequent edits. Check the preserved copy before retrying. [Recovery boundaries](SECURITY.md#interrupted-rewinds)

Guarded actions, MCP and explicit checkpoints automatically reuse identical trees. For projects with at least 128 entries, small file changes can share one verified full base. Each patch stores the added or modified files relative to that base. New full checkpoints use 256 SHA-256 Merkle pages. A sparse manifest records the changed files, deletions and updated root. GhostOS still reads the entire base to verify it. Directory changes, symlinks or changes exceeding a quarter of the current entries trigger a full snapshot. Keep the entire `.ghostos` directory together. Back up older workspaces before upgrading. Earlier binaries cannot read the new Merkle format. [10,000-file results and VM power cuts](RESULTS.md#merkle-checkpoints-and-vm-power-cuts).

**Many small files on macOS or Linux?** After making a separate backup, run `ghost checkpoint --pack-base` once. This writes a fresh full copy in one file. Continue with `ghost checkpoint` for later edits. Eligible steps share that base until the next full checkpoint. CoW remains the default where available. On [10,000 files on APFS](RESULTS.md#packed-bases-for-small-files), median incremental checkpoint time fell from 166.971 to 98.938 ms and rewind of 30 changes from 229.356 to 165.370 ms.

Use this option for ordinary source files up to 64 KiB each and 64 MiB combined, without links. It stores contents and basic modes only. Each loaded base needs up to 64 MiB of RAM for file data plus its index. Windows and older versions cannot restore dependent steps. [Storage limits](SECURITY.md#enforcement-and-limits)

## Race three solutions

Start with a trusted project and installed local Ollama models. Only the task and optional selected source are sent to the loopback model server after filtering. Choose a single model for three prompt variants or pass up to three names.

```sh
ghost race "Implement answer() in src/answer.rs to return 42" --context src/lib.rs --models qwen2.5:7b
```

GhostOS creates a checkpoint and three independent directories, then runs Cargo offline, npm or pytest in each test sandbox. It ranks passing candidates by test result, wall time and changed bytes. Review the winning one-file patch and press **m** to merge. Any other key discards it. A pipe gives a preview only. The merge uses the proposed source in memory and skips build artifacts. Test summaries are heuristic and can be spoofed by untrusted code.

[See the real Ollama repair](docs/demo.md) · [Review sandbox and credential limits](SECURITY.md)

## MCP

Replace both absolute paths with the installed executable and one trusted, existing disposable workspace. The same stdio entry goes in the `mcpServers` object for each client. Merge it into existing settings.

| Client | JSON file |
| --- | --- |
| Claude Code | project `.mcp.json` |
| Cursor | project `.cursor/mcp.json` |
| Windsurf | `~/.codeium/windsurf/mcp_config.json` |

```json
{
  "mcpServers": {
    "ghostos": {
      "command": "/absolute/path/to/ghost",
      "args": ["--workspace", "/absolute/path/to/disposable-project", "mcp"]
    }
  }
}
```

Ask the client to call `create_checkpoint` before editing, save the returned step, then use `preview_diff` and `list_timeline` to inspect changes. Client configuration alone cannot intercept arbitrary writes by another program. Keep human approval enabled for rewind.

By default `rewind_to_step` refuses changes. To permit it in a disposable project, append `"--allow-rewind"` after `"mcp"` in the arguments and call `preview_diff` with `{"step": 1}`. Pass its returned `revision` to `rewind_to_step` with `{"step": 1, "confirm": true, "revision": "<returned SHA-256>"}`. If the managed workspace changes, review a fresh diff. The flag delegates destructive authority to the client. The confirmation field can be generated by a model. Require a separate human review in the client.

For automatic checkpoints on Claude Code file edits, merge this optional [PreToolUse hook](https://code.claude.com/docs/en/hooks) into the trusted project's `.claude/settings.local.json`. Replace both absolute paths. A checkpoint failure exits with code 2 to block the matched tool. This covers the listed tools within your chosen workflow. Other editors, shell writes and paths outside the managed root need separate protection.

```json
{
  "hooks": {
    "PreToolUse": [{
      "matcher": "^(Edit|Write|MultiEdit|NotebookEdit)$",
      "hooks": [{
        "type": "command",
        "command": "'/absolute/path/to/ghost' --workspace '/absolute/path/to/disposable-project' checkpoint >/dev/null || exit 2"
      }]
    }]
  }
}
```

Client references for [Claude Code](https://code.claude.com/docs/en/mcp), [Cursor](https://cursor.com/docs/context/mcp) and [Windsurf](https://docs.windsurf.com/windsurf/cascade/mcp). The server implements [MCP tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) over stdio. The pipe test exercises all four tools. Client UI integration still needs verification.

## Platforms

| Host | Checkpoints | Runtime verification |
| --- | --- | --- |
| macOS on Apple Silicon | APFS clonefile with verified copy fallback | CLI, TUI, MCP, Cargo race and local Ollama tested |
| Linux x86-64 | FICLONE on supported filesystems, copy fallback | Native Ubuntu CI. Race requires Bubblewrap |
| Windows x86-64 | Verified shadow copies with exact-tree reuse | Guarded file edits, reviewed plans, MCP and limited ConPTY. Race disabled |

On Windows, use a private local NTFS project and run `cargo run --locked --release -p ghost-cli -- demo`. The demo works in a disposable directory. Direct writes and deletions follow the same Guarded approval policy as on Unix. ConPTY accepts `pwd`, `ls`, `ls -la`, `true`, `false` and simple ASCII `echo` messages. Other shell commands and races are refused before running a plan. See [Windows restrictions](SECURITY.md#windows).

Keep separate backups and stop other writers. A single changed file or subtree can be swapped atomically on macOS and Linux. Multi-path recovery uses staged moves and verification. See [test results](RESULTS.md) and [security boundaries](SECURITY.md).

## Reproduce

After building the release binary and copying it to `./ghost`, run the following checks from the checkout. Recording requires macOS, Python 3 and Swift. The recorder approves a fixed deletion inside its own temporary project.

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
python3 scripts/check-mcp.py
python3 scripts/check-watch.py --backend native
python3 scripts/check-watch.py --backend poll
python3 scripts/check-race.py
python3 scripts/record-tui.py frames.json
swift scripts/render-tui.swift frames.json assets/demo_preview.gif
python3 benchmarks/run_bench.py
```

The source audit pins both reviewed recordings. Review a new GIF before updating its digest. [MIT](LICENSE) · [Contribute](CONTRIBUTING.md) · [Changes](CHANGELOG.md)
