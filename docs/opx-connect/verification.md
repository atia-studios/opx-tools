# OPX Connect Phase 1.3 verification report — 2026-12-01

**Disposition: Phase 1.3.2 prepared for controlled personal acceptance; not a full cross-platform release sign-off.** The server editor now prompts one field at a time, with local-only renames and verified endpoint changes. Automated SSH terminal coverage uses a local mocked child; no real SSH server was accessed for this update. No product-owner or unrelated server was contacted, and no OPX Storage project or personal SSH configuration/keys were changed.

## Phase 1.3 implementation

- A successful interactive `setup` or `add` now automatically persists a stable-UUID profile after strict host identity verification, successful existing-key SSH authentication, fixed read-only command verification and server-information retrieval. It waits for confirmation, then the dashboard appears. Save retries reuse the verified in-memory result. Duplicate host/port/username is rejected with Open existing / change details / cancel choices. Direct `test --host` never registers.
- Registry v1 profiles store custom name, endpoint, SSH-key metadata with nullable identity path, connection defaults, verification state/timestamps, informational host-key type/fingerprint, and actual retrieved server information/byte counts plus retrieval time. Secret/private-key fields are not stored. Legacy v1 profiles without optional verification/server-info properties remain readable.
- The dashboard derives onboarding vs management from the validated registry, performs no network probes, displays all profiles and cached/last-known facts, and dynamically numbers options. Server detail screens provide cached information, test, refresh, endpoint/name editing, local-only removal and native interactive SSH.
- Profile name-only edits do not reconnect; changed host/username/port are verified before commit. An unsuccessful changed-endpoint verification offers retry, edit or cancel while keeping the saved profile intact. Stable UUIDs survive rename/edit. Duplicate names require UUID selection in CLI, with candidate IDs in structured error details.
- Test and refresh update the last attempt/status while preserving last-success timestamps and last-known facts on failure. Success stores fresh actual information and times. Profile statuses mean the latest verification, not a live connection. Removal requires explicit default-No confirmation and only removes the local profile.
- Registry mutation uses `fs2` cross-process exclusive locking, reloads under lock, stages a private same-directory temp file, syncs and atomically replaces the JSON, and compares expected profiles before edit/remove/result commits. No lock is held through UI/network operations. Corrupt/unsupported registry state fails closed. Existing connect configuration and other profiles are preserved.
- Added `add`, profile `list`, `status`, `info`, `test`, `refresh`, `edit`, `remove`, and `ssh` command support, plus existing explicit `test --host` and configuration/diagnostic commands. JSON commands do not prompt, animate, color, or delay. The original strict host-key and no-forwarding/no-proxy/no-local-hook/no-multiplex policy remains in use for tests and interactive SSH. No keys/passwords are generated, selected, authorized or stored.

## Automated verification on macOS ARM64

Final source checks run:

- `cargo fmt --all -- --check` — passed.
- `cargo check --locked --workspace` — passed.
- `cargo clippy --locked --workspace --all-targets -- -D warnings` — passed.
- `cargo test --locked --workspace` — passed, **20 unit tests passed, 1 ignored; 13 integration tests passed**.
- `cargo build --locked --release -p opx-connect` — passed.
- `python3 tools/opx-connect/tests/menu.py target/release/opx-connect` — passed onboarding/dashboard, mocked SSH registration, corrupted registry, recovery/cancellation, review waits, EOF/Ctrl+C, field-specific editing, local-only rename, Enter-to-keep, failed endpoint verification rollback after a localhost refused connection, three consecutive mocked SSH sessions, one-byte-at-a-time raw PTY input, return to the same server screen, and final-server onboarding transition.
- `bash tools/opx-connect/tests/install-unix.sh target/release/opx-connect` — passed on the final release binary, including checksum rejection, preservation, failed-init recovery, unsafe-directory checks, install/uninstall behavior and configuration retention.
- Existing automated unit/integration coverage still exercises mocked SSH flows, strict trust-store behavior, unknown/changed key protection, JSON errors, malformed remote data, bounded subprocess timeout cleanup, profile persistence, concurrency, and cached facts. A concurrent-process test launches eight profile tests and confirms all updates/profiles survive without lost updates.
- Phase 1.3.2 PTY coverage exercises selecting a single edit field, renaming an unresolvable test profile without entering connection verification, explicitly retaining an address with Enter, and verifying that a locally refused endpoint change leaves the original host, port and UUID unchanged.

### Phase 1.3.2 server editing UX

The management screen's Edit action opens a dedicated field submenu. Each field prompt shows its current value and says Enter keeps it. Renaming validates and atomically replaces only the local profile metadata, preserving its UUID and other values without invoking connection verification. Address, username and port changes validate first, then run the existing strict host-identity and SSH verification path before persistence. Until verification succeeds, changes exist only in memory; cancellation or verification failure leaves the stored profile unchanged. A successful save returns to the editor submenu after an Enter review pause. Concurrent updates continue to be guarded by the existing registry lock and expected-profile comparison.

### Phase 1.3.1 interactive terminal findings

The root cause was `input.rs`'s continuously running stdin-reader thread. The SSH process already inherited stdin/stdout/stderr and already requested a PTY; the parent reader could nevertheless consume keystrokes from the same terminal while SSH ran. Prompt input is now synchronous, with a scoped stdin lock that ends before the child starts. Retry-wait cancellation uses OS readiness polling rather than a persistent reader thread. The SSH process continues to receive inherited standard streams directly, with no input forwarding or rendering loop.

Before launch, the UI now explains shell `exit`, Ctrl+D, and OpenSSH's `Enter` followed by `~.` escape. A forced PTY and explicit `-e ~` keep that escape enabled. On return, exit status is checked: status zero gets `[PASS]`; nonzero status/signal is reported as failure, then Enter returns directly to the same server screen. The parent's terminal mode is not modified; a local mocked raw-mode PTY test confirmed subsequent menu input works.

The final three-session, 62-character one-byte-at-a-time release PTY run measured direct mock child echo median/p95 **0.010/0.044 ms** and OPX-launched child **0.009/0.035 ms** (median delta **-0.001 ms**). Earlier runs varied with host scheduling, so this is not a robust benchmark. It compares identical local echo children and measures PTY scheduling plus process path only; it is not native OpenSSH, network, or production typing-latency evidence. `ssh -G` also confirmed parsed `escapechar ~`, `requesttty force`, `controlmaster false`, and `forwardagent no` options without contacting a host.

Dashboard startup-to-prompt measurements from release PTY runs with synthetic registries:

| Profiles | Measured time |
|---:|---:|
| 1 | 17.64 ms |
| 10 | 53.23 ms |
| 100 | 30.30 ms |
| 1,000 | 83.59 ms |

One PTY timing run per count; these are local engineering observations, not statistically robust benchmarks. Rendering is proportional to server count and shows all profiles; there is no artificial delay or startup network access.

## SSH integration and security status

No real SSH integration was run for this update. The host has OpenSSH tools, but no authorized disposable Linux endpoint was used; first trust, authentication, remote information, real shell behavior and native SSH network latency remain unverified. PTY child tests are mocked and are not presented as genuine remote connectivity evidence. No personal server was contacted.

Security-sensitive code continues to use the existing verified OpenSSH flow: unknown identities require explicit fingerprint confirmation; JSON never approves; changed/revoked identities stop; actual connections use a temporary strict trust store pinned to the selected key; forwarded agent/ports, proxies, local commands, user SSH config and multiplexing are disabled. SSH terminal runs with the same strict trust store, forced PTY, explicit OpenSSH escape character, and inherited terminal I/O. Removal is local-only. Server profile fingerprint fields are informational and do not override known_hosts. Registry lock/temp files use existing private path validation. Concurrent profile changes conflict instead of being silently overwritten.

## Platform coverage and remaining limitations

| Target | Evidence from this final tree |
|---|---|
| `aarch64-apple-darwin` | Native macOS ARM64 build, CLI, JSON, PTY, installer, and mocked workflows tested. |
| `x86_64-pc-windows-msvc` | `cargo check --locked --target x86_64-pc-windows-msvc --workspace` passed (cross-compilation only); no Windows runtime evidence. |
| `x86_64-unknown-linux-gnu` | Not checked or runtime tested. |
| `x86_64-apple-darwin` | Not checked or runtime tested. |
| `aarch64-unknown-linux-gnu` | Not checked or runtime tested. |
| `aarch64-pc-windows-msvc` | Not checked or runtime tested. |

Windows ACL/locking behavior, PowerShell installer and interactive SSH are not runtime verified. Do not claim full six-platform compatibility.
- SSH depends on native OpenSSH. The implementation intentionally bypasses user SSH config; custom identity paths configured only there are not loaded. Existing default identities/agent and standard OpenSSH trust are used. No automatic key setup, permanent background connection, reconnect service, transfer, storage, updates or cross-app integration is included.
- Hostname lookup uses the existing bounded resolver-worker design; a stalled OS resolver can leave its worker pending for the process lifetime. Interactive SSH naturally remains open until the user ends the session; the OpenSSH process is foregrounded and inherits the terminal. No daemon/background child is left running.

## Phase order

Development order is now Phase 1.3 persistent registration/management, Phase 1.4 SSH key management/authorization, and Phase 1.5 background connection management. Only Phase 1.3 work was added; Phases 1.4 and 1.5 remain unimplemented.
