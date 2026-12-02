# OPX tools

Public-tool workspace, prepared locally for owner review. Its first tool, **OPX Connect 0.1.0**, provides installation/configuration, diagnostics, a server dashboard and manager controls, guided native OpenSSH access, persistent Unix manager connections, a CLI SFTP file API, and persistent folder synchronization profiles. Interactive terminals always use independent direct SSH; SFTP operations likewise use a strictly verified independent OpenSSH session and do not reuse managed control masters. Folder synchronization runs within the existing manager and preserves conflicts and deletions. These capabilities are prepared for focused personal use and are not publicly released. The macOS current-user LaunchAgent integration remains preference-controlled; Windows manager support and Windows/Linux-client startup remain deferred. It does not integrate with OPX Storage. [Architecture and phase boundaries](docs/opx-connect/architecture.md).

## Try it

[Install a verified local binary, uninstall, or follow the exact MacBook acceptance checklist](docs/opx-connect/installation.md). There is no public remote installation URL. End users will not need Cargo. From source, at the workspace root:

```sh
cargo build --locked --release
cargo test --locked --workspace
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Unix installer integration tests: `bash tools/opx-connect/tests/install-unix.sh target/release/opx-connect`. Windows: `./tools/opx-connect/tests/install-windows.ps1 -Binary target/release/opx-connect.exe` (temporary profile; no user PATH write).

Run `opx-connect` for registry-derived onboarding/dashboard. Setup can discover or generate SSH keys, authorize only the selected public key with explicit consent, or guide manual provider-console authorization. `opx-connect keys list` inspects public identities and agent listings; `opx-connect test --host HOST --username USER --port 22` remains a direct, non-registering test. Configuration: `~/.opx/config` or `%USERPROFILE%\.opx\config`. Uninstall with `bash installers/uninstall.sh` or `./installers/uninstall.ps1`; profile removal does not delete SSH keys or revoke remote access. [JSON/exit contract](docs/opx-connect/cli-contract.md) · [SFTP file-access API and personal test](docs/opx-connect/file-access-interface.md) · [Folder synchronization](docs/opx-connect/synchronization.md) · [File schemas and permissions](docs/opx-connect/configuration.md).

[Implementation report, measured performance and verification evidence](docs/opx-connect/verification.md)

## Platform evidence, not a blanket compatibility claim

| Intended native targets | Local verification |
|---|---|
| macOS ARM64 / Intel x64 | ARM64 built, executed and installed in an isolated home on macOS 26.5.2; Intel not tested |
| Linux GNU x64 / ARM64 | ARM64 release built and application exercised in a disposable native Linux container against the localhost OpenSSH fixture; no Linux workstation/distribution installation tested. x64 not tested |
| Windows MSVC x64 / ARM64 | x64 `cargo check` cross-target only (not linked); neither architecture executed or installed |

The native build matrix requests macOS 15 ARM/Intel, Ubuntu 22.04 x64/ARM64 and Windows x64/ARM64 runners; it is not evidence of a successful CI run. Linux release baseline: target matching CPU, GNU/Linux with glibc 2.35 or newer and system runtime libraries (including libgcc); not tied to Ubuntu's package manager. Treat this as the build-image baseline, not a measured oldest supported glibc. Musl-only/Alpine systems need a different binary. Inspect the resulting ELF requirements before distribution. Native OpenSSH client, keyscan and keygen tools are required for connection verification; `ssh-add` and `ssh-copy-id` are optional. No WSL, Docker, root or administrator requirement. Personal evaluation on each actual OS remains distinct from CI.

## Layout and privacy

`tools/opx-connect` contains the Rust CLI and isolated tests; `tools/opx-connect/tests/linux-ssh` contains an optional Docker-only, localhost-bound Ubuntu/OpenSSH integration fixture; `installers` contains per-user setup and removal scripts; `docs/opx-connect` contains contracts and acceptance instructions; `.github/workflows` verifies and packages without publishing. Docker is not an OPX runtime dependency. No accounts, telemetry, backend calls or public network listeners. Managed SSH connection attempts occur only for a manual request or an explicitly auto-enabled profile. Dashboard statuses are fresh snapshots; the manager can be started/stopped and paused/resumed from the UI. Its recent 100 sanitized events are kept in memory only until manager exit. The local registry stores server details and public identity references, never private keys, passwords or passphrases. [Security and release trust](SECURITY.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE).
