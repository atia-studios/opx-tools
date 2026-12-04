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
- `storage().open(app_id, server_uuid, Some(approved_root))` creates or reopens a local v1 direct-SFTP binding. Existing storage methods and binding semantics remain unchanged.
- Optional managed storage is separate: `managed_capabilities(server_uuid)` discovers the selected remote server's support; `open_managed(app_id, server_uuid, Some("bulk"))` authorizes and returns `ManagedAppStorage`, which provides `list`, `stat`, `upload`, `download`, `delete`, `transfer_status`, and `diagnostics`. Managed storage uses logical names only and never accepts a physical root. The daemon authorizes each call using the SSH principal UID; an app ID is not a security boundary when apps share one UID.

## TypeScript (`@atia-studios/opx-connect`)

- `OPXConnect.create({ executablePath? })` selects the Node adapter; `fromTransport` accepts a custom/native adapter.
- System, server, connection, synchronization and legacy file APIs remain available.
- `server(id).files.uploadVerified(localPath, remotePath, { signal, onProgress })` and `downloadVerified(remotePath, localPath, options)` return a verified `TransferResult`. Cancellation uses `AbortSignal` and is cooperative.
- `storage.open(...)` retains the v1 direct-SFTP binding format and existing scoped methods. Managed storage is separate: `storage.managedCapabilities(serverId)` discovers the remote service and `storage.openManaged({ appId, serverId, storageClass? })` returns a `ManagedAppStorage` with logical-name list/stat/upload/download/delete/status/diagnostics methods.
- `OpxTransport` continues to accept a discriminated operation union. Node uses argument-array process execution, bounded output and streaming progress-event parsing. The OPX Files `TauriOpxTransport` maps managed operations to the named `managed_storage_operation` command; it rejects transfer callbacks/cancellation that its current native command cannot deliver. Existing direct-SFTP and legacy binding behavior is unchanged.

## Transfer behavior

Verified upload reads a regular local file without following a local symlink, writes to a unique operation-owned remote staging path, streams SHA-256 while transferring, fsyncs and rereads/verifies the staged remote bytes, checks that the destination is absent, and finalizes by SFTP rename. Errors/cancellation attempt to remove the operation's staging item. The server must support the required SFTP fsync extension; otherwise the operation fails closed.

Verified download streams to an operation-owned local temporary file in the destination directory, checks size and SHA-256, syncs the staged file, and finalizes without clobbering an existing local path. Cancellation discards local staging. Progress events are emitted on the CLI diagnostic stream and consumed by SDK adapters; binary content is never captured as JSON.

Cancellation is cooperative and checked between transfer chunks. It is not byte-offset resume. Abrupt process termination or a network/server failure can prevent remote staging cleanup; stale staging names are operation-specific and are not automatically swept because ownership cannot safely be inferred.

## Storage-scoped behavior and threat model

Scoped methods accept only unambiguous relative POSIX paths (`.` is the root). Absolute paths, traversal, dot/empty components, NUL, backslashes and drive-prefixed paths are rejected. The engine resolves the approved root canonically, checks the path remains under that root, rejects observed symlink components and fails closed when SFTP metadata is insufficient to distinguish symlinks. Deletion is non-recursive and rejects a non-empty directory.

This is a cooperative-server threat model: the caller and server are not assumed malicious, and the SDK is not a remote authorization boundary. Symlink checks and canonical/root checks are best-effort snapshots. Malicious symlink changes and concurrent remote filesystem races are **not prevented**. A local process with access to the OPX Connect CLI can use the registered account's normal permissions outside an SDK binding. Do not describe storage bindings as isolation or authorization.

## Managed storage

Managed storage is available only on a registered server with the optional OPX Connect Server subsystem installed and the authenticated SSH UID granted to the app namespace. Capability discovery occurs on that server at runtime; absence of the service returns `OPX_MANAGED_STORAGE_UNSUPPORTED` and does not affect ordinary SFTP. `default` or an explicitly named configured storage class is required; there is no implicit cross-class fallback. Names are relative logical POSIX names, not server paths. The server chooses physical placement, and volume identity/authorization are enforced server-side. Apps that share a login UID are not isolated from one another by namespace names.

The Node adapter supports managed transfer progress/cancellation through the CLI. The OPX Files Tauri command currently supports streaming transfers but not progress callbacks or cancellation; it returns an explicit unsupported-operation error if those options are requested. Managed storage never changes or migrates legacy direct-SFTP bindings.

## CLI mapping and non-goals

Direct-SFTP APIs continue to use the existing v1 CLI and need no daemon or server installation. Managed APIs use the additive `managed-storage` CLI and the separately versioned SSH subsystem protocol. `files rename` is not exposed by this SDK. Managed storage is single-server only; it does not implement clusters, HA, balancing, migration, resumable transfers, or a public endpoint. See [application storage](application-storage.md), [OPX Connect Server](../opx-connect-server/README.md), [security](security.md), [errors](errors.md), [file API contract](../opx-connect/file-access-interface.md) and [sync contract](../opx-connect/synchronization.md).
