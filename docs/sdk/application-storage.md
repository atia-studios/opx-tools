# Application storage

The v0.1 storage binding is an organizational convention for trusted local applications, not a remote authorization boundary. A binding contains `appId`, registered `serverId` UUID, user-approved `remoteRoot`, Unix-seconds `createdAt`, and `schemaVersion: 1`. It has no SSH credentials. Rust and the Node adapter store bindings at `~/.opx/config/application-storage.json`; Tauri applications must implement narrow native binding commands and must not expose generic subprocess access. Rust and Node serialize updates through the same exclusive `~/.opx/config/application-storage.mutex` directory and merge bindings after re-reading the file. If a process is killed while holding the lock, updates fail closed with `APP_STORAGE_LOCK_FAILED`; after verifying no OPX application remains active, a user may manually remove the stale empty lock directory. Reopening does not create a second binding or remote directory. A removed server is reported as `SERVER_NOT_FOUND`; data is never redirected.

The user/application must select both a registered server and a remote base path. Do not guess a home directory or create directories at `/`. The SDK requires explicit approval for a new binding and refuses changed roots/servers rather than silently migrating. Binding creation does not create the remote root. After review, create app-owned folders explicitly:

```rust
let storage = opx.storage().open("com.opx.business", selected_server_id, Some(approved_root)).await?;
storage.mkdir("Documents").await?;
storage.mkdir("Data").await?;
storage.mkdir("Attachments").await?;
storage.mkdir("Backups").await?;
```

When the user next opens the app, pass `None` for the approved root to reopen the binding.

## Paths and operations

Paths are POSIX paths relative to the bound root. Absolute paths, `..`, embedded NUL, empty components, dot components and backslash ambiguity are rejected. Unicode and spaces are retained. This reduces accidental path mistakes but does not sandbox the registered SSH account: a local application able to run OPX Connect directly can still access files allowed to that account. The underlying SFTP API (not remote shell) performs all operations.

`list`, `mkdir`, `upload`, and `download` accept only relative paths. `read_json<T>` uses the existing CLI UTF-8 text reader, bounded at 1 MiB, then parses JSON. `create_json`/Node `writeJson` serializes at most 1 MiB and uses the default exclusive-create upload, so it will not truncate an existing destination. `replace_json`/`replaceJson` explicitly returns `APP_STORAGE_SAFE_REPLACE_UNAVAILABLE`; the manual upload overwrite command is direct SFTP truncate and non-atomic, and is not used for records. A caller requiring updates should wait for a verified staged replacement API or use versioned new record names and an application-level explicit recovery process.

The SDK does not create databases, offer transactional multi-device replication, or recommend synchronizing actively used SQLite files. Ordinary documents and attachments can be associated with an existing folder-sync profile, but creating a profile is disabled/uninitialized; users must inspect and approve the exact plan. Sync does not bypass its own manager lifecycle or conflict/deletion protections.
