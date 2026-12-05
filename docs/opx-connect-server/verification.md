# OPX Connect Server 2.0.1 operational verification

**Verification date:** 2026-12-05  
**Scope:** final Linux ARM64 release binaries, disposable Ubuntu 24.04/OpenSSH fixtures, the Rust and TypeScript SDK acceptance tests, transfer memory sampling, and controlled-install preparation. No software was installed on a personal server.

## Release build

The final Linux client and server binaries were built from the current locked workspace source in the existing ARM64 Linux Rust container:

```sh
docker run --rm --platform linux/arm64 \
  -v "$PWD:/work" \
  -v "$HOME/.cargo/registry:/usr/local/cargo/registry" \
  -w /work rust:1.100-bookworm \
  cargo build --locked --release --target-dir target/linux-acceptance \
  -p opx-connect -p opx-connect-server
```

The build succeeded. It produced Linux AArch64 GNU executables at:

- `target/linux-acceptance/release/opx-connect`
- `target/linux-acceptance/release/opx-connect-server`

The matching native macOS client used for the live SSH and SDK tests was built with:

```sh
cargo build --locked --release -p opx-connect
```

Result: `target/release/opx-connect` (macOS ARM64). The Linux build emitted an existing unused-function warning for `set_manager_auto_start`; it did not fail the release build.

## Live OpenSSH acceptance

The final Linux server executable was installed into the disposable Ubuntu SSH fixture. The daemon ran as UID `opx-connect-server` (999); the SSH subsystem bridge ran under the authenticated SSH user's UID. The daemon used its existing private SQLite state directory and Unix socket, and the two registered test volumes were `/srv/opx-managed/primary` and `/srv/opx-managed/bulk`.

Using the native OPX Connect release client and a fresh isolated test profile, the complete application-to-server path succeeded: OPX Connect client → native OpenSSH → `opx-managed-storage-v1` subsystem → Unix socket → daemon → registered volume. Verified operations included:

- Capability discovery reported protocol v1 and authorized classes `bulk`, `default`, and `fast`.
- UID 1001 opened the explicitly granted `com.opx.final.acceptance` namespace. A separate SSH user/UID 1002, despite socket-group access, was denied when requesting that same app namespace. The protocol carries no caller-supplied UID; the daemon authorizes using kernel peer credentials. An ordinary SSH server returned `OPX_MANAGED_STORAGE_UNSUPPORTED`.
- The client uploaded a 2 MiB binary object, listed and stated it, downloaded it, and matched SHA-256 `5c028d4c78a8ec59c86e57ef5310349789ce73132168e8ad8a8eaf75acb39be1`.
- Default-class placement added a physical file only under the primary volume; a `bulk`-class large transfer was allocated to the bulk volume. Volume registrations, priorities, and actual capacity remained intact.
- Explicit deletion removed the selected object's metadata and its exact newly created physical file; a post-delete `stat` returned `OPX_STORAGE_OBJECT_NOT_FOUND` and pre-existing volume files were unchanged.
- After a graceful daemon restart, the existing object remained stat-able and downloadable with the same checksum.
- Ordinary direct SFTP listing succeeded both on the managed-storage server and on a standard SSH server without the service. Both SDK acceptance runs also reopened and used the existing root-bound application-storage binding.

An interrupted-upload check killed the active local SSH process during a 512 MiB upload. With the fixture's inactivity timeout set to 2 seconds for this test, the incomplete object never appeared in list/stat, the reservation and active-transfer count returned to zero, and the known staging file was removed. A separate forced daemon crash during a partial transfer was recovered on restart with no visible partial object or reservation. The default inactivity timeout is 300 seconds, so a silent/disconnected session may hold its worker and reservation until that configured inactivity period elapses; it is bounded, not immediate. The fixture's configured value was restored to 300 seconds after the check.

## SDK acceptance

The actual Rust SDK test was run against the registered fixture profile and release client:

```sh
RUSTUP_HOME="$HOME/.rustup" CARGO_HOME="$HOME/.cargo" \
HOME="$PWD/target/linux-acceptance/final-managed-home" \
OPX_ACCEPTANCE_CLIENT="$PWD/target/release/opx-connect" \
OPX_ACCEPTANCE_SERVER_ID=11b878fa-a0b4-421f-a00d-35140a325951 \
OPX_ACCEPTANCE_NO_MANAGED_SERVER_ID=d171a787-7c86-497c-8f38-bd802a50eac9 \
OPX_ACCEPTANCE_SOURCE="$PWD/target/linux-acceptance/local/final-binary.bin" \
OPX_ACCEPTANCE_APP_ID=com.opx.final.acceptance \
cargo test --locked -p opx-connect-sdk --test managed_storage_acceptance -- --nocapture
```

Result: passed capabilities/open, upload, list/stat, download checksum, explicit delete, structured authorization denial, legacy root-bound binding behavior, and unsupported-service handling.

The TypeScript package build and live SDK acceptance were run with:

```sh
npm --prefix sdk/typescript run build
HOME="$PWD/target/linux-acceptance/final-managed-home" \
OPX_ACCEPTANCE_CLIENT="$PWD/target/release/opx-connect" \
OPX_ACCEPTANCE_SERVER_ID=11b878fa-a0b4-421f-a00d-35140a325951 \
OPX_ACCEPTANCE_NO_MANAGED_SERVER_ID=d171a787-7c86-497c-8f38-bd802a50eac9 \
OPX_ACCEPTANCE_SOURCE="$PWD/target/linux-acceptance/local/final-binary.bin" \
OPX_ACCEPTANCE_APP_ID=com.opx.final.acceptance \
node sdk/typescript/test/managed-storage-acceptance.mjs
```

Result: build and live acceptance passed, including integrity verification, structured authorization/unsupported-service errors, deletion, and preservation of the direct-SFTP storage binding.

## Streaming and memory observations

Two binary objects (256 MiB and 512 MiB) were uploaded and downloaded through the complete SSH subsystem path. Their SHA-256 checksums matched after download:

- 256 MiB: `fe4c083d69f7939c82513804a99f7060428efb211b06cf2587d2d9ddfae2267f`
- 512 MiB: `cc7d4c8f4dccf78e99f07907b406d771799a4870569155ff628422c6fac5d09e`

Sampled peak RSS (approximate; OS tools and sampling cadence affect peaks):

| Component | 256 MiB transfer | 512 MiB transfer |
| --- | ---: | ---: |
| OPX Connect CLI | about 4 MiB | about 4 MiB |
| OpenSSH client, upload | about 5 MiB | about 11 MiB |
| OpenSSH client, download | about 174 MiB | about 176 MiB |
| Server daemon | about 4.5–4.7 MiB | about 4.5–4.7 MiB |
| SSH bridge | about 2.5 MiB | about 2.5 MiB |
| OpenSSH server session | about 7–9 MiB | about 7–9 MiB |

A `vmmap -summary` sample during a successful 512 MiB download reported a 154 MiB physical footprint for the macOS OpenSSH client; 136 MiB was classified as `Malloc Large (empty)` while the live large allocation was about 3.6 MiB and mapped-file residency was 80 KiB. The OpenSSH client RSS was therefore substantially higher than OPX's or the Linux server's, but it was similar for 256 MiB and 512 MiB rather than scaling with total object size. The component streams the data; this macOS OpenSSH/allocator high-water footprint is notable and should be monitored on other OS versions, but these measurements do not indicate whole-file buffering by the OPX CLI, bridge, or daemon.

## Regression and cleanup status

The workspace formatting, locked compilation, strict Clippy, workspace tests, Tauri compilation, and existing SSH/SFTP fixture suites had passed in the preceding verification run against unchanged implementation source. In this final run the managed Rust and TypeScript acceptance suites, the final Linux release build, direct SFTP on both server types, the daemon restart, and interrupted-transfer checks passed. A final `git diff --check` passed after the documentation updates.

The two disposable SSH containers were stopped after verification. Existing fixture homes, prior SSH identities, and pre-existing managed objects were preserved. The newly created isolated test home, temporary test binaries, and test-only second SSH account/key were removed or reverted. The managed fixture retains the empty `com.opx.final.acceptance` test grant for repeatability; no objects remain in that namespace. No unrelated Docker volumes/images, personal SSH identities, personal server data, or published artifacts were removed.

## Installation status and limitations

The Ubuntu installation procedure and rollback commands are in [README.md](README.md). A dedicated, guarded `/srv/opx-connect-storage-test` smoke-test procedure is included there; it explicitly warns that a normal directory on the root filesystem is not a separate volume and cannot test mount-loss protection.

This is suitable for a controlled personal installation on a dedicated test directory, followed by actual application use. It is not a claim of general production readiness: there is no replication, HA, resumable upload, safe replacement/versioning, or per-application isolation when multiple apps share one SSH UID. Use separate SSH principals when server-enforced app isolation is required, and retain backups of both SQLite metadata and managed volume contents.
