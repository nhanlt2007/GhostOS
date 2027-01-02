# Security boundaries

GhostOS 1.0.0 is for evaluation in a trusted, disposable project owned by one account. Keep independent backups. Other applications running as you can read your data, change files during a scan or modify the program itself. A checkpoint gives you a recovery option for project files. It cannot contain arbitrary code.

## Before you run

1. Use a clean copy with no secrets, unrelated work or running writers. Do not use a home directory, mounted volume root, or a folder synchronized with a cloud service. Avoid live projects with hard links or special metadata.
2. Keep Guarded mode enabled. Review every command and every path. Disable shell and desktop proposals by leaving `--extended` off. Even a new file can change the behavior of your next build. Never run generated code without inspection.
3. Keep the local server on `127.0.0.1` and confirm the intended process owns its port. Choose a downloaded model and disable cloud access. The CLI sends a prompt, examples and a schema. The race command can include one explicitly selected UTF-8 source file of up to 16 KiB. Screenshots and UI trees are excluded. Server behavior, including logs and forwarding, is outside its control.
4. Keep external desktop access off. The default `ax-test` uses only its own AppKit controls. If you enabled Accessibility for testing, turn it off for the hosts that no longer need it. Avoid signed-in applications during testing. An OS permission can affect every command launched by that host.

## Review and release checks

Use `ghost apply PLAN --sha256 DIGEST` with a digest retained from the reviewed bytes. The CLI opens a single-link regular file with no final symlink, limits the read and hashes the same buffer it parses. This option is voluntary. It cannot prove who prepared the plan or protect a compromised reviewer. Store approved plans outside the workspace.

Guarded mode now asks before direct edits to selected execution settings, including Cargo manifests, build scripts, package.json, .cargo, .github and editor automation folders. Autonomous mode refuses these edits. The list is incomplete by design. Ordinary source code, new files, local build hooks and dependencies can all affect subsequent commands. The repair demo accepts only one specific Rust implementation before it compiles anything generated.

Run `cargo audit --deny warnings` with [cargo-audit from RustSec](https://rustsec.org/) and a current advisory database. The release check used cargo-audit 0.23.0 and database revision `488409539`. It found no matching advisories or warnings in 186 locked packages. Repeat this check before publication. This covers known reports in that database and does not certify the source or its dependencies.

## Trust boundaries for v1

- Treat every MCP client as a program with read access to the managed workspace. The stdio server exposes the last 256 events and bounded text diffs. Protect the client and its logs. The default server refuses rewind. With `--allow-rewind`, a client can get the workspace revision from `preview_diff`, supply it with `confirm: true` and discard all work since any saved step. Keep approval controls in the client.
- The command firewall is an allowlist and approval gate. It cannot monitor arbitrary host syscalls. A shell command approved by a person can run outside recovery boundaries. There is no persistent machine-wide interception.
- Before sending prompts to a loopback model, GhostOS filters common credentials, PEM blocks and environment assignments. It filters displayed terminal output after bounded capture and filters text before building previews. These are pattern checks. Encoded data, split streams, novel formats, filenames and messages from other tools can still expose secrets. Previews are local convenience files outside the verified manifest. Never trust a preview as proof of file contents.
- Race accepts one short source file per candidate and refuses symlinks. The test runner clears inherited environment variables, limits CPU time, bounds diagnostic capture and attempts process-group cleanup. On macOS it uses the system sandbox profile plus a private writable directory, system and toolchain read access and a network deny rule. On Linux it requires Bubblewrap, new namespaces and read-only tool mounts. Keep the toolchain and PATH trusted. A missing sandbox stops the test. Dependency downloads are disabled, so projects with missing dependencies may fail. A sandbox reduces exposure but cannot guarantee containment, resource availability or valid test claims. Use isolated, trusted projects only.
- Rewind verifies the stored manifest, stages changes and checks the resulting tree. On macOS and Linux an eligible single target can be exchanged or moved atomically. Concurrent writers, power loss, multiple moves and the separate ledger commit can leave recovery work. Preserve the original project and all of its history on failure.

The CLI checks the recorded post-action tree before an implicit rewind. Explicit step selection on the CLI authorizes overwriting later edits. The TUI review and MCP require the workspace to match the preview revision at the start of restoration. Other programs can still modify files after the check. Stop concurrent writers before restoring.

## Enforcement and limits

- The local client accepts only HTTP on literal `127.0.0.1` with an explicit port and `/v1`, without proxies or redirects. It bounds response size to 1 MiB, accepts 1–32 typed actions and rejects unsupported tools, incomplete replies, ambiguous paths, duplicate writes and empty replacements. Model file paths must be relative. A successful parse establishes structure only.
- Preflight checks precede execution and actions are checked again individually. Unlisted shell commands, deletion, existing file replacement, outside paths and desktop effects need Guarded confirmation. Explicitly approved shell commands run with your user privileges and can bypass path rules, access the network or launch programs. A later failure can leave earlier actions applied.
- Direct file operations use descriptor-relative access. Symlinks, parent traversal, hard-linked file targets and reserved components are denied. Guarded creation uses a no-replace rename. Keep other writers stopped, including during rewind. A sequence of file moves is not an atomic volume swap.
- The PTY caps captured stdout and stderr at 1 MiB each. Timeout defaults to 30 seconds. Rewind requests cancellation of the active group through the workspace lease. Detached sessions, a force-killed runtime and effects outside the workspace are outside recovery scope.
- Normal desktop actions require an explicit single app selection, limited to TextEdit or Calculator. The adapter checks the foreground executable and process identity for UI access. The dedicated external fixture test is separate and requires existing macOS trust. Cross-process AX behavior is unverified in this build.
- Snapshots cover all project entries except top-level `.git` and `.ghostos`, including Git-ignored build products. Encountering a reserved entry such as `.env`, `.ssh` or a private key suffix aborts a scan. This also applies during rewind. File names cannot reliably identify secrets. Move any sensitive data to a safe location before using GhostOS.
- The foreground watcher can receive recursive OS notifications or poll metadata. It periodically compares SHA-256 digests and requests a full scan when the driver signals lost events. Event paths are never used as file operation arguments. The application coalesces event types into fixed-size flags. It does not store an event history. Hints only schedule comparisons. They cannot authorize a restore or suppress hashing during capture. A transient edit can disappear between polls. The watcher releases its workspace lease between polls and has no control over external writers.
- Every incremental checkpoint depends on one full payload and its manifest. New indexed checkpoints bind the ordered page hashes and file metadata to the ledger. A compact delta binds the base ID, edits, deletions and resulting Merkle root to its own ledger entry. The page selector only partitions paths. Each page authenticates complete paths, types, modes, lengths and content digests using SHA-256. A damaged base can invalidate multiple steps. GhostOS rehashes that payload against the ledger and checks the sparse files against the step manifest before recovery. Missing or inconsistent payloads stop recovery. Preserve the whole store and use the same or a compatible binary to restore.
- On Unix, `ghost checkpoint --pack-base` forces a new full copy. The private `.ghostos/snapshots/STEP/data.pack` file (0600) contains unencrypted bytes, including any tracked secrets. Its offsets and lengths come from the verified manifest. GhostOS checks the exact length and each SHA-256 digest on readback. A missing, linked, truncated or inconsistent pack stops recovery. Keep it with its manifest, patches and ledger.
- Packing accepts ordinary directories and single-link regular files up to 64 KiB each and 64 MiB combined with modes up to 0777. It preserves contents, paths and basic permissions. Ownership, timestamps, ACLs, extended attributes and Finder metadata are outside this format. Each loaded base costs up to 64 MiB of file data plus indexes. Later patches use normal tree storage and can include larger files. Back up independently before opting in. Windows and older clients cannot restore dependent steps.
- Limits per tree are 2 GiB of logical file contents and 50,000 nodes. Metadata files are capped at 16 MiB, the ledger at 32 MiB and the snapshot store at 256 entries. Budget enough free space for full copies and restore staging. Shared checkpoints depend on earlier data. Archive the whole history together.
- On Unix, state directories and metadata files must be private to the owner. Newly created metadata files use mode 0600. New ledger entries and intents redact most shell commands, written contents and UI arguments. File names and change lists remain visible. Snapshots contain real data. There is no encryption. Older histories may contain cleartext arguments or permissions that the new checks reject. Test upgrades on fresh copies.
- SHA-256 verifies file contents and the ledger chain. The manifest also compares file sizes, modes, directory modes and symbolic link destinations. Ownership, extended attributes, ACLs, hard-link topology and timestamps are outside the integrity check. A writer able to replace the history can recompute it or remove a valid suffix.
- If integrity checks fail or recovery is interrupted, stop writers and preserve both the working tree and the entire private state directory before investigating. Do not delete individual snapshots. Rewind cannot undo effects on Git history, other apps, remote systems or external paths.

## Sharing a release

Publish only reviewed source, documentation, the pinned demo GIFs and the lockfile. Inspect the staged diff, run `python3 scripts/source-check.py` and review existing Git history separately. The script checks regular indexed files, known patterns and the SHA-256 of both reviewed GIFs. It cannot find every secret or validate the provenance of dependencies. Keep all binaries, private environment settings, checkpoints, credentials, plan files, raw logs and local reports out of the distribution.

## Report a vulnerability

Use [GitHub private vulnerability reporting](https://github.com/nhanlt2007/GhostOS/security/advisories/new) to contact the repository maintainer. Include the affected version, macOS version, impact and a minimal reproduction using synthetic data. Omit personal paths, real credentials, raw logs and checkpoint contents. Keep vulnerability details out of public issues.

Include the exact tag or commit so the maintainer can reproduce the issue on the same build.

## Ledger publication

Writers serialize on the private `.ghostos/ledger.lock` file. GhostOS validates the entire JSONL history and its SHA-256 chain, writes the exact previous bytes plus one record to a private file in the same directory, syncs it and replaces `ledger.jsonl`. Readers see one complete generation. A failed staging write leaves the published ledger unchanged. A forced exit can leave unpublished `.ledger-*` files containing private history. They are never replayed. Keep the store private and allow room for a second ledger of up to 32 MiB during publication.

On Unix, GhostOS calls `fsync` on newly staged regular files using the same handles used for SHA-256 verification. It syncs the staged checkpoint directories from children to parents before publication. After a rewind it verifies the complete live tree, then syncs the affected live parent directories before appending the ledger record. An explicit recovery retry syncs every restored directory because the original move set may have changed. If this flush fails, the marker and displaced files remain for inspection.

The Unix checkpoint, marker and ledger publication paths also request directory sync. A sync failure after replacement can leave the new generation visible. Inspect `ghost status` and `ghost log` before retrying. Windows uses a synced file and same-directory replacement without a directory sync. Never run concurrent writers from different GhostOS versions in one workspace.

`ghost status` checks the committed ledger and reports a pending checkpoint or rewind marker without acquiring a workspace lease. This is a point-in-time observation. The operation may still be running. A valid ledger does not establish that all payloads or live files are intact. An incomplete or corrupted existing JSONL record blocks publication. GhostOS never truncates it to make a check pass.

## Interrupted rewinds

A fresh rewind checks the stored payload, live content and any approved revision. If the trees already match, GhostOS records the rewind without staging files or scanning the unchanged workspace again. A pending marker disables this shortcut. An explicit retry must finish directory synchronization and ledger publication even when all previous moves are already visible.

Before making a live move, GhostOS publishes a private `.ghostos/rewind.pending` marker with the expected ledger sequence and target checkpoint. On restart a matching committed rewind clears the marker without replaying any moves. If interrupted earlier, normal workspace acquisition stops. The marker contains no paths or commands.

Stop writers and copy the entire project and history to a safe location first. Check the preserved live files and the abandoned staging directories under `.ghostos/snapshots`, including `old` and `new`. Only an explicit CLI `ghost rewind STEP` for the recorded target retries an unfinished restore. It rechecks the saved payload and reconstructs the target from the current tree. Abandoned staging data is retained for manual recovery and consumes space. Never remove the marker merely to bypass this check.

The [VM harness](scripts/check-vm.py) terminates only its own networkless QEMU guest and reboots the same ext4 disk. The host page cache survives. This models guest power loss and journal replay. Controller faults and host power loss remain outside the test.

The [fault tests](crates/ghost-rewind/src/recovery.rs) kill a subprocess at specific boundaries and simulate selected disk states after a power cut. They cover partial directory writeback, a truncated pending patch and a torn committed ledger. Truncated data can require manual recovery. The tests do not reproduce a controller cache, filesystem journal or physical device failure.

The moves and ledger publication span separate transactions. Directory sync does not guarantee the survival of every displaced file or every byte on every storage device. Keep independent backups. Stop writers before checkpointing or restoring.

## Windows

Use a private local NTFS workspace with restrictive inherited ACLs. Shadow copies verify the primary file contents and read-only bit. They do not preserve all Windows metadata or restore ACLs. The scanner rejects reparse points, hard-linked regular files and alternate file streams. Direct actions reject device names, traversal, colon syntax and tilde aliases. Approved plans are read and hashed from a single opened file.

The agent pins the workspace and each parent directory while accessing files. New files use a no-replace move. Overwrites use ReplaceFileW and deletions use the opened handle. Other writers can still race path checks and replacement. Never run against an actively changing or adversarial directory. Interrupted multi-path restores can require manual recovery.

ConPTY shares one output channel. GhostOS starts the system command interpreter with AutoRun disabled and assigns it to a kill-on-close Job Object before providing input. Only the documented built-in commands are accepted. Job Objects control process lifetime and do not isolate filesystem or network access. Windows races and arbitrary shell execution stay disabled.
