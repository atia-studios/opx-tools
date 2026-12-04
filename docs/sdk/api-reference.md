# OPX Connect SDK API reference (v0.1.0)

## Compatibility

The SDK and TypeScript package are version `0.1.0`; this is separate from OPX Connect's executable version. They validate the JSON envelope's `schema_version: 1` and validate the installed capabilities document. File access is CLI API v1 (`file_access.api_version == 1`); synchronization is CLI API v1 (`synchronization.api_version == 1`). Capabilities report compiled feature availability, not platform certification. Feature absence is not advertised as available. No exact executable-version equality is required.

## Rust (`opx-connect-sdk`)

- `OpxConnect::discover().await` searches `~/.opx/bin/opx-connect`, documented macOS `/opt/homebrew/bin` and `/usr/local/bin` locations, then safe PATH candidates. `OpxConnect::from_path(path).await` validates an explicitly selected path.
- `system().info()`, `version()`, `capabilities()` and `manager_status()` return version/capability data. A stopped manager is represented as unavailable/stopped; other failures remain typed errors.
- `servers().await` returns stable UUIDs and names. `server(uuid)` scopes `connection()` and `files()` operations. `info()` returns the actual CLI information JSON as `serde_json::Value`.
- `connection.status` returns manager lifecycle snapshots; `connect`/`disconnect`/`reconnect` return the corresponding command's observed state using JSON mode. `test_fresh_authentication` (TypeScript `testFreshAuthentication`) explicitly runs the registered profile's `test --fresh --json` and therefore attempts independent fresh authentication. File results report `connection_mode: "direct"`; this is direct SFTP availability, not proof that a managed persistent session is active.
- Files expose `list`, `stat`, `read_text`, `upload`, `upload_overwrite`, `download`, `download_overwrite`, and `mkdir`. `read_text` returns CLI JSON and preserves the 1 MiB limit. Downloads to a path stream via the CLI's SFTP implementation without putting binary payloads in SDK memory. Raw stdout streaming is not exposed by this initial SDK.
- `sync().list/create/plan/approve/status/run/pause/resume/remove` maps to the real `sync` CLI. `create` does not initialize. `approve` takes a `SyncApproval` made from a user-reviewed `SyncPlan`; the CLI independently recomputes/checks its saved plan before initialization. `remove` uses the CLI's explicit confirmation flag.
- `storage().open(app_id, server_uuid, Some(approved_remote_root))` creates a local binding only after a registered UUID and explicit root are supplied. Reopen with the same app/server and `None`; mismatched server/root fails. `AppStorage` paths are relative. `read_json` and `create_json` are bounded to 1 MiB; `create_json` uses exclusive upload. `replace_json` returns `APP_STORAGE_SAFE_REPLACE_UNAVAILABLE` and makes no remote change.

## TypeScript (`@opx/connect`)

- `OPXConnect.create({ executablePath? })` selects the Node adapter and validates the executable; `OPXConnect.fromTransport(transport)` accepts a custom/native transport.
- `system.info/version/capabilities/managerStatus`, `servers.list/get`, `server(id).connection.*`, `server(id).files.*`, `sync.*` and `storage.open` mirror the operations listed above.
- `OpxTransport.request<T>(operation)` accepts only the `OpxOperation` discriminated union. `NodeOpxTransport` uses argument arrays, a 24 MiB captured-output bound, timeouts and `execFile`; it handles bounded JSON record creation using a private temporary file and the CLI's exclusive upload default.
- `TauriOpxTransport` maps an allowlisted subset to named native commands. The Tauri application owns and registers those commands; a WebView is not granted subprocess access. Unsupported adapter operations return `OPX_UNSUPPORTED_OPERATION`.
- `storage.open` persists camelCase v1 bindings in `~/.opx/config/application-storage.json` for Node. A Tauri transport needs narrow app-native binding read/write commands. Node `writeJson` creates only; `replaceJson` refuses unsafe replacement. The current Tauri mapping does not implement JSON creation.

## Actual CLI commands used

`--version`, `capabilities --json`, `list --json`, `info UUID --json`, `daemon status --json`, plain `connect|disconnect|reconnect UUID`, `files list|stat|read|upload|download|mkdir ... --json`, and `sync list|add|plan|initialize|status|run|pause|resume|remove ... --json`. JSON command calls validate both the command name and schema version. `files delete` and `rename` are intentionally not exposed in the SDK.

The CLI's `files read --json` is UTF-8 only and 1 MiB bounded. `files upload --overwrite` is non-atomic remote truncate/replacement; it is explicit and unsafe for mutable important JSON records. The SDK will not use it to implement JSON updates. Safe staged replacement is not currently available through the manual CLI. See [the underlying file API contract](../opx-connect/file-access-interface.md) and [sync contract](../opx-connect/synchronization.md).
