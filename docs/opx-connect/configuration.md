# Local configuration (schema 1)

`config path` prints the absolute OPX root: `$HOME/.opx` on Unix or `%USERPROFILE%\.opx` on Windows. `init` creates `bin`, `config`, `runtime` and `logs` (the latter two remain unused). `bin` is shared across tools. There is no global installation directory.

`config/connect.json` stores `schema_version: 1` and these required objects. `config show --json` returns their current values under `data`.

| Object | Defaults |
|---|---|
| `background_manager` | `auto_start: true`, `paused: false` |
| `connection_defaults` | `auto_connect: false`, `auto_reconnect: true`, `keepalive_seconds: 30`, `reconnect_initial_seconds: 1`, `reconnect_max_seconds: 60`, `prolonged_failure_after_seconds: 600`, `prolonged_failure_retry_seconds: 300` |
| `updates` | `check_enabled: true`, `require_approval: true` |
| `logging` | `level: "info"`, `max_file_size_bytes: 1048576`, `max_rotated_files: 3` |

`config/servers.json` starts as `{"schema_version":1,"servers":[]}`. Profiles are created by successful interactive `setup`/`add`; direct `test --host` does not register. A profile contains a permanent UUID, mutable name, host, port, username, connection defaults, verification state/timestamps, informational host-key type/fingerprint, and optional cached server information. `authentication` remains `type: "ssh_key"`; legacy `identity_file`-only values and missing identity metadata retain default OpenSSH behavior. When an identity is explicitly selected, the optional `identity` object stores a stable local reference ID, private/public identity file paths, public fingerprint, algorithm, comment, agent-availability and OPX-managed metadata. These are references/public metadata only, never private key contents. Explicit references are checked against their expected fingerprint before use, and OpenSSH is constrained to that identity. Cached facts use actual byte counts and have `retrieved_at`; failure updates status/attempt time but retains last-successful facts. A successful verification is not a live connection. Passwords and passphrases are never stored. The saved server host fingerprint is informational only and never replaces OpenSSH host-key verification.

Schema version stays at 1. Verification and server-information fields are optional when reading existing v1 profiles, so there is no destructive migration. Unknown profile/config fields and unsupported schema versions fail closed. Do not manually place secrets in profile fields. Corrupt or unreadable registry data is never treated as empty; repair it deliberately from a backup rather than resetting it.

Registry mutations acquire a persistent private lock file (`servers.lock`) with an OS-level cross-process exclusive lock, reload the latest registry under the lock, stage a private file beside `servers.json`, sync it, then atomically replace the registry. Updates preserve unrelated profiles. Edit, remove, and connection-result writes compare the current profile with the copy read before user/network work and fail with a conflict rather than overwriting concurrent changes. No registry lock is held during user input or remote operations. Interrupted staging leaves the previous registry intact; a crash after atomic rename leaves a complete old or new document, not a partial JSON file.

New Unix directories use `0700` and files `0600`; unsafe ownership, shared-writable directories, links and overly permissive files are refused, not recursively repaired. Windows uses the current token SID and protected inheritable DACLs allowing only the user, SYSTEM and Administrators on newly created directories, with owner and ACL validation. Reparse points below the trusted profile are rejected. Uninstall preserves both JSON files, the registry lock file, OpenSSH host-trust data and all other user data.
