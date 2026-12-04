# OPX SDK integration handover

This guide is for independent applications integrating OPX Connect, including OPX Business, Atia Content, and future OPX applications. It separates three storage contracts that must not be conflated.

## Choose the storage contract

| Contract | Where data is placed | API | Requires OPX Connect Server? |
| --- | --- | --- | --- |
| Direct SFTP | At an explicit remote path chosen by the application/user | `opx.server(serverId).files` / `server.files()` | No |
| Existing root-bound application storage | Under the saved, user-approved `remoteRoot` on an ordinary SSH/SFTP server | `opx.storage.open(...)` / `storage().open(...)` | No |
| Server-managed object storage | On a volume selected by the server from registered volumes and storage-class policy | `opx.storage.openManaged(...)` / `storage().open_managed(...)` | Yes, optional per server |

Direct SFTP and root-bound storage retain their existing behavior. Root-bound storage is a local SDK binding to a physical remote root; it is not a server-side authorization boundary and does not create that root. Do not migrate or reinterpret existing bindings as managed namespaces. See [application storage](application-storage.md) for its path and safety contract.

Managed storage is a distinct object API: applications supply an app ID and logical object name, never a remote root or physical path. The daemon owns the SQLite metadata catalog and volume placement. Applications must not query or modify that database, create physical placement rules, or store physical volume paths in application records.

## Capability discovery and namespace authorization

Discovery is per registered server because managed storage is an optional server installation. In TypeScript call `await opx.storage.managedCapabilities(serverId)`; in Rust call `opx.storage().managed_capabilities(server_id).await?`. A standard SSH/SFTP server remains usable through the other APIs. Calling `openManaged` / `open_managed` on a server without a compatible service returns `OPX_MANAGED_STORAGE_UNSUPPORTED`; do not silently fall back or change an existing binding.

The server authorizes every operation against the SSH principal's kernel-reported UID and an administrator-created namespace grant. The client cannot choose its effective UID by setting a request field. The server administrator must grant the intended SSH UID read-only or read/write access to the app namespace and allow that SSH user to reach the daemon's Unix socket through the approved socket group. A claimed `appId` is not a credential. If multiple applications share one SSH UID, the server cannot isolate them from each other; use separate SSH principals/UIDs if that separation is required. Do not describe SDK namespaces as enforced app isolation.

Storage classes (`default`, `fast`, `bulk`, `archive`, or administrator-defined labels) are logical placement requests, not hardware guarantees. Request only classes reported for that server and principal. There is no silent fallback between classes. Administrators associate classes with enabled registered volumes and control priority, capacity reserve, and access.

## TypeScript / Node.js managed workflow

The actual package API uses a registered server UUID. `openManaged` performs capability discovery and a namespace-open authorization check:

```ts
import { OPXConnect, OpxError } from "@atia-studios/opx-connect";

const opx = await OPXConnect.create();
const servers = await opx.servers.list();
const serverId = chooseServerId(servers); // application UI: user selects a registered server
const appId = "com.opx.business";

try {
  const capabilities = await opx.storage.managedCapabilities(serverId);
  if (!capabilities.available || capabilities.protocol_version !== 1) {
    throw new OpxError("OPX_MANAGED_STORAGE_UNSUPPORTED", "Managed storage is unavailable.");
  }
  const storage = await opx.storage.openManaged({ serverId, appId, storageClass: "default" });
  const objectName = `Invoices/${crypto.randomUUID()}.pdf`;
  const uploaded = await storage.upload(localInvoicePath, objectName);
  const metadata = await storage.stat(objectName);
  const page = await storage.list({ limit: 100 });
  await storage.download(objectName, localDownloadPath);
  // Persist the returned object identifier and logical name in the application domain model.
  console.log(uploaded.object_id, metadata.sha256, page.objects.length);
  await storage.delete(objectName); // only when the user/application explicitly intends deletion
} catch (error) {
  if (error instanceof OpxError) {
    // Preserve `code` for actionable UI, retry policy, and telemetry.
    console.error(error.code, error.message);
  } else {
    throw error;
  }
}
```

`ManagedAppStorage` also exposes `transferStatus(transferId)` and `diagnostics()`. Upload accepts optional `expectedSha256` and transfer options; download accepts transfer options. The Node adapter supports progress callbacks and cancellation, but a canceled or interrupted upload is not resumable and must be retried from the beginning with a new logical name if the previous object was committed.

## Rust managed workflow

The current Rust SDK methods are `managed_capabilities`, `open_managed`, and on `ManagedAppStorage`: `list`, `stat`, `upload`, `download`, `delete`, `transfer_status`, and `diagnostics`.

```rust
use opx_connect_sdk::{OpxConnect, TransferOptions};
use uuid::Uuid;

let opx = OpxConnect::discover().await?;
let servers = opx.servers().await?;
let server_id: Uuid = select_server(&servers)?; // application UI selects a registered server
let capabilities = opx.storage().managed_capabilities(server_id).await?;
if !capabilities.available || capabilities.protocol_version != 1 {
    return Err("selected server does not offer managed storage".into());
}

let storage = opx
    .storage()
    .open_managed("com.opx.business", server_id, Some("default"))
    .await?;
let object_name = format!("Invoices/{}.pdf", Uuid::new_v4());
let uploaded = storage
    .upload(&local_invoice_path, &object_name, TransferOptions::default())
    .await?;
let metadata = storage.stat(&object_name).await?;
let page = storage.list(None, Some(100)).await?;
storage
    .download(&object_name, &local_download_path, TransferOptions::default())
    .await?;
println!("{} {} {}", uploaded.object_id, metadata.sha256, page.objects.len());
// Delete only in response to an explicit application/user deletion decision.
storage.delete(&object_name).await?;
```

`TransferOptions::with_progress(...)` reports streamed progress; `TransferOptions::cancel()` requests cooperative cancellation for the Rust/CLI transport. Structured failures are returned as `OpxError` values with a stable `code` and message. Handle unsupported service, authorization denied, unavailable volume, insufficient storage, object conflict/not-found, transfer interruption, and integrity errors distinctly where appropriate.

## Object identity and lifecycle

The server returns a stable opaque object ID and SHA-256 alongside the logical name, size, and availability. Physical volume movement is server-internal and must not affect an object's ID. The current API locates operations by logical name (for example `stat(name)`, `download(name)`, and `delete(name)`); it does not yet offer ID-based lookup or rename. Store the ID and logical name in the app's own domain record, and do not treat a name-only API as permission to delete on domain-record disappearance.

Creation is exclusive: duplicate logical names conflict. Safe replacement/versioning, rename, resumable transfer, replication, balancing, and garbage collection are not part of this milestone. Deletion is an explicit operation and is recoverable across daemon interruption. The server hashes and byte-counts streamed content; downloads are integrity-checked before the client finalizes the local destination.

## Transfer-size and Tauri limitations

Transfers use bounded buffers and incremental SHA-256 rather than loading a whole object into memory. Capacity is reserved before upload. An interrupted upload is not listed as an available object; the server recovers or abandons its known staging operation, and the next upload starts from byte zero. Do not promise resumability or a total transfer-time guarantee; the server's configured socket inactivity timeout only disconnects stalled I/O, so active streams continue while making progress.

The TypeScript Node and Rust SDK/CLI transports support transfer progress and cooperative cancellation. The OPX Files Tauri adapter currently rejects managed-upload or managed-download options that request either capability with `OPX_UNSUPPORTED_OPERATION`; without those options, operations work through its named native commands. Do not fabricate UI progress or claim cancellation for that adapter. Progress/cancellation support in the OPX Files Tauri adapter is tracked in the [development backlog](../opx-connect/backlog.md).

## Consumer-specific guidance

- **OPX Business:** keep transactional business records in Business's own database. Store managed object IDs, logical names, sizes, and checksums as references. Use `default` for documents unless the administrator specifies another policy. Do not use managed file storage as a live SQLite database or sync its database catalog.
- **Atia Content:** request an administrator-configured media class such as `bulk`; stream large media through the SDK and persist the returned object ID, logical key, byte count, and checksum in Content's own metadata. Do not infer class hardware or assume automatic migration.
- **Future OPX applications:** use a unique reverse-domain app ID, prompt for/select a registered server, discover its capabilities, surface authorization and capacity errors, and never silently fall back from managed storage to root-bound SFTP. If the service is unavailable, offer the application's separately designed legacy path only through an explicit user choice.

## Release alignment and administration

Managed storage is currently a source-checkout capability; this document does not imply the SDK package or client/server release binaries have been published. Build or pin matching reviewed source revisions for the CLI, protocol crate, server, Rust SDK, and TypeScript SDK until a coordinated release is made. Do not update dependency versions or publish artifacts as part of an application integration.

The Linux administrator installs OPX Connect Server explicitly, registers existing mounted directories, configures classes, and grants SSH UIDs. Follow the [server installation and authorization guide](../opx-connect-server/README.md). Applications must never install the daemon, modify SSH configuration, register volumes, or access the SQLite catalog.
