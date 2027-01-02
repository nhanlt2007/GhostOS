# GhostOS 1.0.0 verification

Measured on Apple M5 Pro, macOS arm64, APFS. Rust stable 1.101.0 and Cargo 1.101.0. Measurements are local samples, including ordinary scheduler and filesystem noise. Times are elapsed wall time unless marked as CPU time. Benchmarks run in disposable directories. No Accessibility permission was needed.

## Repository benchmarks

### Packed bases for small files

On APFS, one sequential read of `data.pack` replaces opening 10,000 stored files on each verification. GhostOS still hashes every stored file and scans the live tree. The first `ghost checkpoint --pack-base` writes a separate 10,238,993-byte copy in this fixture. Both full manifests are 1,036,076 bytes. These are logical lengths. The packed base trades disk space and memory for fewer filesystem operations. Subsequent one-file patches use APFS CoW.

| Wall time in ms | CoW p50 | Packed p50 | Change | CoW p99 | Packed p99 | Faster pairs |
|:---|---:|---:|---:|---:|---:|---:|
| Incremental checkpoint | 166.971 | 98.938 | -40.75% | 188.102 | 129.532 | 20/20 |
| Rewind 30 changes | 229.356 | 165.370 | -27.90% | 279.428 | 215.399 | 20/20 |
| Rewind unchanged tree | 155.464 | 81.998 | -47.26% | 165.789 | 94.244 | 20/20 |
| Rebuild all 10,000 files | 664.702 | 495.283 | -25.49% | 720.706 | 511.828 | 20/20 |

The [raw results](benchmarks/packed-10k.json) compare [1be16d6](https://github.com/nhanlt2007/GhostOS/commit/1be16d63ba8729c09b1da2585d61af2d14de8b2d) with the packed option. The release CLIs alternated order for 20 pairs. Each repository started with 10,000 files of 1 KiB. One file changed before each checkpoint. Each first rewind restored ten edits, ten additions and ten deletions. Each second rewind targeted the same step immediately. Independent path and SHA-256 checks passed after all 84 rewinds. Timings include CLI startup and exclude the external checks. Nearest-rank p99 is the maximum of 20 samples.

A [second run](benchmarks/packed-restore-10k.json) removed the entire `src` directory after each checkpoint. Both CLIs reported 10,000 restored files and passed independent digest checks on all 42 rewinds including round zero. Packed restores create the directory structure first, write files concurrently in a temporary tree and verify it before moving any live files.

Round zero was a single full checkpoint per CLI in each run, excluded from the table. In the 30-change scenario it took 630.048 ms with CoW and 191.071 ms packed. The corresponding changed rewinds took 245.534 ms and 166.734 ms. The 20 ms checkpoint and 15 ms rewind targets remain open.

| CPU time p50 in ms across threads | CoW system | Packed system | CoW total | Packed total |
|:---|---:|---:|---:|---:|
| Incremental checkpoint | 1732.995 | 764.148 | 1775.826 | 800.506 |
| Rewind 30 changes | 2474.964 | 1517.702 | 2532.317 | 1572.214 |
| Rewind unchanged tree | 1765.859 | 771.529 | 1809.715 | 808.412 |

To reproduce, build the baseline as `../ghost-before` and this release CLI as `./ghost` on APFS.

```sh
python3 benchmarks/run_bench.py --paired-incremental --profile-rewind --pack-base --sizes 10000 --rounds 20 --baseline ../ghost-before --output packed-10k.json
python3 benchmarks/run_bench.py --paired-incremental --remove-src --pack-base --sizes 10000 --rounds 20 --baseline ../ghost-before --output packed-restore-10k.json
```

In the [QEMU lab](#merkle-checkpoints-and-vm-power-cuts), append `packed` to the command ending in `check-vm.py 10000`. All four simulated cuts on Linux ext4 recovered 10,000 files and a verified ledger after reboot. The cuts covered checkpoint publication, the first move, the point before sync and the committed rewind. This exercises guest interruption while the host and its disk cache remain powered.

### SHA-256 scans and rewind

The baseline is [2c32359](https://github.com/nhanlt2007/GhostOS/commit/2c32359c5936739f7fbf04d4a133ad8b1d0d8f90). Each test alternated the order of two release CLIs for 20 pairs after round zero. Times include CLI startup. The p99 is the maximum of 20 observations, so individual outliers matter. A negative change means lower latency.

| Wall time in ms | Old p50 | New p50 | Change | Old p99 | New p99 | Faster pairs |
|:---|---:|---:|---:|---:|---:|---:|
| Incremental checkpoint | 233.662 | 228.395 | -2.25% | 275.760 | 243.286 | 14/20 |
| Rewind 30 changes | 316.542 | 296.545 | -6.32% | 433.459 | 320.911 | 19/20 |
| Rewind unchanged tree | 309.481 | 207.991 | -32.79% | 338.894 | 277.825 | 20/20 |
| Verified diff, 64 MiB file | 479.569 | 96.913 | -79.79% | 719.573 | 104.736 | 20/20 |

The [10,000-file APFS test](benchmarks/scan-10k.json) began with 1 KiB files. Each incremental checkpoint saved a single changed file. The first rewind undid ten edits, ten additions and ten deletions. The second rewind used the same target with no intervening changes. Independent path and SHA-256 checks passed after all 84 rewinds, including round zero. The initial full checkpoint and changed rewind took 892.855 ms and 314.720 ms on the baseline and 933.233 ms and 299.501 ms on the new build. Those samples are excluded from the percentiles.

The [separate scan test](benchmarks/hash-64m.json) uses one 64 MiB file to reduce directory overhead. Each `ghost diff 1` hashes the stored and live versions. Python verifies the resulting revision independently. Both CLIs also detected a one-byte change after restoring the original mtime. These are end-to-end CLI measurements, including filesystem reads and ledger validation.

| CPU time p50 in ms | Old user | New user | Old system | New system | Old total | New total |
|:---|---:|---:|---:|---:|---:|---:|
| Incremental checkpoint | 115.181 | 59.416 | 2191.609 | 2265.203 | 2306.790 | 2322.964 |
| Rewind 30 changes | 160.676 | 77.052 | 2914.455 | 2988.721 | 3070.945 | 3066.996 |
| Rewind unchanged tree | 164.129 | 57.554 | 2985.912 | 2222.616 | 3152.138 | 2277.488 |
| Verified diff, 64 MiB file | 402.865 | 71.342 | 22.843 | 20.309 | 425.899 | 91.838 |

CPU samples use the delta in child resource usage around each CLI invocation, summed across threads. Total p50 is calculated from paired user and system time in each sample. CPU time can exceed wall time. User time includes SHA-256, sorting and other application work. System time includes kernel I/O and scheduling.

On Apple Silicon the release build enables RustCrypto's ARM SHA-256 dispatch. Scans start with at most 16 workers and can grow at 2,048 entries to a limit of 28 per scan on this machine. Live and stored scans may overlap. Every changed rewind still verifies the full result after moving files. If the workspace already matches and no recovery is pending, the verified trees are sufficient to record the event without a second live scan. The 20 ms snapshot and 15 ms changed rewind goals remain open.

To reproduce, build the baseline as `../ghost-before` and the new CLI as `./ghost` on the same APFS volume.

```sh
python3 benchmarks/run_bench.py --paired-incremental --profile-rewind --sizes 10000 --rounds 20 --baseline ../ghost-before --output scan-10k.json
python3 benchmarks/hash_scan.py --baseline ../ghost-before --rounds 20 --output hash-64m.json
```

### Merkle checkpoints and VM power cuts

For 20 single-file edits on APFS, total incremental manifest storage fell from **20,378,140 to 3,600 bytes** (99.982% smaller). Individual manifests used 1,018,907 bytes before and 180 bytes after. This measures logical `manifest.json` bytes only. The full base index grew from 1,018,907 to 1,036,076 bytes. Payload blocks, filesystem allocation and ledger records are separate.

| 10,000 files on APFS | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| [6745906](https://github.com/nhanlt2007/GhostOS/commit/6745906e6b8398cdf32dbc8774d0cd68c761467f) | 232.940 | 275.310 | 298.852 | 366.510 |
| Merkle delta | 226.886 | 269.654 | 301.347 | 377.113 |

Snapshot p50 fell 2.60% and p99 fell 2.05%. The new build was faster in 14 of 20 pairs. Rewind p50 rose 0.83% and p99 rose 2.89%. The new build was faster in 9 of 20 pairs. With 20 pairs, p99 is the slowest sample. The 20 ms and 15 ms targets remain open.

[Raw timings and sizes](benchmarks/merkle-10k.json) cover alternating CLI runs including startup. Each incremental snapshot recorded one changed file, and each rewind undid ten edits, ten deletions and ten additions. Independent name and SHA-256 checks passed for all 42 restored trees outside the timers. The first full snapshot and rewind took 763.404 ms and 279.096 ms on the baseline and 830.400 ms and 299.536 ms on this build. These two initial samples are excluded from the percentiles.

The full manifest stores 256 ordered SHA-256 page hashes alongside the canonical tree. The page selector assigns each path to a stable bucket so an insertion does not shift unrelated pages. The writer compares the scanned trees, refreshes the affected pages and computes a new root. A delta records its full base ID, the root and file changes, with explicit tombstones for deletions. On restore, the reader validates the base against its ledger entry, checks the reconstructed root and verifies the separate patch payload. The live tree and stored base are still scanned in full. The resulting I/O cost grows with file count.

To reproduce, build `6745906` as `../ghost-before` and the current release CLI as `./ghost`.

```sh
python3 benchmarks/run_bench.py --paired-incremental --sizes 10000 --rounds 20 --baseline ../ghost-before --output merkle-10k.json
```

#### Four abrupt VM shutdowns

Each case used a fresh Linux 6.12.123 ARM64 guest under QEMU 10 with a private 192 MiB ext4 image and 10,000 files. A test-only helper paused the real Rust checkpoint or rewind code at a selected boundary. The host killed the QEMU process with SIGKILL and booted a new guest from the same disk. The recovery guest ran the normal release CLI. All four final file counts and BusyBox SHA-256 checks matched the saved list. Every case finished with a verified ledger and no pending operation.

| Cut immediately after | State at reboot | Verified behavior | CLI rewind ms |
|:---|:---|:---|---:|
| Publishing the Merkle delta before recording the step | Checkpoint pending | Recovered the intent exactly once and restored step 2 | 1223.807 |
| First live rename | Rewind pending | Blocked a new checkpoint and the wrong target, then restored step 2 | 3180.145 |
| Verifying the live tree before syncing parent directories | Rewind pending | Required an explicit retry and restored step 2 | 3992.239 |
| Ledger commit before clearing the marker | Rewind pending | Preserved a subsequent edit, then honored an explicit rewind | 1733.069 |

Times are the CLI's rewind measurements in emulation. They exclude boot and independent checks. The guest used the copy fallback on ext4. QEMU used writeback caching. Host memory and the host page cache survived every cut. These tests exercise guest power loss and remount behavior. They cannot establish physical disk durability. [Storage limits](SECURITY.md#interrupted-rewinds)

<details>
<summary>Reproduce the VM lab on an ARM64 Docker host</summary>

Use a new temporary build directory. The container receives only the script and binaries below. The test container runs without network access or elevated capabilities. Its temporary filesystem holds the raw disks. The host build directory remains available for review afterward. The Alpine package versions may change over time.

```sh
set -eu
lab=$(mktemp -d)
target=aarch64-unknown-linux-musl
rustup target add "$target"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo build --release --locked --target "$target" -p ghost-cli --no-default-features
cp "${CARGO_TARGET_DIR:-target}/$target/release/ghost" "$lab/ghost"
cargo test --release --locked --target "$target" -p ghost-rewind --lib --no-run --message-format=json > "$lab/build.json"
child=$(python3 -c 'import json,sys; print(next(x["executable"] for x in map(json.loads,sys.stdin) if x.get("executable")))' < "$lab/build.json")
cp "$child" "$lab/child"
cp scripts/check-vm.py "$lab/"
mkdir "$lab/input"
mv "$lab/child" "$lab/ghost" "$lab/check-vm.py" "$lab/input/"
chmod 755 "$lab/input" "$lab/input/child" "$lab/input/ghost"
chmod 644 "$lab/input/check-vm.py"
docker build -t ghostos-qemu-lab:local - <<'DOCKER'
FROM alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
RUN apk add --no-cache qemu-system-aarch64 linux-virt busybox-static e2fsprogs cpio zstd python3
DOCKER
docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
  --user 65534:65534 --memory=1g --cpus=3 --pids-limit 192 --read-only \
  --tmpfs /tmp:rw,size=512m -v "$lab/input:/lab:ro" -w /tmp \
  ghostos-qemu-lab:local python3 -u /lab/check-vm.py 10000
```

</details>

### Streaming scans and power-loss simulations

Large scans now hash batches of 64 entries while directory traversal continues. The queue is bounded. The scanner still reads every regular file and checks SHA-256 on the live tree and stored payload. On Unix, GhostOS flushes newly staged files and syncs the affected live parent directories before recording a successful rewind.

| 10,000 files on APFS | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| [8f456b3](https://github.com/nhanlt2007/GhostOS/commit/8f456b3258b75e2e9b591deac756381ce9203cde) | 235.335 | 252.246 | 311.113 | 340.792 |
| Streaming scans with Unix flushes | 220.643 | 237.487 | 299.913 | 322.634 |

Snapshot p50 fell 6.24% and p99 fell 5.85%. The new build was faster in 16 of 20 pairs. Rewind p50 fell 3.60% and p99 fell 5.33%. The new build was faster in 18 of 20 pairs. With 20 pairs, nearest-rank p99 is the slowest sample. The 20 ms snapshot and 15 ms rewind targets remain open.

[Raw timings in nanoseconds](benchmarks/power-10k.json) include CLI startup. The two release binaries alternated order. Each timed incremental checkpoint saved a one-file patch. Each rewind restored ten edits, ten deletions and ten additions. Independent path and content checks passed for all 42 trees outside the timers. The first full snapshot and rewind are excluded from the percentiles. They took 785.736 ms and 283.294 ms on the baseline and 885.981 ms and 289.915 ms on the new build. One initial pair cannot establish a trend.

#### Recovery under simulated write loss

Each test kills a child at a known boundary and alters the disposable on-disk state before reopening the workspace. The large test discarded the root directory updates but retained the changes under `src`. GhostOS blocked normal work and rejected a different recovery target. An explicit retry took **242.360 ms** for 10,000 files in one release run, measured inside the recovery API after acquiring the lock. The test checked every file against its expected bytes and confirmed a single rewind record on reopening.

Two separate tests truncated a published incremental patch and a committed ledger record. Both blocked further writes and preserved live edits. These are application-level fault simulations. They do not test an actual power cut or guarantee device durability. See [recovery limits](SECURITY.md#interrupted-rewinds).

Build the baseline at `8f456b3` as `../ghost-before` and the current release binary as `./ghost`, then run

```sh
GHOST_TEST_LARGE=1 cargo test --locked --release -p ghost-rewind power_loss -- --nocapture
python3 benchmarks/run_bench.py --paired-incremental --sizes 10000 --rounds 20 --baseline ../ghost-before --output power-10k.json
```

### Ledger write failures and recovery

The new writer stages a complete JSONL generation, syncs it and replaces the committed history. The test suite injects storage and I/O errors at four write boundaries, kills a subprocess during a partial write, checks that a reader sees the previous history and races eight writers for the same step. Exactly one publisher commits that sequence. Existing damaged or truncated histories are rejected without automatic edits.

On Unix, two CLI tests set a file size limit in a child process to force the OS to reject the next ledger write. One test interrupts checkpoint publication and the other interrupts rewind after live moves. Both verify that the previous ledger bytes survive, status reports the pending operation and a retry produces exactly one recovery record. These tests do not simulate physical power loss. See [storage limits](SECURITY.md#ledger-publication).

| 10,000 files on APFS | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| [ee9953b](https://github.com/nhanlt2007/GhostOS/commit/ee9953bbfd36a16152f0a2549eddcc2b08cd432b) | 218.835 | 235.227 | 286.175 | 313.790 |
| Atomic ledger replacement | 218.158 | 245.887 | 290.570 | 325.641 |

[Raw samples](benchmarks/ledger-10k.json) cover 20 alternating pairs plus one initial full snapshot per build. Snapshot p50 was essentially flat and rewind p50 increased 1.54%. The new writer was slower in 16 of 20 pairs for each operation. The p99 columns are the maxima of 20 observations. Publishing a complete ledger costs additional I/O as history grows. Each initial full snapshot is excluded from the percentiles. The baseline took 1110.637 ms to save and 274.965 ms to rewind in round zero. The candidate took 848.215 ms and 286.310 ms.

Both binaries saved a one-file patch per measured round and restored ten edits, ten additions and ten deletions. The Python harness verified all 42 restored trees outside the timers. CLI startup is included. To reproduce, place the two release binaries at `../ghost-before` and `./ghost`.

```sh
cargo test --locked -p ghost-core ledger_tests
cargo test --locked -p ghost-cli --test e2e file_limit
python3 benchmarks/run_bench.py --paired-incremental --sizes 10000 --rounds 20 --baseline ../ghost-before --output ledger-10k.json
```

### Native watching and verified recovery

Both release builds used the incremental backend on the same APFS volume. One file changed between checkpoints. Each timed rewind had ten edits, ten additions and ten deletions to undo. All 42 restored trees passed independent name and content checks. The harness also verified that each incremental patch contained just the marker file. [Raw nanosecond samples](benchmarks/native-10k.json)

| 10,000 files | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| [332dd33](https://github.com/nhanlt2007/GhostOS/commit/332dd330b76cda19d655a24e5f24a01f68e74408) | 288.013 | 314.474 | 373.569 | 457.441 |
| [dd721c0](https://github.com/nhanlt2007/GhostOS/commit/dd721c042fdc1d54e09b6136fadc0f98f41432af) | 275.767 | 317.987 | 361.289 | 400.538 |

Twenty pairs alternated CLI order. The timer includes process startup and excludes the independent Python checks. The new build won 15 of 20 snapshot pairs and 16 of 20 rewind pairs. Snapshot p50 fell 4.25% and rewind p50 fell 3.29%. The slowest snapshot rose 1.12% and the slowest rewind fell 12.44%. Nearest-rank p99 is the maximum of 20 here. These small samples and variable host load limit conclusions about tail latency. Compare within this table only. Both operations remain above the 20 ms and 15 ms targets.

The separate first full snapshot took 1119.556 ms on the baseline and 1183.298 ms on the candidate. Their first rewinds took 460.179 and 409.470 ms. These round-zero observations are excluded from the table.

Large guarded captures can verify the previous base while hashing live files. Rewind overlaps manifest decoding with the live scan, writes a recovery marker and checks the entire restored tree against the manifest. The CLI measurements above do not include waiting for filesystem events.

**Watcher and interruption tests.** On macOS, the 10,000-file FSEvents test observed both an OS rescan request and an ordinary event. A separate polling run caught a same-size, same-mtime edit on a scheduled SHA-256 audit. Each mode restored two states checked byte for byte. The Rust tests kill a child process after checkpoint publication, midway through a multi-file restore and after ledger commit. See [interrupted rewinds](SECURITY.md#interrupted-rewinds) for the required recovery steps and limitations.

To reproduce, place a release binary of `332dd33` at `../ghost-before` and the `dd721c0` build at `./ghost`. These timings precede the explicit lease unlock fix.

```sh
python3 benchmarks/run_bench.py --paired-incremental --baseline ../ghost-before --sizes 10000 --rounds 20 --output native-10k.json
python3 scripts/check-watch.py --backend native
python3 scripts/check-watch.py --backend poll
cargo test --locked -p ghost-rewind recovery::tests
```

### Incremental checkpoints on APFS

One file changed between checkpoints in each 10,000-file Git workspace. For each release build we measured an initial full checkpoint separately, then alternated the order of ten timed pairs. All operations include CLI startup. [Raw measurements including round zero](benchmarks/incremental-10k.json)

| Build | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| [060123f](https://github.com/nhanlt2007/GhostOS/commit/060123f7f02eeab391d693318211eac41538ad78) | 601.796 | 641.211 | 268.825 | 289.535 |
| Incremental | 178.830 | 194.309 | 241.917 | 253.776 |

The incremental snapshot took **70.3% less time** at p50. Rewind p50 fell **10.0%** in this run. Rewind still hashes the full saved base, its patch and the restored workspace. Filesystem and scheduler noise can affect both numbers. With ten samples per build, nearest-rank p50 is the fifth sorted time and p99 is the maximum. Neither operation met the 20 ms snapshot or 15 ms rewind goal.

**First checkpoint.** In round zero, the baseline took 689.770 ms to save and 275.504 ms to rewind. The new build took 626.941 ms and 305.904 ms. These single observations are excluded from the table.

**Workload.** Each file initially contains 1 KiB. Before each checkpoint the harness writes a new marker to `src/f0.rs`. The new build stored that one file relative to the same verified full base in all ten timed pairs. The harness checked the on-disk patch layout. Each rewind then had to undo ten edits, ten additions and ten deletions. An independent Python digest checked names and contents after all 22 restores. These results cover sparse edits. Large or structural changes may require a full copy.

**Watcher.** A separate test preserved a file's size and mtime while replacing its contents. The periodic SHA-256 comparison found it in 69.722 ms on poll three. A new file triggered the metadata path on poll four. Both restores passed independent byte comparisons of all 10,000 files. Comparison times exclude the poll delay and subsequent checkpoint.

To reproduce, put a release build of `060123f` at `../ghost-before` and the incremental release build at `./ghost`.

```sh
python3 benchmarks/run_bench.py --incremental --baseline ../ghost-before --sizes 10000 --rounds 10 --output incremental-10k.json
python3 scripts/check-watch.py
```

### 10,000 files on APFS

Ten alternating pairs compare [1770030](https://github.com/nhanlt2007/GhostOS/commit/17700306f4c76aca599b0f69f9f90980de696b6c) with the directory-relative build. Both release binaries ran on the same volume. The timer includes CLI startup. [Raw samples in nanoseconds](benchmarks/apfs-10k.json)

| Build | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|:---|---:|---:|---:|---:|
| 1770030 | 923.526 | 1157.422 | 375.180 | 422.453 |
| Directory-relative | 755.115 | 809.198 | 309.001 | 403.460 |

Snapshot p50 fell **18.2%** and rewind p50 fell **17.6%**. Snapshot was faster in 10 of 10 pairs and rewind in 8 of 10. With ten observations per build, nearest-rank p50 is the fifth sorted observation and p99 is the maximum. These runs do not establish a production tail bound. Both operations remain above the 20 ms snapshot and 15 ms rewind targets.

Each Git workspace starts with 10,000 source files of 1 KiB each. A new marker replaces the first file before each checkpoint. All 20 checkpoints reported fresh CoW without reuse. Each rewind restores ten edits, ten deletions and ten additions. An independent Python check verified the complete file names and contents after every rewind, outside the timer.

The scanner now builds relative paths directly. On macOS, GhostOS opens each batch root once for file reads, clone operations and attribute lookups, with up to 16 workers per batch of at least 2,048 entries. Concurrent live and saved-tree scans can use two batches. Each scan checks the root identity again before returning. The clone identity check for nonempty files and full SHA-256 verification remain enabled.

To reproduce, put a release build of `1770030` at `../ghost-before` and the directory-relative release build at `./ghost`, then run from the repo root.

```sh
python3 benchmarks/run_bench.py --baseline ../ghost-before --sizes 10000 --rounds 10 --output apfs-10k.json
```

### Earlier large and nested workspaces

These 60 measurements alternate the earlier eight-worker build with [f55204a](https://github.com/nhanlt2007/GhostOS/commit/f55204ae198f3f762d440841b7f24eb550af9223) on the same APFS volume. Each row has ten observations. The nearest-rank p99 is the slowest of ten. Compare results within each pair because machine load varied substantially between sessions.

**Thirty changed paths** · [Raw timings](benchmarks/large.json)

| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|---:|:---|---:|---:|---:|---:|
| 5,000 | Baseline | 932.852 | 1118.673 | 264.495 | 420.233 |
| 5,000 | GhostOS | 832.112 | 1112.227 | 251.663 | 314.051 |
| 10,000 | Baseline | 1838.998 | 1997.948 | 622.929 | 845.641 |
| 10,000 | GhostOS | 1506.117 | 1826.203 | 464.127 | 563.520 |

That build runs up to eight workers per batch, avoids a second manifest lookup per cloned file and batches staging by directory. At 10,000 files the median checkpoint dropped 18.1% and rewind dropped 25.5%. Both still exceed the latency goals.

**Deleting src/module** · [Raw timings](benchmarks/nested.json)

| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|---:|:---|---:|---:|---:|---:|
| 5,000 | Baseline | 810.004 | 847.691 | 1553.690 | 1650.733 |
| 5,000 | GhostOS | 682.236 | 769.936 | 204.198 | 214.720 |

This case removes ten files inside a nested directory alongside 4,990 other source files. The earlier build staged all of `src`. The new build stages the missing subtree alone and still verifies the whole workspace. Median rewind was 7.61× faster in this case. Multi-path moves can still be interrupted. Stop other writers before recovery.

To reproduce, use a release build of `f55204a` at `../ghost-before` and a release build of `1770030` at `./ghost`.

```sh
python3 benchmarks/run_bench.py --baseline ../ghost-before --rounds 10 --sizes 5000 10000 --output large.json
python3 benchmarks/run_bench.py --baseline ../ghost-before --rounds 10 --sizes 5000 --nested-module --output nested.json
```

### Earlier paired builds on the same host

The new scanner checks file type, mode, size and mount on the same open file used for hashing. It rejects a short or overlong read. APFS private-byte queries now run in parallel. Each rewind still hashes the saved snapshot and live workspace, verifies staged content and checks the whole restored workspace.

Both binaries use release builds. Each pair alternates order, starting with [08fd886](https://github.com/nhanlt2007/GhostOS/commit/08fd8862b8b5d00117b720149196e9adca0ee13b) in round one. Both timers include CLI startup. An independent digest check runs outside each timer. Ten observations per cell make the nearest-rank p99 the single slowest sample. A larger run would be needed to estimate tail latency reliably.

**Ten edits, ten deletions and ten additions** · [Raw samples](benchmarks/paired.json)


| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|---:|:---|---:|---:|---:|---:|
| 1,000 | Baseline | 116.573 | 138.017 | 52.437 | 55.267 |
| 1,000 | GhostOS | 105.524 | 151.600 | 44.776 | 46.425 |
| 5,000 | Baseline | 485.806 | 556.414 | 206.012 | 244.431 |
| 5,000 | GhostOS | 436.930 | 459.343 | 169.632 | 181.422 |
| 10,000 | Baseline | 911.491 | 1019.140 | 409.189 | 461.031 |
| 10,000 | GhostOS | 819.350 | 863.205 | 311.218 | 330.496 |

Across 5,000 files the median checkpoint took 10.1% less time and rewind took 17.7% less time. At 10,000 files the reductions were 10.1% and 23.9%. The worst 1,000-file checkpoint rose from 138.017 to 151.600 ms. Neither build reached the 20 ms checkpoint or 15 ms rewind goals on these repositories.

**One deleted module** · [Raw samples](benchmarks/paired-module.json)

The second scenario removes a ten-file top-level directory and leaves 4,990 sibling files in a separate directory untouched. Structural recovery now stages only affected top-level paths. Changes under a single large top-level directory may still require staging that entire subtree.

| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|---:|:---|---:|---:|---:|---:|
| 5,000 | Baseline | 686.490 | 768.054 | 1135.348 | 1255.996 |
| 5,000 | GhostOS | 628.518 | 686.301 | 205.322 | 216.639 |

The median time to restore the missing module fell from 1,135.348 ms to 205.322 ms (5.53× faster). This comparison applies to the two builds in this scenario only.

To repeat, build the previous CLI in a separate checkout of `08fd886` and save it as `../ghost-before`. Build the updated release binary at `./ghost`, then run the following commands.

```sh
python3 benchmarks/run_bench.py --baseline ../ghost-before --rounds 10 --output paired.json
python3 benchmarks/run_bench.py --baseline ../ghost-before --rounds 10 --sizes 5000 --remove-module --output paired-module.json
```

### Earlier Git and recursive copy comparison

These measurements predate the scanner changes. Compare methods within this table, since host load varied between sessions.

**The 20 ms capture, 15 ms recovery and 15× speed targets were missed at all three repository sizes.** Git was fastest in this workload. GhostOS beat a full recursive copy on both operations. At 10,000 files its p50 speedups over copying were 2.27× for capture and 7.96× for restore.

| Files | Method | Snapshot p50 ms | p99 ms | Rewind p50 ms | p99 ms |
|---:|:---|---:|---:|---:|---:|
| 1,000 | GhostOS | 152.750 | 166.020 | 73.609 | 85.749 |
| 1,000 | Git | 65.701 | 71.240 | 49.477 | 57.730 |
| 1,000 | cp -r | 373.139 | 454.064 | 531.195 | 750.825 |
| 5,000 | GhostOS | 654.201 | 838.582 | 265.691 | 331.423 |
| 5,000 | Git | 84.783 | 112.901 | 66.371 | 90.769 |
| 5,000 | cp -r | 1877.820 | 2514.785 | 2664.746 | 3401.095 |
| 10,000 | GhostOS | 913.904 | 994.537 | 395.657 | 445.589 |
| 10,000 | Git | 65.345 | 71.634 | 56.009 | 70.427 |
| 10,000 | cp -r | 2071.754 | 2291.219 | 3148.925 | 3319.686 |

[Raw nanoseconds](benchmarks/results.json) · [Benchmark code](benchmarks/run_bench.py)

Run `python3 benchmarks/run_bench.py --rounds 10` from a checkout with the release executable at `./ghost`. This overwrites the sample JSON unless you pass `--output`. Use a native clone-capable volume. The script rejects copy fallback or reuse for GhostOS. Ten samples per cell use nearest rank, so p99 is the observed maximum and has low statistical confidence. Use `--rounds 100` for a longer run. The three methods rotate order and share the host with other processes. No cache eviction or exclusive CPU allocation.

Each independent Git repository begins with one committed directory of 1,024-byte Rust files. Each round changes the first file to force a unique checkpoint. Restore follows ten modifications, ten deletions and ten additions. Timing includes CLI startup. An external digest of every filename and file body must agree after recovery. These checks sit outside the timed intervals.

- Git times `git add src` and `git commit` against an existing index, then `git reset --hard HEAD` and `git clean -fd -- src` in the disposable benchmark only. Git reuses unchanged objects and has different recovery and history semantics.
- Copy times `cp -r` and then removal of the modified directory plus a fresh recursive copy back. The OS controls how the copy is implemented.
- GhostOS times `ghost checkpoint` and `ghost rewind STEP`. It hashes the complete tree, verifies clone identities and destination data, and records the checkpoint. Rewind checks stored and live files, stages changed paths and verifies the final tree. Metadata operations and hashing scale with the number of files even when data blocks are shared.

## Milestone samples

Single release runs of `ghost bench` with 64 files of 65,536 bytes each, three changed paths and internal SHA-256 verification. The timer excludes startup. The router and synthetic 101-node AX serializer columns are means over 10,000 and 500 iterations respectively. No live desktop benchmark is implied. Worker parallelism now starts at 16 entries instead of 96. Host load also varied between these runs.

| Milestone | Tests | Snapshot ms | Rewind ms | AX JSON µs | Router µs |
|---|---:|---:|---:|---:|---:|
| 1 · Brand and build | 36 | 57.875 | 31.964 | 5.868 | 0.046 |
| 2 · Timeline | 37 | 63.498 | 36.234 | 7.236 | 0.053 |
| 3 · Race | 38 | 51.208 | 25.565 | 5.097 | 0.037 |
| 4 · Filtering | 40 | 55.367 | 30.058 | 6.454 | 0.050 |
| 5 · MCP and storage | 41 | 19.084 | 13.840 | 5.206 | 0.044 |
| Post-review · revision checks and sparse restore | 47 | 25.184 | 18.226 | 8.310 | 0.062 |

## Integration evidence

- The [TUI capture](assets/demo_preview.gif) records real terminal cells. An approved `rm -rf src/` deleted the fixture directory. Enter recovered the original bytes and preserved the earlier new file. The pre-deletion checkpoint took 9.754 ms and the recorded rewind took 2.338 ms. The UI stopwatch includes lock acquisition. The ledger records the operation through final tree verification, before ledger append and cleanup.
- A real Ollama `qwen2.5:7b` repair of a missing Rust module took 23.351 ms for the checkpoint and 6.066 ms for verified rewind. The scoped plan passed 41 workspace tests. Git showed only the approved file, then a clean status and unchanged HEAD. The original E0583 error returned.
- A separate two-file Rust race used three prompts with that same local model. The initial checkpoint took 14.465 ms. Creating and verifying three clones took 2.135 ms more. The three model-plus-test times were 4895.904, 5134.205 and 6176.157 ms. Each passed. Pressing m merged the winner, then rewind took 1.320 ms. The clone figure excludes model time, Cargo and merge. Distinct installed models are configurable. No cloud model was used.
- A deterministic race tested attempted reads and writes against an original-project canary and a local socket bind. macOS blocked all three. The faster incorrect answer scored 50% and lost to a fully passing result. Cargo ran in the sandbox. pytest, npm and Linux Bubblewrap still need native integration runs.
- The stdio test covered initialization, tool discovery, bad framing, secret filtering, denied rollback and verified opt-in rollback. A separate loopback HTTP test confirmed synthetic credentials were masked before transmission. Pattern filtering cannot guarantee zero disclosure.
- Rust 1.85 passed workspace checks with `--no-default-features`. The full UI dependencies require Rust 1.88 or newer. Cargo installation was tested in a private prefix. The Homebrew formula has only passed syntax validation and requires a public tag. The client configuration and hook JSON parse. The hook command succeeded on a clean fixture and blocked a restricted one. Editor integrations remain untested.
- Ubuntu and Windows runners passed native Cargo tests on [PR #1](https://github.com/nhanlt2007/GhostOS/actions/runs/52710606981). Filesystem capabilities and permissions still depend on the host. See [security boundaries](SECURITY.md) before trying this build.
