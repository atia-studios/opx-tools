# OPX Business integration guide

This quick guide is for a future trusted OPX Business application using application ID `com.opx.business`. The SDK is ready for local integration; it does not implement Business features or enforce third-party permissions.

## Local development dependencies

Keep OPX Tools alongside the independent Business repository during local development. Adjust paths for your checkout; no package is published.

- **Rust application:** in the Business backend `Cargo.toml`, add `opx-connect-sdk = { path = "../opx-tools/sdk/rust/opx-connect-sdk" }`. In an async binary, include `tokio = { version = "1", features = ["macros", "rt-multi-thread"] }` and `uuid = "1"`; the JSON example below also uses `serde_json = "1"`.
- **TypeScript / Node.js:** from the Business app root run `npm install ../opx-tools/sdk/typescript`. Node.js and the package's generated `dist` output are required. The SDK is imported as `@opx/connect`; it is not a browser SDK.
- **Tauri:** add the same Rust path dependency to the Tauri backend crate (commonly `src-tauri/Cargo.toml`) and use native Tauri commands that call the Rust SDK. Do not execute a subprocess from a WebView. The TypeScript Tauri adapter exposes only its documented named commands; its current interface does not implement application-storage or sync commands.

For an independent consumer repository, build the local TypeScript package with `npm --prefix ../opx-tools/sdk/typescript install` and `npm --prefix ../opx-tools/sdk/typescript run build`, then install the path dependency in the consumer. Rebuild the package after SDK source changes. None of these commands publishes it.

## Rust quick start

This complete example lists registered servers, asks the user to select a UUID and an approved remote storage root, opens and reopens the binding, uploads and downloads a document, and creates/reads a JSON record. `--initialize-storage` creates the four application folders once; do not pass it again after they exist.

```rust
use opx_connect_sdk::OpxConnect;
use serde_json::json;
use std::{error::Error, io::{self, Write}, path::PathBuf};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let opx = OpxConnect::discover().await?;
    let info = opx.system().info().await?;
    println!("OPX Connect {}", info.version);

    let servers = opx.servers().await?;
    for server in &servers {
        println!("{}  {}", server.id, server.name);
    }
    let server_id = prompt("Select a registered server UUID: ")?.parse::<Uuid>()?;
    if !servers.iter().any(|server| server.id == server_id) {
        return Err("That UUID is not in the registered server list".into());
    }
    let approved_root = prompt("Enter the remote OPX storage root approved by the user: ")?;

    let storage = opx.storage()
        .open("com.opx.business", server_id, Some(&approved_root)).await?;
    let reopened = opx.storage()
        .open("com.opx.business", server_id, None).await?;
    assert_eq!(storage.binding().remote_root, reopened.binding().remote_root);

    if std::env::args().any(|arg| arg == "--initialize-storage") {
        for directory in ["Documents", "Data", "Attachments", "Backups"] {
            storage.mkdir(directory).await?;
        }
    }

    let local_document = PathBuf::from(prompt("Local document to upload: ")?);
    let document_path = format!("Documents/document-{}", Uuid::new_v4());
    storage.upload(&local_document, &document_path).await?;
    let downloaded = PathBuf::from(prompt("Local destination for the download: ")?);
    reopened.download(&document_path, &downloaded).await?;

    let record_path = format!("Data/onboarding-{}.json", Uuid::new_v4());
    storage.create_json(&record_path, &json!({"schemaVersion": 1, "ready": true})).await?;
    let record: serde_json::Value = reopened.read_json(&record_path).await?;
    println!("Created and read application data: {record}");
    Ok(())
}

fn prompt(label: &str) -> io::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_owned())
}
```

The approved root must already exist on the selected server before the one-time folder initialization. Do not assume the remote home directory or create `/OPX` without user approval. `mkdir` is not an idempotent “ensure directory” operation; use initialization only after checking with the user or listing the selected root.

## TypeScript / Node.js quick start

Run `npm install ../opx-tools/sdk/typescript` in the Business application. This example uses the Node adapter, an explicit server UUID selected in the UI, the explicit approved root, storage reopening, file transfer and create-once JSON:

```ts
import { OPXConnect, OpxError } from "@opx/connect";
import { basename } from "node:path";
import { randomUUID } from "node:crypto";
import { createInterface } from "node:readline/promises";
import { stdin, stdout } from "node:process";

const terminal = createInterface({ input: stdin, output: stdout });
const ask = (label: string) => terminal.question(label);
try {
  const opx = await OPXConnect.create();
  const info = await opx.system.info();
  console.log(`OPX Connect ${info.version}`);

  const servers = await opx.servers.list();
  for (const server of servers) console.log(`${server.id}  ${server.name}`);
  const serverId = (await ask("Select a registered server UUID: ")).trim();
  if (!servers.some((server) => server.id === serverId)) throw new Error("Choose a UUID from the registered server list.");
  const approvedRemoteRoot = await ask("Enter the remote OPX storage root approved by the user: ");

  const storage = await opx.storage.open({ appId: "com.opx.business", serverId, approvedRemoteRoot });
  const reopened = await opx.storage.open({ appId: "com.opx.business", serverId });
  if (reopened.binding.remoteRoot !== storage.binding.remoteRoot) throw new Error("The existing storage binding changed unexpectedly.");

  if (process.argv.includes("--initialize-storage")) {
    for (const directory of ["Documents", "Data", "Attachments", "Backups"]) await storage.mkdir(directory);
  }

  const localDocument = await ask("Local document to upload: ");
  const documentPath = `Documents/${basename(localDocument)}-${randomUUID()}`;
  await storage.upload(localDocument, documentPath);
  const localDownload = await ask("Local destination for the download: ");
  await reopened.download(documentPath, localDownload);

  const recordPath = `Data/onboarding-${randomUUID()}.json`;
  await storage.writeJson(recordPath, { schemaVersion: 1, ready: true });
  console.log("Created and read application data:", await reopened.readJson(recordPath));
} catch (error) {
  if (error instanceof OpxError) console.error(`${error.code}: ${error.message}`);
  else throw error;
} finally {
  terminal.close();
}
```

The approved root must exist before first-time folder initialization. The generated JSON filename is unique because JSON writes are exclusive-create operations; `replaceJson` intentionally reports `APP_STORAGE_SAFE_REPLACE_UNAVAILABLE` until safe staged remote replacement is supported.

## Tauri backend integration

Add `opx-connect-sdk` to the Tauri backend manifest using the Rust path dependency above. Expose narrow commands such as `business_servers`, `business_open_storage`, `business_upload_document` and `business_read_record`; each should call only the corresponding SDK method. For example:

```rust
#[tauri::command]
async fn business_open_storage(
    server_id: uuid::Uuid,
    approved_root: String,
) -> opx_connect_sdk::Result<opx_connect_sdk::StorageBinding> {
    let opx = opx_connect_sdk::OpxConnect::discover().await?;
    let storage = opx.storage()
        .open("com.opx.business", server_id, Some(&approved_root)).await?;
    Ok(storage.binding().clone())
}

#[tauri::command]
async fn business_upload_document(
    server_id: uuid::Uuid,
    local_path: std::path::PathBuf,
    relative_path: String,
) -> opx_connect_sdk::Result<serde_json::Value> {
    let opx = opx_connect_sdk::OpxConnect::discover().await?;
    let storage = opx.storage().open("com.opx.business", server_id, None).await?;
    storage.upload(local_path, &relative_path).await
}
```

Register only these narrow functions in the Tauri invoke handler. The frontend can invoke `business_open_storage` after the user chooses a server UUID and approves the root; later operations reopen the recorded binding with `None`. Do not add a command accepting arbitrary executable paths, process arguments or shell commands. The Rust SDK remains usable independently of Tauri.

## Optional document synchronization

Use `opx.sync().create(...)` (Rust) or `opx.sync.create(...)` (TypeScript) only after selecting local and remote document directories. Show the actual initial plan to the user and call the explicit approval method with the reviewed plan/token. Creating a profile does not approve or start it. Do not synchronize actively used SQLite database files or describe folder sync as transactional database replication.

## Safety and limitations

- OPX Connect remains the source of truth for server registration, SSH identities/trust, direct SFTP and synchronization. The SDK does not read private keys or connect on initialization.
- Bindings store only application ID, server UUID, user-approved root, creation time and schema version. Reopening does not create a new binding or remote directory, and a removed server is not silently replaced.
- Rust and Node coordinate local binding updates with an exclusive lock directory and merge new bindings after re-reading configuration. If a process is killed while holding the lock, operations fail closed with `APP_STORAGE_LOCK_FAILED`; inspect `~/.opx/config/application-storage.mutex` and remove it only after confirming no OPX process is using it.
- Relative paths are validated as POSIX paths but this is not a security sandbox. A trusted local application with access to OPX Connect can still access files permitted to the registered SSH account. Enforced third-party permissions are deferred.
- JSON records are bounded to 1 MiB. Create-only writes do not overwrite; safe mutable replacement is unsupported. Existing manual SFTP overwrite is non-atomic and is not used for application records.
- Sync retains OPX Connect's approval, conflict and deletion-preservation behavior. It is not database replication.
- SDK release is `0.1.0`; it validates CLI JSON schema version 1 and available file/sync API versions. See [getting started](getting-started.md), [API reference](api-reference.md), [application storage](application-storage.md), [errors](errors.md) and [security](security.md).
