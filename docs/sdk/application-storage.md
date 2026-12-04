# Application storage

The v1 binding remains local convenience metadata for the cooperative-server threat model, not an authorization grant. It contains `appId`, registered `serverId` UUID, the user-approved `remoteRoot`, Unix-seconds `createdAt`, and `schemaVersion: 1`; it contains no SSH credentials. Rust and Node store bindings at `~/.opx/config/application-storage.json`. Tauri applications require narrow native binding commands and must never expose generic subprocess access. Reopening a binding does not create a remote directory or redirect data after a server is removed.

The user/application explicitly selects a registered server and remote root. Do not guess a home directory or select `/` implicitly. Creating a binding does not create the remote root. After approval, create app-owned folders deliberately:

```rust
let storage = opx.storage().open("com.opx.business", selected_server_id, Some(approved_root)).await?;
storage.mkdir_scoped("Documents").await?;
storage.mkdir_scoped("Data").await?;
storage.mkdir_scoped("Attachments").await?;
storage.mkdir_scoped("Backups").await?;
```

Reopen with the same app/server and `None` for the approved root.

## v0.1-compatible and v0.2 scoped methods

The original `list`, `mkdir`, `upload`, `download`, `read_json` and create-only JSON methods remain for v0.1 source compatibility. They use SDK-side relative-path composition and should not be treated as a server-enforced boundary.

For v0.2, prefer the scoped methods: Rust `list_scoped`, `mkdir_scoped`, `upload_verified`, `download_verified`, `read_json_scoped`, `create_json_verified`, and `delete`; TypeScript `listScoped`, `mkdirScoped`, `uploadVerified`, `downloadVerified`, `readJsonScoped`, `writeJsonVerified`, and `delete`. The engine—not only the SDK—validates each relative path, canonicalizes the approved root, checks path containment, and rejects observed symlink components. It fails closed if SFTP metadata is insufficient to verify a component. Existing v0.1 engines do not advertise these capabilities and v0.2 returns `OPX_UNSUPPORTED_CAPABILITY` instead of silently degrading to an unscoped operation.

Relative paths are strict POSIX components: absolute paths, drive-prefixed paths, `..`, `.`, empty components, embedded NUL and backslashes are rejected (`.` alone selects the bound root for listing only). Unicode and spaces are retained. `delete` removes a single file or an empty directory; non-empty directories are rejected and recursive deletion is never used. Verified transfers report streamed SHA-256, stage operation-owned data, support progress and cooperative cancellation, and refuse existing destinations. They do not provide byte-offset resume or replacement of mutable JSON records. `replace_json`/`replaceJson` remains unavailable and makes no remote change.

## Security limits

These checks reduce path mistakes; they are not a sandbox, remote authorization boundary, or per-application permission system. The caller and server are treated as cooperative. An application able to invoke OPX Connect directly can access any path allowed by the registered SSH account. Canonical/root checks and symlink rejection use remote filesystem snapshots: malicious symlink changes and concurrent remote filesystem races are **not prevented**. Abrupt process or network failure may prevent remote staging cleanup; automatic stale-stage sweeping is deliberately avoided because ownership cannot safely be inferred.

The SDK does not create databases, provide multi-device transactions, or recommend syncing actively used SQLite files. It does not add a daemon requirement, server-side component, second SSH implementation or consuming-app integration. Secure Storage mode is only a possible future **optional** roadmap item and is not part of this implementation.
