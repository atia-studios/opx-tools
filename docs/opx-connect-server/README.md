# OPX Connect Server — managed storage

OPX Connect Server is an optional Linux daemon for applications that need server-managed file placement across multiple registered disks. It is a separate component from the existing OPX Connect client. Ordinary SSH/SFTP servers continue to work with the existing direct-file and application-storage APIs; the managed API is opt-in and does not migrate existing files or bindings.

## Architecture and authorization

The daemon owns an embedded SQLite metadata database under its private state directory. Large contents live only in the service-generated `.opx-connect-managed` directory on explicitly registered volumes. Each volume has a stable ID, filesystem identity, enabled flag, priority, free-space reserve and storage-class labels. The service checks volume identity and capacity before operations, selects a volume by class, available capacity, reserve and `(priority, volume ID)`, and never relocates an existing object implicitly.

A client connects over the registered SSH `opx-managed-storage-v1` subsystem. That fixed subsystem runs the server's `ssh-bridge` command, which forwards a bounded versioned frame stream to the daemon's private Unix socket. The daemon derives the caller UID from Linux `SO_PEERCRED` (macOS `getpeereid` is supported for local development); it never accepts a caller-supplied principal. Admin grants map that UID to app namespaces. Apps sharing one SSH UID are **not isolated from each other** by app IDs; use distinct SSH users/UIDs when the server must enforce app-to-app separation.

The SSH host key continues to be verified by OPX Connect's existing trust store, and the configured SSH identity is used. A standard server without the subsystem returns an unsupported-service result; SFTP is not disabled or changed. Do not expose the local Unix socket publicly or add a public listener.

## Linux installation

The daemon is Linux-first. Build on a Linux machine matching the Ubuntu server architecture, then transfer the release daemon and reviewed service files. The bridge is the daemon binary's fixed `ssh-bridge` subcommand; it is not a separate executable.

On the Linux build machine, from the repository checkout:

```sh
cargo build --locked --release -p opx-connect-server
scp target/release/opx-connect-server tools/opx-connect-server/deploy/opx-connect-server.service tools/opx-connect-server/deploy/80-opx-connect-server.conf ADMIN@UBUNTU_SERVER:/tmp/
```

On the Ubuntu server, review the uploaded files and run the following as an administrator. These commands install explicit files only; they do not format, mount, chown or delete any disk.

```sh
sudo groupadd --system opx-connect-storage
sudo useradd --system --gid opx-connect-storage --home-dir /var/lib/opx-connect-server --shell /usr/sbin/nologin opx-connect-server
sudo install -D -o root -g root -m 0755 /tmp/opx-connect-server /usr/local/sbin/opx-connect-server
sudo install -D -o root -g root -m 0644 /tmp/opx-connect-server.service /etc/systemd/system/opx-connect-server.service
sudo install -d -o root -g root -m 0755 /etc/opx-connect-server
sudo tee /etc/opx-connect-server/server.toml >/dev/null <<'EOF'
state_dir = "/var/lib/opx-connect-server"
database_path = "/var/lib/opx-connect-server/metadata.sqlite3"
socket_path = "/run/opx-connect-server/storage.sock"
max_concurrent_connections = 8
client_idle_timeout_seconds = 300
EOF
sudo chmod 0644 /etc/opx-connect-server/server.toml
sudo install -d -o opx-connect-server -g opx-connect-storage -m 0700 /var/lib/opx-connect-server
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml init
```

`client_idle_timeout_seconds` is an inactivity limit for each socket read/write, not a total transfer-duration limit. The default is 300 seconds; valid values are 1–86400. Progressing streams keep refreshing the timeout, while a client that stops sending or receiving data is disconnected and its worker slot is released.

`init` initializes SQLite from the existing configuration without overwriting it. It creates a default config only if the specified config path is absent. Inspect `/etc/opx-connect-server/server.toml`; config paths must be absolute, the database path must be under `state_dir`, and the socket must be outside it. Keep the config root-owned and not writable by SSH users.

Before enabling the service, identify the *actual mounted directories* to register and grant only the service account access to each directory. For example, if `setfacl` is available, an administrator can grant an ACL on a specific existing mount directory without changing its owner:

```sh
sudo setfacl -m u:opx-connect-server:rwx /mnt/opx-primary
sudo setfacl -m u:opx-connect-server:rwx /mnt/opx-media
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml volume register --path /mnt/opx-primary --priority 10 --classes default,fast --min-free-bytes 1073741824
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml volume register --path /mnt/opx-media --priority 20 --classes default,bulk --min-free-bytes 1073741824
```

The exact paths and class labels are administrator choices. Registration creates only `.opx-connect-managed` at the mount root, as a private service-owned directory; it does not touch unrelated files. Register the mount **after** it is mounted. Never register an unmounted mountpoint and assume it will later be mounted there.

### Controlled installation smoke test with a dedicated directory

For a first, low-risk personal installation test, use a new, empty directory and explicitly treat it as test storage. This directory is on the filesystem containing `/srv`; it is **not** a separate disk or mount and does not verify missing-mount protection. Do not substitute it for registered mounts when storing real application data. The `test ! -e` guard refuses to change an existing directory's ownership or contents:

```sh
sudo test ! -e /srv/opx-connect-storage-test
sudo install -d -o opx-connect-server -g opx-connect-storage -m 0700 /srv/opx-connect-storage-test
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml volume register --path /srv/opx-connect-storage-test --priority 10 --classes default --min-free-bytes 1073741824
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml volume list
```

The default storage class is seeded by server initialization. The test directory can be removed only after checking it contains no managed objects, disabling/removing its empty registration, and confirming the exact path; do not run recursive cleanup on a mount.

`ProtectSystem=full` in the included systemd unit restricts writes to protected system paths. If registered volumes are in a path systemd has made read-only (for example under `/var`), add a reviewed unit override with `ReadWritePaths=/the/registered/mount`; do not weaken the sandbox globally without need.

Register the SSH subsystem without replacing the server's existing SSH settings. First inspect `/etc/ssh/sshd_config` and its `Include` directives. If the daemon includes `/etc/ssh/sshd_config.d/*.conf` and no subsystem with this name already exists, install the provided snippet and validate before reloading:

```sh
sudo test ! -e /etc/ssh/sshd_config.d/80-opx-connect-server.conf
sudo cp -a /etc/ssh/sshd_config /etc/ssh/sshd_config.before-opx-managed-storage
sudo install -D -o root -g root -m 0644 /tmp/80-opx-connect-server.conf /etc/ssh/sshd_config.d/80-opx-connect-server.conf
sudo sshd -t
sudo systemctl reload ssh
```

On systems without that include, add only the `Subsystem opx-managed-storage-v1 ...` line from the snippet to the existing config after checking for duplicates; do not replace the file. The SSH-authenticated account must be able to connect to `/run/opx-connect-server/storage.sock`; add only accounts approved for managed storage to the socket group, then reconnect so the new supplementary group applies:

```sh
sudo usermod -aG opx-connect-storage opx-storage-client
```

The bridge runs as the authenticated SSH account. The daemon sees that process's kernel-reported UID on the socket, not a UID from the wire. Accounts outside the socket group cannot connect; the namespace grant is a second authorization check.

Start the daemon:

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now opx-connect-server.service
sudo systemctl status opx-connect-server.service
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml status
```

## Update the local OPX Connect client

On the user's Mac or Linux workstation, build and install the matching client from the same reviewed repository revision. This updates the current user's OPX executable while preserving its server registry and SSH identity configuration:

```sh
cargo build --locked --release -p opx-connect
./install-local-opx-connect.sh
opx-connect --version
opx-connect list --json
```

Use the existing guided setup (`opx-connect add`) only if the server is not already registered. For a previously registered server, inspect the UUID from `opx-connect list --json` and test only managed capability discovery:

```sh
opx-connect managed-storage capabilities SERVER_UUID --json
opx-connect managed-storage open SERVER_UUID com.opx.business --storage-class default --json
```

The capabilities command reports `OPX_MANAGED_STORAGE_UNSUPPORTED` for a normal SSH server without the subsystem; ordinary SFTP commands remain available. Do not switch existing root-bound bindings automatically.

## Administration

Run metadata-mutating admin CLI commands as the service account so newly created managed directories have the daemon's ownership. Examples:

```sh
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml volume list
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml storage-class list
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml namespace list
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml namespace grant --app-id com.opx.business --uid "$(id -u opx-storage-client)" --permissions read_write
sudo -u opx-connect-server /usr/local/sbin/opx-connect-server --config /etc/opx-connect-server/server.toml status
```

Use `read_only` for read-only grants. `volume inspect ID` returns one volume's actual availability, free capacity, reserve, class labels, priority, path and object count. `volume set ID --disable` stops new allocations on a volume but does not migrate existing objects. `--enable`, `--priority N`, `--min-free-bytes N`, and `--classes default,bulk` update its policy. `volume remove ID` refuses while it has objects or reservations; disabling does not delete its data. JSON output is available from every command. The daemon's authorized diagnostics report volume availability/capacity and scoped transfer/recovery counts.

## SDK integration

Keep direct SFTP `storage.open({ appId, serverId, approvedRemoteRoot })` and Rust `open_app(...)` for ordinary servers and existing bindings. For server-managed placement, use the new separate API; the application never supplies a physical path:

```typescript
const storage = await opx.storage.openManaged({
  appId: "com.opx.business",
  serverId: selectedServerId,
  storageClass: "default"
});
const result = await storage.upload(localInvoicePath, "Invoices/invoice-001.pdf", {
  onProgress: (progress) => console.log(progress.bytes_transferred),
  signal: abortController.signal
});
const invoice = await storage.stat("Invoices/invoice-001.pdf");
```

For large media, request an administrator-configured class such as `bulk`:

```typescript
const media = await opx.storage.openManaged({
  appId: "com.atia.content",
  serverId: selectedServerId,
  storageClass: "bulk"
});
await media.upload(localVideoPath, "Assets/video-001.mov");
```

The equivalent Rust SDK API is `connect.storage().open_managed("com.opx.business", server_id, Some("default")).await?`. `ManagedAppStorage` provides `list`, `stat`, `upload`, `download`, `delete`, `transfer_status`, and `diagnostics`; transfer options use the existing SDK cancellation and progress callbacks. Managed server capability discovery is per server through `storage.managed_capabilities(server_id)` (Rust) / `storage.managedCapabilities(serverId)` (TypeScript). `openManaged` performs that discovery and checks the requested class before returning a namespace handle. Namespace authorization is still checked by the daemon for every operation.

The Node SDK adapter and the OPX Files Tauri adapter route these operations through named CLI/native commands; the Tauri transport does not accept arbitrary process execution. Existing direct-SFTP bindings remain separate and untouched. Do not advertise a class as available unless that SSH principal has a grant and an enabled matching volume is mounted.

## Transfer and recovery behavior

Uploads are bounded-streamed in 256 KiB buffers, hashed incrementally with SHA-256 and staged under a random physical key. The daemon reserves bytes in SQLite before receiving data. It makes an object visible only after the byte count/checksum check, an exclusive no-replace physical finalization, and a metadata commit. Duplicate logical names are rejected; replacement/versioning is not implemented. Downloads verify the server-side object metadata then stream it; the client writes to a temporary file, verifies SHA-256, and persists without overwriting an existing destination. Deletes first mark the object `deleting`; startup recovery completes known deletions.

SQLite and the filesystem cannot commit atomically. The daemon records each transfer lifecycle and, on startup, reconciles known staging/final files and deletion state. It only cleans files named by known transfer records; it never sweeps unknown files. Unavailable volumes preserve metadata and leave objects inaccessible, and writes can use other eligible volumes without moving old objects. An interrupted upload is not visible and can restart from the beginning. Resumable transfers are deferred.

## Backup, removal, and limitations

Back up `/var/lib/opx-connect-server/metadata.sqlite3` (including SQLite WAL-safe backups; stop the daemon or use SQLite's online backup mechanism) **and** each registered volume's `.opx-connect-managed` content. Metadata-only backups do not restore file contents. Store backups independently from the disks the metadata describes. After restore, verify volume IDs and filesystem identity before serving applications.

Rollback the service without deleting its catalog or file contents:

```sh
sudo systemctl disable --now opx-connect-server.service
sudo rm -f /etc/ssh/sshd_config.d/80-opx-connect-server.conf
sudo sshd -t && sudo systemctl reload ssh
sudo rm -f /etc/systemd/system/opx-connect-server.service
sudo systemctl daemon-reload
sudo rm -f /usr/local/sbin/opx-connect-server
```

If SSH validation fails, do not reload; restore only the reviewed SSH configuration backup or remove the added subsystem snippet and validate again. These commands deliberately leave `/var/lib/opx-connect-server`, the service account/group, every registered volume's `.opx-connect-managed` content, and all unrelated SSH settings intact. Remove the account or group only after checking they are unused; do not recursively delete a mount or remove a volume registration to reclaim data.

This is a single-server foundation: no replication, high availability, migration between volumes, resumable transfer, versioning, deduplication, or per-app isolation for shared SSH UIDs. The initial SDK component cannot automatically install a server service. Systemd and OpenSSH commands above must be reviewed for the target distribution; exact authorization and mount setup remain administrator responsibilities. Do not use a normal data directory in place of a real mount to claim missing-mount protection has been verified.
