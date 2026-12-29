# Reproducing the live repair

[Back to GhostOS](../README.md) · [Animated demo](repair.gif) · [Runner](../scripts/repair-demo.py) · [Renderer](../scripts/render-demo.swift)

## What happened in the recording

The runner prepared a disposable Git copy of the GhostOS workspace and moved the default for `SafetyMode` out of its derive declaration. It intentionally left `mod default_mode;` without a backing file. That incomplete refactor was committed in the temporary repository.

1. **Reproduce.** Offline Cargo check returned `E0583` for the missing `default_mode` module. The temporary commit was `b160074`.
2. **Repair.** Qwen 2.5 7B received the desired path, import and requirement to default to Guarded. It proposed one `WriteFile` with the implementation below. The runner checked the path, operation and Rust syntax against a narrow pattern before invoking GhostOS.
3. **Verify.** The runner hashed the accepted JSON and passed the full digest to `ghost apply --sha256`. Cargo reported 36 passing tests. Git showed only `?? crates/ghost-core/src/default_mode.rs`.
4. **Rewind.** GhostOS restored one path and verified the manifest. Git status was empty and HEAD remained at `b160074`. Running the initial check reproduced the original compiler diagnostic.

```rust
use super::SafetyMode;

impl Default for SafetyMode {
    fn default() -> Self {
        Self::Guarded
    }
}
```

The model supplies code within a known repair contract. The runner supplies the diagnosis, approval rule, Cargo invocation and success checks. This test covers one constrained task. It does not measure independent bug discovery. The temporary repository is deleted on normal exit.

## Run and render

Follow [the setup instructions](../README.md) first. Ensure the model is local, the test dependencies are cached and the binary is available as `./ghost`. Run in macOS with Swift and the system frameworks. The rendering step needs no desktop permissions.

```sh
recording="$(mktemp -d)"
python3 scripts/repair-demo.py > "$recording/run.txt" &&
  swift scripts/render-demo.swift "$recording/run.txt" "$recording/repair.gif"
```

The renderer consumes the runner’s concise stdout. Cargo build noise on stderr is excluded. It renders a terminal view, shortens waiting time and displays the first 12 characters of the reviewed digest. It never reads other windows. The included GIF lasts 17.33 seconds and has 21 frames. Timings, generated whitespace, hash and temporary commit can vary on another run.

If the model proposes additional operations or unapproved source, the runner exits before applying the plan. Keep the check in place. For a deterministic integration check without Ollama, use `python3 scripts/repo-check.py --replay scripts/recorded-plan.json`. That separate test adds a predefined integration test to the unmodified workspace and removes it with rewind.

Review all frames before replacing the tracked GIF. Only the reviewed file digest is permitted by the source filter. Never commit private transcripts or local run logs.
