# OPX Connect SDK v0.1 — quick start

OPX Connect is the locally installed infrastructure application that owns registered servers, SSH identity references, strict host trust, direct SFTP operations, persistent connections and folder synchronization. The SDK is a typed application wrapper around its version-1 JSON CLI; it does not open a second SSH connection implementation or copy the registry.

## Rust

Add the local crate to an application manifest:

```toml
[dependencies]
opx-connect-sdk = { path = "../../sdk/rust/opx-connect-sdk" }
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

## TypeScript / Node.js

From a trusted Node.js application, install the local package during development:

```sh
npm install ../../sdk/typescript
```

```ts
import { OPXConnect, OpxError } from "@opx/connect";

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

Use `OPXConnect.create({ executablePath: "/absolute/path/to/opx-connect" })` to select a specific binary. The adapter uses `execFile`-style argument arrays, never a shell string. Discovery never downloads or installs a binary. See [`examples/sdk-typescript`](../../examples/sdk-typescript).

## Tauri

Do not invoke subprocesses from a WebView. The `TauriOpxTransport` maps only specific operation variants to named Tauri commands:

```ts
import { invoke } from "@tauri-apps/api/core";
import { OPXConnect, TauriOpxTransport } from "@opx/connect";

const opx = OPXConnect.fromTransport(new TauriOpxTransport(invoke));
const servers = await opx.servers.list();
// Show servers in the application UI and pass the selected UUID.
const files = await opx.server(selectedId).files.list(".");
```

The adapter's supported commands must be registered by the application's native backend. The existing OPX Files backend supplies server listing, manager status, connect/disconnect and file commands. This v0.1 adapter deliberately does not add capabilities to OPX Files; Tauri synchronization, persistent application-storage bindings and JSON creation require additional narrow native commands. Do not replace them with a generic command runner. See [`examples/sdk-tauri`](../../examples/sdk-tauri).

## Existing API coverage

- System version and capabilities; manager status (including a stopped state).
- Registered server list and actual `info` response.
- Managed connection connect/disconnect/reconnect. The SDK returns a fresh manager status; acceptance and `connected` are distinct states. It never resumes a paused manager.
- File list, stat, bounded UTF-8 text read, upload, download and mkdir. Upload/download preserve the CLI's default no-overwrite behavior; callers must opt into the documented non-atomic `overwrite` mode.
- Sync list, create (disabled and uninitialized), plan, explicit plan approval, status, run, pause, resume and confirmed removal. The API has no separate conflicts command; inspect conflicts in the actual sync status/plan response.
- Local application-storage binding and root-relative list/mkdir/upload/download plus bounded JSON read and exclusive JSON creation in Rust and Node.js.

The CLI supports file API v1 and sync API v1. The SDK release is `0.1.0`; it independently validates CLI envelope `schema_version: 1` and capability API versions. Missing operations fail through OPX Connect's structured error response. Read [API reference](api-reference.md), [errors](errors.md), [application storage](application-storage.md), and [security](security.md) for exact limits and non-goals.
