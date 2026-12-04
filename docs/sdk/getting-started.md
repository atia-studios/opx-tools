# OPX Connect SDK v0.2.0 — quick start

OPX Connect is the locally installed infrastructure application that owns registered servers, SSH identity references, strict host trust, direct SFTP operations, persistent connections and folder synchronization. The v0.2 SDK remains a typed wrapper over the version-1 JSON CLI and adds a separately advertised transfer API v2. It does not open a second SSH engine or copy the registry. Existing v0.1 APIs remain available; v0.2-only methods fail with `OPX_UNSUPPORTED_CAPABILITY` when used with an older engine.

For v0.2 verified transfers and scoped storage, the minimum engine source revision is [`18f2443`](https://github.com/atia-studios/opx-tools/commit/18f2443), or a later compatible revision. The engine executable still reports version `0.1.0`, so that version string alone is not a compatibility test. Require file-access API v1 and the advertised `transfer_api_version: 2`, `storage_scope_version: 1`, and `transfer_progress: true` capabilities. The SDK negotiates these capabilities before invoking v0.2-only operations.

## Rust

Pin the Rust crate to a reviewed full Git commit SHA in the consuming application's manifest. The example below is the current scaffold revision; update it only to another reviewed immutable commit:

```toml
[dependencies]
opx-connect-sdk = { git = "https://github.com/atia-studios/opx-tools.git", rev = "39d941d532a3b99c395f641c288ccf6d260a1b30" }
```

Run discovery from an async context (Tokio `rt` is sufficient for the core SDK):

```rust
use opx_connect_sdk::OpxConnect;

let opx = OpxConnect::discover().await?;
let info = opx.system().info().await?;
println!("OPX Connect {}", info.version);
for server in opx.servers().await? {
    println!("{} {}", server.id, server.name);
}
// Use the UUID selected by the user, never a hardcoded host or implicit default.
let server = opx.server(selected_server_uuid);
let listing = server.files().list(".").await?;
```

For a complete runnable picker example, see [`examples/sdk-rust`](../../examples/sdk-rust). The SDK's subprocess work runs on Tokio's blocking pool; the core crate does not depend on Tauri.

Verified transfers are explicit v0.2 methods. They stream through OPX Connect, report byte progress, verify SHA-256 and refuse existing destinations:

```rust
use opx_connect_sdk::TransferOptions;

let result = server.files().upload_verified(
    "./document.pdf",
    "Documents/document.pdf",
    TransferOptions::default().with_progress(|p| println!("{} bytes", p.bytes_transferred)),
).await?;
assert!(result.verified);
```

Keep a clone of `TransferOptions` and call `cancel()` to request cooperative cancellation. The Node API uses an `AbortSignal` and optional `onProgress` callback.

## TypeScript / Node.js

From a trusted Node.js application with authorized access to the private GitHub Packages registry, install the versioned package:

```sh
npm config set @atia-studios:registry https://npm.pkg.github.com
npm install @atia-studios/opx-connect@0.2.0
```

Configure npm authentication with an owner-approved credential with `read:packages`; see [release and owner setup](releasing.md).

```ts
import { OPXConnect, OpxError } from "@atia-studios/opx-connect";

try {
  const opx = await OPXConnect.create(); // validates --version and capabilities
  const servers = await opx.servers.list();
  // Obtain this UUID from the user's server picker.
  const cloud = opx.server(selectedServerId);
  const home = await cloud.files.list(".");
  console.log(home.entries);
} catch (error) {
  if (error instanceof OpxError) console.error(error.code, error.message);
  else throw error;
}
```

```ts
const result = await cloud.files.uploadVerified("./document.pdf", "Documents/document.pdf", {
  signal: abortController.signal,
  onProgress: ({ bytes_transferred, total_bytes }) => console.log(bytes_transferred, total_bytes),
});
if (!result.verified) throw new Error("Transfer verification was not reported");
```

Use `OPXConnect.create({ executablePath: "/absolute/path/to/opx-connect" })` to select a specific binary. The adapter uses `execFile`-style argument arrays, never a shell string. Discovery never downloads or installs a binary. See [`examples/sdk-typescript`](../../examples/sdk-typescript).

## Tauri

Do not invoke subprocesses from a WebView. The `TauriOpxTransport` maps only specific operation variants to named Tauri commands:

```ts
import { invoke } from "@tauri-apps/api/core";
import { OPXConnect, TauriOpxTransport } from "@atia-studios/opx-connect";

const opx = OPXConnect.fromTransport(new TauriOpxTransport(invoke));
const servers = await opx.servers.list();
// Show servers in the application UI and pass the selected UUID.
const files = await opx.server(selectedId).files.list(".");
```

The adapter's supported commands must be registered by the application's native backend. The existing OPX Files backend supplies server listing, manager status, connect/disconnect and legacy file commands. Verified transfer, progress/cancellation and storage-root-scoped operations remain explicitly unsupported until a consuming Tauri backend adds narrow native commands. This repository does not change OPX Files or grant WebView subprocess access; do not replace missing support with a generic command runner. See [`examples/sdk-tauri`](../../examples/sdk-tauri).

## Existing API coverage

- System version and capabilities; manager status (including a stopped state).
- Registered server list and actual `info` response.
- Managed connection connect/disconnect/reconnect. The SDK returns a fresh manager status; acceptance and `connected` are distinct states. It never resumes a paused manager.
- The v0.1-compatible file list/stat/read/upload/download/mkdir methods and explicit legacy overwrite methods remain. New v0.2 `uploadVerified`/`downloadVerified` provide progress, cooperative cancellation, streaming SHA-256 verification, operation-owned staging and no-overwrite finalization.
- Sync list, create (disabled and uninitialized), plan, explicit plan approval, status, run, pause, resume and confirmed removal. The API has no separate conflicts command; inspect conflicts in the actual sync status/plan response.
- Local application-storage bindings retain the v0.1 methods. New scoped methods validate strict relative paths and ask the engine to canonicalize the approved root, reject observed symlink components, and scope list/mkdir/read/verified transfers/delete to that root. Delete is one item only or an empty directory; it is never recursive.

The CLI envelope and file API remain v1; transfer features are separately advertised as transfer API v2 and storage scope v1. SDK release is `0.2.0`. Capabilities are checked before v2 calls; older engines return `OPX_UNSUPPORTED_CAPABILITY`. Read [API reference](api-reference.md), [errors](errors.md), [application storage](application-storage.md), and [security](security.md) for exact limits and non-goals.
