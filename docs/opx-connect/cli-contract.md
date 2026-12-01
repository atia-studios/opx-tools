# CLI contract v1

Commands: `--help`, `--version`, `init`, `status`, `list`, `doctor`, `setup`, `add`, `info`, `test`, `refresh`, `edit`, `remove`, `ssh`, `daemon run|start|stop|restart|status|enable|disable`, `connect`, `disconnect`, `reconnect`, `pause`, `resume`, `capabilities --json`, `config path`, and `config show`. The manager control commands currently require the Unix manager prototype; OS startup enable/disable returns `STARTUP_INTEGRATION_UNAVAILABLE`. No arguments opens a blocking line-oriented menu on a terminal. It reads the actual registry: empty means Setup/Exit onboarding; registered profiles mean the dashboard. Corrupt or unreadable state is a configuration error, never an empty-registry signal. Non-TTY no-argument invocation prints usage. EOF exits cleanly; Ctrl+C uses the OS interrupt action; no terminal mode is changed.

## Registration and management

`setup` and `add` use the same guided flow. After successful host-key verification, public-key authentication, remote command execution and information retrieval, setup automatically saves the new profile to `~/.opx/config/servers.json` using the platform-aware OPX root. Save success is reported only after the atomic registry update succeeds. If local persistence fails, setup offers retry-save or cancel without repeating network verification. A duplicate normalized host/port/username is not added; the user can open the existing profile, edit the endpoint or cancel.

The registry v1 profile contains a stable UUID, custom name, host, port, username, SSH-key authentication metadata (identity path is nullable), connection defaults, current verification state/timestamps, informational host-key type/fingerprint, and last-retrieved server information in actual bytes. Passwords, passphrases and private key contents are never stored. Existing v1 profiles lacking optional verification/server-info properties remain valid. Writes are serialized by a cross-process lock and use a synced private temporary file plus atomic replacement. Updates preserve unrelated profiles and compare the loaded profile before edit/removal/test results are committed.

The dashboard reads only local data and performs no network probes. Each server number opens its management screen. Status reflects the most recent verification—not a live or persistent connection—and cached hardware facts are labeled last-known. Per-server operations are `Open SSH terminal`, `Test connection`, `Refresh server information`, `Edit server details`, `Remove server`, and back. Editing opens a field submenu; only the selected field is prompted, and Enter explicitly retains its current value. Renaming is a local atomic metadata update with no connection attempt. Changed endpoint fields are validated and verified before commit; failure leaves the stored profile unchanged and offers retry, field edit, or cancel. Successful saves return to the edit submenu after a review pause. SSH uses native OpenSSH with the existing exact-key trust store, strict host checking, no forwarding/proxy/local hooks/config/multiplex reuse, and an inherited interactive terminal. Input is read synchronously at OPX prompts; no background reader competes with SSH. The screen explains `exit`, Ctrl+D, and OpenSSH's `Enter`, then `~.` emergency disconnect. OpenSSH owns the terminal until exit; successful sessions return to the selected server screen after an Enter review pause, while nonzero termination is reported as a failure. Removal affects only the local registry and defaults to No. Renames retain UUIDs; endpoint edits require successful verification first. A cancelled or failed new-server flow does not change existing profiles.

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

`status`, `list`, `info`, `test`, `refresh`, `doctor`, and `config show` support `--json`. JSON writes exactly one UTF-8 response envelope plus newline to stdout; it emits no ANSI, prompts, progress animation or presentation delay. On successful profile `test`/`refresh`, data includes the stable profile ID, verification result, server information and `persisted:true`; direct `test --host` reports `persisted:false`. Unknown-host intervention returns `HOST_KEY_UNTRUSTED` without modifying trust. Errors are `{code,message}` with optional structured `details`; stderr is outside the JSON protocol.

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
opx-connect daemon enable|disable       # currently reports startup integration unavailable
opx-connect connect SERVER_ID
opx-connect disconnect SERVER_ID
opx-connect reconnect SERVER_ID
opx-connect pause|resume
opx-connect capabilities --json
```

`connect` and `reconnect` wait up to the SSH readiness bound and return the observed runtime state, not merely IPC acceptance. `daemon start` launches the Unix prototype in the background; this is not OS-managed login startup. The version-1 internal IPC request is one JSON object terminated by newline and bounded to 64 KiB. It supports status, connect/disconnect/reconnect, pause/resume, registry reload, capabilities and shutdown. Unix socket access is limited by a private user-owned 0700 directory and 0600 socket. Windows IPC is unavailable. Existing SSH operations still use their direct secure path; the manager control master is not yet integrated into the existing interactive/test/refresh paths.

Machine-readable `daemon status --json` is one standard v1 envelope containing live manager/runtime state; `capabilities --json` reports compiled backend availability, not native test certification. Authentication/security errors stop retrying and must be resolved by the user. The manager never performs unknown-host approval. Startup integration enable/disable is explicitly unavailable rather than falsely reported as enabled.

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
| 27 | `SSH_SESSION_FAILED` | Interactive SSH process failed after it was started |

Configuration/registry lock, read, or persistence failures use the existing config error family (exit 3); unsafe ownership, permissions, symlinks/reparse points use exit 6. SSH key commands include `keys list [--json]`, `keys info FINGERPRINT [--json]`, `keys public FINGERPRINT`, `keys generate`, and `keys add-reference`. Authentication assistance is available interactively during setup and from server access management; `auth status SERVER_ID [--json]` and `auth test SERVER_ID [--json]` are noninteractive. Key generation, identity import, and password authorization require a terminal. JSON key/auth output contains public metadata and structured errors only, never private key data or passphrases. Identity list discovery is performed only when requested. Explicit identity references are local file/fingerprint references, not copied private keys. See [architecture](architecture.md), [installation](installation.md), and [verification](verification.md).
