# OPX Connect SDK 0.2.0 — release verification report

## Status

**Local stabilization and release preparation: passed. Publication readiness is conditional on owner-side GitHub Packages setup.** No npm package was published, no tag was created, and no GitHub release workflow was dispatched.

The branch was `main`, tracking `origin/main`, at base commit `39d941d532a3b99c395f641c288ccf6d260a1b30`; the worktree was clean at the start. This report records verification against that base plus the pending working-tree changes listed below. OPX Code automatically records completed changes; no manual stage or commit was made. The final IDE-generated commit ID is therefore not available while preparing this report.

## Versions, dependencies, and engine floor

- SDK crate: `opx-connect-sdk` **0.2.0**, `publish = false`.
- TypeScript package: `@atia-studios/opx-connect` **0.2.0**, configured for the private `https://npm.pkg.github.com` registry.
- Immutable Rust consumer declaration, verified against the actual remote Git repository:

  ```toml
  opx-connect-sdk = { git = "https://github.com/atia-studios/opx-tools.git", rev = "39d941d532a3b99c395f641c288ccf6d260a1b30" }
  ```

  The revision is the available repository `HEAD` when this work began; it is a full SHA, not a path, branch, or tag. Cargo fetched and compiled it. Both the example consumer and the disposable fixture consumer use this immutable Git source.
- Minimum engine source revision for v0.2 verified transfers and storage-scoped calls: `18f2443a38799e92c7e745d360572405bd602f0f` or a later compatible engine.
- The engine reports executable version `0.1.0`; do not infer v0.2 feature support from that value alone. Required capabilities are file-access API v1 plus `transfer_api_version: 2`, `storage_scope_version: 1`, and `transfer_progress: true`. The SDK checks these capabilities and returns `OPX_UNSUPPORTED_CAPABILITY` when a feature is absent.
- Compatibility/integration guide: [`opx-business-integration.md`](opx-business-integration.md). Release and owner setup: [`releasing.md`](releasing.md). Quick start and compatibility floor: [`getting-started.md`](getting-started.md).

## Verification performed

| Command/check | Result |
| --- | --- |
| `cargo fmt --check` | Passed. |
| `cargo check --workspace` | Passed. |
| `cargo test --workspace` | Passed: 49 engine unit tests, 15 foundation tests, and 2 SDK unit tests; one manual measurement test remains intentionally ignored. |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed after collapsing the nested progress-parser `if`. |
| `cargo check --manifest-path examples/sdk-rust/Cargo.toml` | Passed; Cargo fetched `opx-connect-sdk` from Git revision `39d941d532a3b99c395f641c288ccf6d260a1b30`. Repeated with `--locked` after Cargo.lock recorded that exact revision; passed. |
| `npm ci && npm run build && npm pack --dry-run --json` in `sdk/typescript` | Passed for `@atia-studios/opx-connect@0.2.0`. Dry-run package: 13 files, 11,946-byte tarball, 61,183-byte unpacked size, SHA-1 `c7bbfba103c6457f2a560406f70a3e5e2dbdd90a`, integrity `sha512-Ob8GvvgovSchSOuXehd5iEK0V0nxr+tSUwREINqoQ+L/byV0uEFglPYGDdM2ojIFAt6VLaCHMgRyEBsXRqy+Gw==`. |
| `npm ci && npm run build` in `opx-files` | Passed as a read-only consuming-app build; no consuming-app source changes were made. |
| Release executable build and `capabilities --json` | `cargo build --locked --release -p opx-connect` passed. The executable reported `opx-connect 0.1.0` and the required v1/v2 capability fields above. |
| `bash -n tools/opx-connect/tests/linux-ssh/sdk-acceptance.sh` and `git diff --check` | Passed. |
| Disposable OpenSSH SDK acceptance | Passed using the fixture only. The fixture was stopped and its containers/network removed after the run. Rust and Node integration checks passed; the Node consumer installed the locally packed TypeScript tarball, and the Rust fixture consumer used the immutable remote Git revision. |

The TypeScript package has build/prepack scripts but no standalone unit-test script. Its Node consumer integration behavior was exercised against the disposable fixture as part of the SDK acceptance run.

## Large-file fixture evidence

The disposable Rust consumer generated exactly **1,073,741,824 bytes (1 GiB)** in a reusable 1 MiB buffer, without reading the whole file into memory. Verified upload and download completed; the SDK asserted byte counts and monotonic progress that reached the exact total, and the independent source/download SHA-256 values matched:

```text
9cc5601236c455c6af19a76e64d2d95953a93b10eeb8b8b756a57090e1499b3e
```

The acceptance also rejected upload to an existing remote destination and download to an existing local destination. Separate 1 GiB-source upload and download operations were cancelled after progress began; both returned `TRANSFER_CANCELLED`, the partial local destination was absent, and remote transfer staging was checked for cleanup. The test harness removed its temporary local home and UUID-scoped remote tree.

Peak RSS was sampled while the immutable-Git Rust SDK consumer ran, using macOS `ps -axo pid=,ppid=,rss=,comm=` every 20 ms. The consumer was tracked by PID; the engine process was identified by `opx-connect` executable name. `ps` RSS is reported in KiB:

- Rust SDK consumer: **12,848 KiB** sampled peak.
- `opx-connect` engine process: **4,592 KiB** sampled peak.

These are sampled per-process RSS values, not an OS high-water mark or combined process-tree total; short peaks between 20 ms samples may be missed, and SSH/SFTP child-process RSS is not included in the engine number.

## Known limits and owner actions

- GitHub Packages authentication, package linkage/permissions, consumer access, and publication cannot be confirmed from this checkout. The package was only packed and installed locally; publication is intentionally not required here.
- Before an approved release, the owner must confirm the `atia-studios` package scope; enable Actions `GITHUB_TOKEN` package writes; link `@atia-studios/opx-connect` to this repository and grant its workflow write access; keep the package private unless deliberately changed; grant intended consumer repositories/users package access; and configure an immutable/restricted `sdk-v*` tag ruleset. Full details are in [`releasing.md`](releasing.md).
- For a consumer, configure npm scope and authenticate without putting credentials in the project or source control:

  ```sh
  npm config set @atia-studios:registry https://npm.pkg.github.com
  npm login --scope=@atia-studios --auth-type=legacy --registry=https://npm.pkg.github.com
  npm install @atia-studios/opx-connect@0.2.0
  ```

  Use an owner-approved GitHub credential with `read:packages`, package access, and required organization SSO authorization.
- No tag or publish action is authorized by this verification. Once reviewed and approved, the expected package tag is `sdk-v0.2.0`; update consumer Rust SHA pins only to a reviewed full commit that is available remotely.
- The Tauri adapter still does not implement transfer-v2 or application-storage operations; consuming native backends must add narrow commands. Transfer cancellation is cooperative, not resumable; abrupt failures can leave an operation-owned remote stage. See the API/security guides for other threat-model boundaries.

## Pending working-tree changes at report time

Relative to base commit `39d941d532a3b99c395f641c288ccf6d260a1b30`, the pending changes are limited to SDK Rust warning cleanup, the isolated SSH acceptance/docs, the immutable independent consumer pin/lock, the compatibility/release docs, and this report. The full changed-file list and diff stat are available from `git status --short` and `git diff --stat` before OPX Code's automatic completion commit. No consumer-app files were modified.
