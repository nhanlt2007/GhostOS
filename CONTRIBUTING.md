# Working on GhostOS

Use macOS with Xcode Command Line Tools, Python 3 and stable Rust with rustfmt and Clippy. Run `./scripts/check.sh` from a clean checkout. For dependency review install `cargo install cargo-audit --locked --version 0.23.0` and run `cargo audit --deny warnings`. Include a regression test for every change to action authorization, checkpoint recovery or the model protocol.

For the optional live integration test and GIF instructions, see [the repair demo](docs/demo.md). Changes to the demo GIF require reviewing each frame and updating the pinned SHA-256 in the release filter.

## Review checklist

- Exercise refusal and recovery as well as success. Use disposable directories and synthetic data.
- Keep network and desktop access out of default tests. Never require a runner to grant Accessibility.
- For performance changes, keep content verification enabled. Include counts, bytes, number of changed files, hardware and per-run timings. See [the benchmark protocol](docs/performance.md).
- Check the staged diff and run `python3 scripts/source-check.py`. New file types need an explicit change to its allowlist. Review additions to Cargo.lock and run with `--locked`.
- Keep prompts, screenshots, machine paths, stashed credentials, raw logs and checkpoints private. Read [SECURITY.md](SECURITY.md) before reporting a defect.

Contributions are submitted under the [MIT License](LICENSE). Submit only material you have the right to share.
