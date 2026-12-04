# CLI contract v1

Commands: `--help`, `--version`, `init`, `status`, `list`, `doctor`, `setup`, `add`, `info`, `test`, `refresh`, `edit`, `remove`, `ssh`, `files list|stat|read|upload|download|mkdir`, `daemon run|start|stop|restart|status|enable|disable`, `connect`, `disconnect`, `reconnect`, `pause`, `resume`, `capabilities --json`, `config path`, and `config show`. `connect`, `disconnect`, and `reconnect` accept `--json` for the standard version-1 response envelope. `files` invokes an independent native OpenSSH SFTP subsystem; managed reuse and fallback are not used. The manager control commands currently require the Unix manager prototype; OS startup enable/disable returns `STARTUP_INTEGRATION_UNAVAILABLE`. No arguments opens a blocking line-oriented menu on a terminal. It reads the actual registry: empty means Setup/Exit onboarding; registered profiles mean the dashboard. Corrupt or unreadable state is a configuration error, never an empty-registry signal. Non-TTY no-argument invocation prints usage. EOF exits cleanly; Ctrl+C uses the OS interrupt action; no terminal mode is changed.

## Registration and management

`setup` and `add` use the same guided flow. After successful host-key verification, public-key authentication, remote command execution and information retrieval, setup automatically saves the new profile to `~/.opx/config/servers.json` using the platform-aware OPX root. Save success is reported only after the atomic registry update succeeds. If local persistence fails, setup offers retry-save or cancel without repeating network verification. A duplicate normalized host/port/username is not added; the user can open the existing profile, edit the endpoint or cancel.

The registry v1 profile contains a stable UUID, custom name, host, port, username, SSH-key authentication metadata (identity path is nullable), connection defaults, current verification state/timestamps, informational host-key type/fingerprint, and last-retrieved server information in actual bytes. Passwords, passphrases and private key contents are never stored. Existing v1 profiles lacking optional verification/server-info properties remain valid. Writes are serialized by a cross-process lock and use a synced private temporary file plus atomic replacement. Updates preserve unrelated profiles and compare the loaded profile before edit/removal/test results are committed.

The dashboard takes one fresh bounded manager IPC snapshot per render and reads locally cached data; it performs no remote probes. It distinguishes manager `Running`, `Stopped`, and `Unavailable`; stopped/unavailable profiles are not claimed connected. A dashboard refresh is an explicit snapshot, not a timer. Cached verification history is not live state; cached hardware facts are labeled cached. Dynamic numbered navigation preserves direct server selection and adds manager controls, refresh, diagnostics and settings. Per-server operations include `Open SSH terminal`, `Connect`/`Disconnect` according to the manager state, `Test connection`, `Refresh server information`, `Connection settings`, `Edit server details`, SSH access management, removal and back. Test, refresh, and SSH first request reuse for the exact registered profile from the Unix manager; if no eligible managed connection exists, their existing strict direct path remains available. An attachment failure after reuse discovery fails closed and is not silently replayed as direct SSH. `test SERVER_ID --fresh` always establishes a new direct authenticated transport. Machine responses report `connection_mode` (`managed_reuse` or `direct`) and whether fresh authentication actually occurred. Identity replacement, authorization verification and endpoint changes continue to require independent authentication. Editing opens a field submenu; only the selected field is prompted, and Enter explicitly retains its current value. Renaming is a local atomic metadata update with no connection attempt. Changed endpoint fields are validated and verified before commit; failure leaves the stored profile unchanged and offers retry, field edit, or cancel. Successful saves return to the edit submenu after a review pause. OpenSSH owns the interactive terminal directly; the manager does not relay keystrokes. The screen distinguishes a managed terminal from a fresh direct terminal and explains `exit`, Ctrl+D, and the tested multiplexed `Enter`, then `~.` escape behavior. Session-channel limits are imposed by the remote SSH server; the manager's fixed readiness session consumes one channel. Removal affects only the local registry and defaults to No. Renames retain UUIDs; endpoint edits require successful verification first. A cancelled or failed new-server flow does not change existing profiles.

The corresponding standalone commands are:

```text
opx-connect add
opx-connect list [--json]
opx-connect status [--json]
opx-connect info SERVER_ID [--json]
opx-connect test SERVER_ID [--json]
opx-connect refresh SERVER_ID [--json]
opx-connect edit SERVER_ID
opx-connect remove SERVER_ID
opx-connect ssh SERVER_ID
```

Selection accepts a UUID or exact server name. Duplicate names return `SERVER_AMBIGUOUS` with candidate UUIDs in JSON details. The legacy direct endpoint test remains available and never registers a profile:

```text
opx-connect test --host HOST [--username USER] [--port PORT] [--json] [--no-animation]
```

`setup`/`add` are interactive. `edit`, `remove` and `ssh` require a terminal. Direct endpoint tests do not create profiles. Profile `test`/`refresh` updates verification state and server facts only after the operation succeeds; failures update the latest state/timestamp but preserve last-successful facts. JSON profile tests/refreshes update the registry but never prompt or approve unknown keys.

## JSON response behavior

`status`, `list`, `info`, `test`, `refresh`, `doctor`, `config show`, and all `files` operations support `--json` (except raw `files read`, which streams bytes unless `--json` is supplied). JSON writes exactly one UTF-8 response envelope plus newline to stdout; it emits no ANSI, prompts, progress animation or presentation delay. On successful profile `test`/`refresh`, data includes the stable profile ID, verification result, server information and `persisted:true`; direct `test --host` reports `persisted:false`. Unknown-host intervention returns `HOST_KEY_UNTRUSTED` without modifying trust. Errors are `{code,message}` with optional structured `details`; stderr is outside the JSON protocol.

| Command | Data |
|---|---|
| `status` | Version, initialization readiness, registered count and a fresh manager IPC snapshot when available; otherwise reports `state: stopped`. |
| `list` | Registered profile array; an empty array is valid. |
| `info ID` | The selected locally stored profile, including last-known facts. No connection is attempted. |
| `test ID` / `refresh ID` | Verification result and actual server information; profile status/timestamps are persisted safely. |
| `test --host` | Direct verification result and nullable server-information values in bytes; no profile persistence. |
| `config show` | Application configuration, not a raw file dump. |
| `doctor` | Local prerequisite report only; no server connection. |

## Phase 1.5 manager prototype commands

```sh
opx-connect daemon run                 # foreground, no stdin; for direct supervision
opx-connect daemon start|stop|restart [--json]
opx-connect daemon status [--json]
opx-connect daemon install|uninstall    # reconcile/remove current-user startup integration
opx-connect daemon enable|disable       # macOS: set saved auto-start preference and LaunchAgent
opx-connect connect SERVER_ID [--json]
opx-connect disconnect SERVER_ID [--json]
opx-connect reconnect SERVER_ID [--json]
opx-connect pause|resume
opx-connect capabilities --json
```

`connect` and `reconnect` wait up to the SSH readiness bound and return the observed runtime state, not merely IPC acceptance. `daemon start` launches the Unix manager in the background. On macOS the installer reconciles the current-user LaunchAgent with the saved startup preference; `daemon install` does not override that preference, while enable/disable change it. The version-1 internal IPC request is one JSON object terminated by newline and bounded to 64 KiB. It supports status, connect/disconnect/reconnect, profile-signature-bound reuse discovery, pause/resume, registry reload, capabilities and shutdown. Unix socket access is limited by a private user-owned 0700 directory and 0600 socket. Windows IPC is unavailable. Registered profile `test` and `refresh` can reuse an authenticated manager-owned OpenSSH control master; interactive `ssh` always uses an independent direct SSH session with inherited terminal streams. The manager's response binds reuse discovery to the stable profile UUID, full current security signature, random control epoch, connection generation and an OPX-owned socket path. The client independently reconstructs and validates that path and its socket metadata. OpenSSH reuse pins the managed trust file and selected identity, disables user configuration and forwarding, and sets a local-failing ProxyCommand so a missing master cannot become direct network SSH. An attachment loss returns an error without automatically replaying the operation. `test --fresh` bypasses reuse and reports direct fresh authentication. Manager availability does not become mandatory for ordinary direct SSH when no reusable connection exists.

Machine-readable `daemon status --json` is one standard v1 envelope containing live manager/runtime state; `capabilities --json` reports compiled backend availability, not native test certification. Authentication/security errors stop retrying and must be resolved by the user. The manager never performs unknown-host approval. macOS reports current-user startup integration as available; other platforms report it unavailable.

## Exit codes

Existing Phase 1.1 exit meanings 0–7 are preserved. Existing Phase 1.2 connection meanings 8–23 remain as documented below. New registry/selection/interactive-SSH failures use new codes.

| Exit | Error code(s) | Meaning |
|---:|---|---|
| 0–7 | Existing Phase 1.1 meanings | Success, general, arguments, config, prerequisite, reserved, unsafe path, installer |
| 8 | `INVALID_SERVER_DETAILS` | Name, host, username or port rejected |
| 9 | `HOST_RESOLUTION_FAILED` | Hostname resolution did not complete successfully within the bound |
| 10 | `CONNECTION_TIMEOUT` | TCP or SSH handshake timed out |
| 11 | `CONNECTION_REFUSED` | Remote port refused TCP |
| 12 | `NETWORK_UNREACHABLE` | Network/host route unavailable |
| 13 | `UNKNOWN_CONNECTION_ERROR` | Unclassified local/network failure |
| 14 | `SSH_NOT_AVAILABLE` | Required OpenSSH executable missing |
| 15 | `SSH_OPERATION_TIMEOUT` | Bounded OpenSSH operation timed out and was terminated |
| 16 | `SSH_PROTOCOL_ERROR` | Reachable service did not provide a valid SSH host key/protocol |
| 17 | `HOST_KEY_UNTRUSTED` | User intervention is required; JSON cannot approve |
| 18 | `HOST_KEY_CHANGED` | Current host key differs from trusted key or is revoked |
| 19 | `AUTHENTICATION_FAILED` | Public-key authentication was rejected |
| 20 | `AUTHENTICATION_TIMEOUT` | SSH authentication exceeded its bound |
| 21 | `REMOTE_INFO_FAILED` | Read-only information retrieval failed or was malformed |
| 22 | `REMOTE_COMMAND_FAILED` | Fixed remote verification command failed |
| 23 | `OPERATION_CANCELLED` | The user cancelled an operation |
| 24 | `REGISTRY_CONFLICT` | Duplicate profile, or profile changed during an operation |
| 25 | `SERVER_NOT_FOUND` | No matching UUID or exact server name |
| 26 | `SERVER_AMBIGUOUS` | Multiple profiles have the exact requested name |
| 27 | `SSH_SESSION_FAILED`, `CONNECTION_REUSE_UNAVAILABLE`, `MANAGER_NOT_RUNNING`, `MANAGER_ALREADY_RUNNING`, `CONNECTION_PAUSED`, and manager/IPC lifecycle codes | SSH attachment failed, manager state prevents the operation, or the requested reuse generation is unavailable; structured `code` and `message` identify the specific case |

Configuration/registry lock, read, or persistence failures use the existing config error family (exit 3); unsafe ownership, permissions, symlinks/reparse points use exit 6. SSH key commands include `keys list [--json]`, `keys info FINGERPRINT [--json]`, `keys public FINGERPRINT`, `keys generate`, and `keys add-reference`. Authentication assistance is available interactively during setup and from server access management; `auth status SERVER_ID [--json]` and `auth test SERVER_ID [--json]` are noninteractive. Key generation, identity import, and password authorization require a terminal. JSON key/auth output contains public metadata and structured errors only, never private key data or passphrases. Identity list discovery is performed only when requested. Explicit identity references are local file/fingerprint references, not copied private keys. See [architecture](architecture.md), [installation](installation.md), and [verification](verification.md).
