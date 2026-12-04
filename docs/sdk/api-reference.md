# OPX Connect SDK API reference (v0.2.0)

## Compatibility and capability negotiation

The Rust crate and TypeScript package are `0.2.0`; this does not change the OPX Connect executable version. The CLI envelope, file API and synchronization API remain schema/API v1. The engine additively advertises `transfer_api_version: 2`, `storage_scope_version: 1`, `transfer_progress: true`, and the operations `verified_upload`, `verified_download`, and `storage_scoped_delete`. Existing v0.1 SDK calls and engine operations remain available. v0.2-only SDK calls check these capabilities and return `OPX_UNSUPPORTED_CAPABILITY` when the installed engine is too old. No exact executable-version equality is required.

## Rust (`opx-connect-sdk`)

- `OpxConnect::discover().await` searches documented install locations and safe PATH candidates; `from_path` validates an explicit executable.
- `system().info()`, `version()`, `capabilities()` and `manager_status()` expose versioned information. A stopped manager is reported as stopped/unavailable.
- `servers().await` returns registered UUIDs; `server(uuid)` scopes connection and file APIs. Connection state is reported by the real CLI.
- v0.1-compatible file methods remain: `list`, `stat`, `read_text`, `upload`, `upload_overwrite`, `download`, `download_overwrite`, and `mkdir`. These retain legacy transfer semantics; manual overwrite remains non-atomic.
- v0.2 adds `upload_verified(local, remote, TransferOptions)` and `download_verified(remote, local, TransferOptions)`. Results include transferred byte count, SHA-256 and `verified`. Progress callbacks receive byte counts; clone `TransferOptions` and call `cancel()` to request cooperative cancellation. Existing destinations are rejected; verified methods do not offer overwrite or byte-offset resume.
- `sync().list/create/plan/approve/status/run/pause/resume/remove` maps to the existing CLI. Approval still requires a reviewed plan token.
- `storage().open(app_id, server_uuid, Some(approved_root))` creates or reopens a local v1 binding. Existing storage methods remain for v0.1 source compatibility. New methods are `list_scoped`, `mkdir_scoped`, `upload_verified`, `download_verified`, `read_json_scoped`, `create_json_verified`, and `delete`. `delete` removes one file or one empty directory only.

## TypeScript (`@atia-studios/opx-connect`)

- `OPXConnect.create({ executablePath? })` selects the Node adapter; `fromTransport` accepts a custom/native adapter.
- System, server, connection, synchronization and legacy file APIs remain available.
- `server(id).files.uploadVerified(localPath, remotePath, { signal, onProgress })` and `downloadVerified(remotePath, localPath, options)` return a verified `TransferResult`. Cancellation uses `AbortSignal` and is cooperative.
- `storage.open(...)` retains the v1 binding format. The corresponding scoped methods are `listScoped`, `mkdirScoped`, `uploadVerified`, `downloadVerified`, `readJsonScoped`, `writeJsonVerified`, and `delete`.
- `OpxTransport` continues to accept a discriminated operation union. Node uses argument-array process execution, bounded stdout and streaming progress-event parsing. `TauriOpxTransport` deliberately rejects v2 transfers and scoped operations until a consuming native backend registers corresponding narrow commands; this repository makes no consuming-app changes.

## Transfer behavior

Verified upload reads a regular local file without following a local symlink, writes to a unique operation-owned remote staging path, streams SHA-256 while transferring, fsyncs and rereads/verifies the staged remote bytes, checks that the destination is absent, and finalizes by SFTP rename. Errors/cancellation attempt to remove the operation's staging item. The server must support the required SFTP fsync extension; otherwise the operation fails closed.

Verified download streams to an operation-owned local temporary file in the destination directory, checks size and SHA-256, syncs the staged file, and finalizes without clobbering an existing local path. Cancellation discards local staging. Progress events are emitted on the CLI diagnostic stream and consumed by SDK adapters; binary content is never captured as JSON.

Cancellation is cooperative and checked between transfer chunks. It is not byte-offset resume. Abrupt process termination or a network/server failure can prevent remote staging cleanup; stale staging names are operation-specific and are not automatically swept because ownership cannot safely be inferred.

## Storage-scoped behavior and threat model

Scoped methods accept only unambiguous relative POSIX paths (`.` is the root). Absolute paths, traversal, dot/empty components, NUL, backslashes and drive-prefixed paths are rejected. The engine resolves the approved root canonically, checks the path remains under that root, rejects observed symlink components and fails closed when SFTP metadata is insufficient to distinguish symlinks. Deletion is non-recursive and rejects a non-empty directory.

This is a cooperative-server threat model: the caller and server are not assumed malicious, and the SDK is not a remote authorization boundary. Symlink checks and canonical/root checks are best-effort snapshots. Malicious symlink changes and concurrent remote filesystem races are **not prevented**. A local process with access to the OPX Connect CLI can use the registered account's normal permissions outside an SDK binding. Do not describe storage bindings as isolation or authorization.

## CLI mapping and non-goals

The APIs use `capabilities --json`, existing JSON-mode commands, and `files upload|download|list|read|mkdir|delete ... --storage-root ...` for scoped operations. The CLI file API stays v1; additive transfer and storage-scope capability fields gate new behavior. `files rename` is not exposed by this SDK. There is no daemon requirement, mandatory server component, second SSH engine, external backend, consuming-app integration, byte-offset resume, multi-device transaction layer, or Secure Storage mode. Secure Storage is only a possible future optional roadmap item. See [application storage](application-storage.md), [security](security.md), [errors](errors.md), [file API contract](../opx-connect/file-access-interface.md) and [sync contract](../opx-connect/synchronization.md).
