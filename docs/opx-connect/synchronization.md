# OPX Connect folder synchronization v1

OPX Connect can maintain a local directory and a directory on a registered SSH server using the existing native OpenSSH SFTP transport. The remote server needs standard OpenSSH with SFTP enabled; no OPX agent or remote command API is used. Synchronization is currently supported by the Unix background manager (the initial operational target is macOS to Linux).

## Configure a profile

The interactive dashboard provides **Server → Synchronization → Add synchronization**. Enter a name, an existing local directory, an existing remote directory and a direction. OPX expands `~/` in the local path, stores its canonical absolute path, resolves the remote path with SFTP, checks selected identity and saved host trust, and rejects overlapping synchronization roots. The setup probes write access only where the direction needs it. It does not create missing roots; create them explicitly first.

Review the initial plan before authorizing it. The plan reports the file counts, estimated transfer bytes, same-content paths, paths to create, conflicts, case collisions and missing paths. `sync initialize` checks that the reviewed plan has not changed. It performs no deletion. Different same-name files are conflicts and neither version is replaced. To approve and enable automatic synchronization, use the interactive prompt or:

```sh
opx-connect sync add SERVER_ID --name "My Documents" \
  --local "$HOME/Documents/OPX Cloud" \
  --remote "/home/user/documents" \
  --direction bidirectional --json
opx-connect sync list SERVER_ID --json
opx-connect sync plan SYNC_ID --json
opx-connect sync initialize SYNC_ID --confirm --enable --json
```

Supported directions are `bidirectional`, `local_to_remote` and `remote_to_local`. `sync add` always saves the profile disabled and uninitialized. `--confirm` is required to initialize after reviewing a plan. Without `--enable`, the initialized profile remains available for explicit `sync run` operations but does not run automatically.

## Background operation and controls

Automatic work runs within the existing OPX Connect manager, not a second daemon. The profile must be initialized, enabled and unpaused; the manager must be running, globally unpaused, and the associated server's managed connection must be `connected`. Direct SFTP operations use the registered server's selected identity and saved host trust; file contents are not routed through manager IPC. A manual server disconnect suspends its automatic synchronization. Global manager pause also pauses sync network work. `sync run` refuses to bypass global or profile pause. Resume triggers reconciliation.

The manager checks enabled profiles on a one-second scheduler tick. Full reconciliation is periodic (30 seconds by default); there are no native filesystem notifications. A profile may have one active pass at a time. Multiple profiles are supported, but passes currently run sequentially in the sync worker. Authentication and changed-host-key failures block repeat attempts until corrected; ordinary network errors use bounded backoff. Closing the dashboard or CLI does not stop the manager. On macOS, the existing current-user LaunchAgent starts the manager only when the saved automatic-start preference is enabled.

Useful commands:

```sh
opx-connect sync list --json
opx-connect sync status SYNC_ID --json
opx-connect sync plan SYNC_ID --json
opx-connect sync run SYNC_ID --json
opx-connect sync pause SYNC_ID --json
opx-connect sync resume SYNC_ID --json
opx-connect sync remove SYNC_ID --confirm --json
```

Removing a profile preserves local and remote files. It retains its local state file; no files are automatically deleted.

## Change and conflict behavior

Local and remote directory trees are scanned with a 100,000-entry bound. Regular files use SHA-256 fingerprints; unchanged metadata can reuse a baseline fingerprint for up to five minutes, after which a deep content verification is performed. Thus changes that preserve size and timestamp are detected during deep verification, not necessarily in the immediately following poll. Files actively changing during a scan or transfer are retried on a later pass rather than marked synchronized.

New files and directories flow only in the configured direction. One-sided edits flow from the changed source when the other side still matches its baseline. If both changed, if both pre-existing files differ at initialization, or if file/directory types conflict, OPX records a conflict and preserves both sides. Conflicts remain unresolved until a user edits/resolves the copies; OPX does not create repeated conflict copies and never chooses a version based on timestamps. Case-folding or Unicode-normalization collisions are blocked rather than overwritten.

Deletion propagation is disabled. If a previously tracked path disappears on either side, the opposite copy is retained and the missing path is reported in `sync status`; a directory deletion likewise does not delete the surviving tree. Renames are observed as a new path plus a missing old path. There is no automatic restoration or deletion.

Only ordinary directories and regular files are synchronized. Symbolic links and special files are skipped and never followed. Remote names must be UTF-8. Local and remote names beginning `.opx-sync-` are reserved for operation staging and are excluded from synchronization; do not use that prefix for user files.

## Transfers and interruption

Uploads are written to a unique, exclusive remote staging file in the destination directory, streamed in bounded chunks, checked against the source hash and byte count, fsynced, then renamed. Creating a new destination uses a no-clobber SFTP rename. Replacing an existing file requires the server's `fsync@openssh.com` and `posix-rename@openssh.com` extensions. If either safe primitive is missing or finalization fails, the old destination is not intentionally truncated and the profile reports an error. SFTP does not offer atomic compare-and-swap: a separate external writer can still race the final destination revalidation/rename.

Downloads stream into a unique local `.opx-sync-` temporary file in the destination directory, verify bytes and source fingerprint, then atomically replace an unchanged existing regular file or use no-clobber finalization for a new file. Symbolic-link destinations are rejected. Synchronization baselines update only after a successful pass and matching post-transfer scan. Interrupted remote uploads can leave a partial `.opx-sync-` staging file; scans ignore this reserved prefix, so it is not mistaken for user data or transferred. It may require manual cleanup. No interrupted upload is automatically replayed as success.

Manager shutdown signals cancellation to the worker and SFTP response waits poll that signal; the manager waits no more than two seconds for the sync worker before continuing shutdown. Active staged transfers stop before finalization where cancellation is observed. A transfer already atomically finalized immediately before cancellation may be recognized as complete by the next full scan.

## State and limitations

Profile definitions are stored atomically in `~/.opx/config/sync-profiles.json`; per-profile baselines and conflict/missing-path state are stored under `~/.opx/sync/<profile-uuid>/state.json`. Local root paths under or overlapping `.ssh` and OPX data are rejected. Remote roots containing `.ssh`/`.opx` path components and overlapping roots on the same server are rejected. No private-key content or password is copied into sync state.

Current limitations: polling rather than filesystem events; 30-second default detection; sequential profiles; no configurable GUI; no deletion propagation, automatic conflict resolution, recursive symlink support or special files; UTF-8 filenames only; reserved staging filename prefix; no guaranteed snapshot consistency for live databases; no atomic compare-and-swap against external concurrent writers; stale operation staging files may need manual cleanup. Profile pause prevents new passes but does not abort an already running pass; its remaining operations may finish before the next pass is suppressed. File transfers within a pass still use staging and safe finalization.

## Disposable Linux verification

With Docker Desktop running, run from the workspace root:

```sh
cargo build --locked --release -p opx-connect
OPX_CONNECT_BIN="$PWD/target/release/opx-connect" \
  bash tools/opx-connect/tests/linux-ssh/sync-acceptance.sh
```

The script checks the fixture host fingerprint through Docker, creates a unique temporary OPX home/key and UUID-scoped remote directories, and removes only its own fixture user key and test data on exit. It tests bidirectional nested/text/binary transfers, both one-way modes, initial and simultaneous conflicts, non-propagated deletion, interrupted replacement, manager-worker shutdown during replacement, persistent state, and automatic background operation after foreground CLI commands exit. It never uses personal profiles or keys.
