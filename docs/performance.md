# Measuring recovery on APFS

## Version 0.4.0

Release build on Apple M5 Pro, macOS 27.3.1, Rust 1.101.0. The local Cargo cache changed between versions. This run started with **5,000 files totaling 61,967,560 bytes**. Compare versions only with a matching corpus. Each round changes 10 files, deletes 10 and adds 10 before recovery.

| Round | Fresh snapshot | Verified reuse | Rewind | Git restore + cleanup | Independent SHA-256 scan |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 646.028 | 276.540 | 349.287 | 61.771 | 269.564 |
| 2 | 646.748 | 267.268 | 335.374 | 35.754 | 251.088 |
| 3 | 643.737 | 265.354 | 340.856 | 35.049 | 251.725 |
| 4 | 652.792 | 271.995 | 338.918 | 34.213 | 248.953 |
| 5 | 637.484 | 264.446 | 338.596 | 33.937 | 246.926 |
| **Median, ms** | **646.028** | **267.268** | **338.918** | **35.049** | **251.088** |

The full pwd action took 817.722 ms at the median. Git status took 47.634 ms. The Git timings use a pre-existing commit and known added files. GhostOS verifies the managed tree and includes untracked and uncommitted work.

In the separate 64-file, 4 MiB diagnostic, snapshot and verification took 52.296 ms. Rollback and verification took 25.512 ms for three changes. Synthetic AX serialization averaged 4.994 µs for 101 nodes. Direct routing averaged 0.035 µs. These timings exclude model inference and real UI operations.

## Historical comparison for 0.3.0

Two local sessions on Apple M5 Pro, macOS 27.3.1, release builds with rustc 1.101.0. Session A used the first optimized release build. Session B used the final release binary after guarded file creation and plan validation changed. The reference executable used the earlier 0.2 implementation with a timer for the snapshot phase. The comparison is local and the reference binary is excluded from the source archive.

## Method for both versions

Run `python3 benches/repo.py` with the release binary at `./ghost`, Git, a populated Cargo source cache and the macOS SDK. Add `--baseline /path/to/trusted/ghost` for a second executable that emits `snapshot_ms`. Command output is JSON Lines. Use a private temporary directory with space for several copies.

- Each session starts with 5,000 local source and header files totaling 46,640,569 bytes before the marker edit. The selected files depend on the installed cache and SDK. These are disposable copies, not a checkout of an external product.
- Git and each executable get separate trees with matching initial SHA-256 maps. Before each round a different marker is written to both GhostOS trees to force fresh snapshots. Git retains its original marker. Engine order alternates by round.
- After checkpointing, change 10 files, delete 10 and add 10. Require 30 recovered paths and independently compare the full file map. Each fresh run must report CoW. The repeat timing uses the same unchanged tree and requires verified reuse.
- Snapshot timing is internal and includes scanning and verification. Full action timing includes process startup, checkpoint, PTY `pwd`, diff and ledger. Rewind is end-to-end CLI time including internal verification. The independent Python check runs after that timer.
- Git status runs on the clean committed tree. Git restore includes unlinking the ten known additions. The separate SHA-256 scan is Python wall time on the restored Git tree. Git can use its committed baseline. These figures are context for a different operation, not equivalent checkpoint guarantees.

## Historical medians for 0.3.0 in milliseconds

| Operation | A | B |
| --- | ---: | ---: |
| Earlier full snapshot | 2904.463 | 1850.937 |
| 0.3 full snapshot | 720.766 | 605.244 |
| 0.3 verified repeat | 290.386 | 231.917 |
| Earlier rewind | 1604.703 | 726.284 |
| 0.3 rewind | 352.249 | 295.756 |
| Earlier complete pwd action | 3374.381 | 2137.064 |
| 0.3 complete pwd action | 913.903 | 754.133 |
| Git status | 62.783 | 46.225 |
| Git restore + remove additions | 49.792 | 37.062 |
| Independent SHA-256 scan | 459.085 | 254.682 |

The implementation uses bounded parallel hashing and native file clones with clone identity checks. Guarded mode can reuse an identical snapshot after scanning the backing data again. Rewind scans live and saved files concurrently. With at most 128 changes and unchanged directory and link structure it stages just the changed files and verifies the full tree after restoration. Larger or structural changes take the full recovery path.

## Per-round milliseconds

| Session | Earlier snapshot | Full snapshot | Repeat | Earlier rewind | Rewind |
| --- | ---: | ---: | ---: | ---: | ---: |
| A1 | 2772.052 | 720.766 | 290.386 | 1604.703 | 335.073 |
| A2 | 2904.463 | 784.773 | 306.824 | 1758.319 | 351.489 |
| A3 | 3163.132 | 807.028 | 287.566 | 1881.836 | 384.704 |
| A4 | 2944.012 | 702.747 | 268.970 | 1238.272 | 352.249 |
| A5 | 2614.673 | 712.384 | 295.254 | 1088.828 | 368.382 |
| B1 | 1880.064 | 614.479 | 241.145 | 726.284 | 295.932 |
| B2 | 1850.937 | 616.439 | 231.917 | 715.358 | 299.985 |
| B3 | 1843.659 | 592.257 | 242.901 | 729.126 | 294.476 |
| B4 | 1865.972 | 605.244 | 230.491 | 761.429 | 295.756 |
| B5 | 1727.843 | 579.015 | 215.193 | 660.682 | 293.488 |

The OS cache was not flushed. Session-to-session differences are substantial. Five rounds cannot establish tail latency, performance under contention, or results on another disk. A repeated checkpoint is a different workload from a fresh one.

## Smaller diagnostic for 0.3.0

In one final release invocation of `./ghost bench`, the 64-file fixture (4 MiB) took 48.133 ms to checkpoint and 25.613 ms to restore three changes with verification. The private payload reported 0 bytes and the manifest was 6,537 bytes. This excludes filesystem metadata and future copy-on-write growth. Serialization of 101 synthetic nodes averaged 4.776 µs over 500 iterations. Direct routing averaged 0.037 µs over 10,000 iterations. These last two figures exclude interaction with a real app or model.
