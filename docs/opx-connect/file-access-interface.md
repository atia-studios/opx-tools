# OPX Connect file-access API v1

OPX Connect exposes a minimal local CLI for remote files on registered servers. A consuming application launches the installed `opx-connect` executable using an argument array. The file data plane is a short-lived, independent native OpenSSH SFTP subsystem process; it does not use the manager's JSON IPC, reuse a managed control master, accept host keys, or invoke a remote shell command. Persistent manager connections remain available for their existing connection-management use.

Supported target for this initial implementation: macOS ARM64 with a standard OpenSSH SFTP server. No OPX software is installed remotely. No external application credentials, hostname, username, or identity path are needed: pass the registered server UUID (an exact, unambiguous profile name also resolves, but UUIDs are recommended).

## Commands

```sh
opx-connect files list SERVER_ID REMOTE_PATH --json
opx-connect files stat SERVER_ID REMOTE_PATH --json
opx-connect files read SERVER_ID REMOTE_PATH                 # exact bytes to stdout
opx-connect files read SERVER_ID REMOTE_PATH --json           # UTF-8 text, up to 1 MiB
opx-connect files upload SERVER_ID LOCAL_PATH REMOTE_PATH --json
opx-connect files upload SERVER_ID LOCAL_PATH REMOTE_PATH --overwrite --json
opx-connect files download SERVER_ID REMOTE_PATH LOCAL_PATH --json
opx-connect files download SERVER_ID REMOTE_PATH LOCAL_PATH --overwrite --json
opx-connect files mkdir SERVER_ID REMOTE_PATH --json
opx-connect files delete SERVER_ID REMOTE_PATH --json
opx-connect files rename SERVER_ID SOURCE_PATH DESTINATION_PATH --json
opx-connect capabilities --json
```

Remote paths are passed as SFTP path strings, not shell expressions. Spaces, quotes, Unicode, leading hyphens and shell metacharacters are not interpolated or expanded. Paths containing NUL are rejected. Use `.` to list the authenticated user's default SFTP directory; its canonical SFTP `REALPATH` is returned. Listing includes hidden files, excludes `.` and `..`, and sorts directories, files, symlinks and other/unknown entries by type and then name. Lists are bounded to 10,000 entries and 16 MiB estimated metadata; an over-limit listing fails rather than returning a partial result.

JSON filenames and paths must be UTF-8. The server's non-UTF-8 names are not rewritten: a listing containing such an entry fails explicitly with `REMOTE_PATH_INVALID`. SFTP v3 metadata is returned only when present: `type` can be `file`, `directory`, `symlink`, `other` or `unknown`; size, UTC modification time and permission mode may be null. `stat` uses SFTP `LSTAT` and therefore reports the selected symlink itself. Directory enumeration reports SFTP entry attributes. Opening/reading/downloading a symlink follows it according to normal SFTP server behavior; recursive traversal is not implemented. The API accesses everything permitted to the registered remote account and is not a sandbox or sharing-permission system.

## Responses and streaming

All JSON commands use the established response envelope:

```json
{"schema_version":1,"command":"files list","ok":true,"data":{"server_id":"…","path":"/home/user","connection_mode":"direct","entries":[]},"error":null}
```

Failure has `ok:false`, `data:null` and `error:{"code":"…","message":"…"}` and returns a nonzero exit status. List entries include `name`, `path`, `type`, `size_bytes` and `modified_at`. Stat includes `server_id`, `path`, metadata, `permissions` when SFTP supplied a mode, and `connection_mode:"direct"`. Read JSON returns `path`, actual `size_bytes`, `encoding:"utf-8"`, `content`, and direct connection mode. Upload/download success includes server UUID, local and remote paths, bytes acknowledged/transferred, `duration_ms`, and direct mode. `capabilities --json` reports `file_access.available`, protocol `sftp`, API version 1, `managed_reuse:false`, the operations actually implemented, and `transfer_progress:false`.

Raw `files read` writes only remote file bytes to stdout, including binary data; progress and JSON wrappers are not written there. Errors go to stderr. If streaming fails after bytes were emitted, stdout may contain a partial file; the caller must discard it. JSON text reads are bounded to 1 MiB while data is read, not just by a preliminary stat. Oversized files return `FILE_TOO_LARGE_FOR_JSON`; invalid UTF-8 returns `FILE_NOT_UTF8`. Use raw streaming or `download` for those files.

Uploads stream in 32 KiB SFTP writes and count only successfully acknowledged bytes. By default they use the SFTP exclusive-create flag, so an existing remote path is not truncated or overwritten; the no-overwrite decision is enforced by the server, not a pre-check. An SFTP server may report generic failure for an exclusive-create collision; OPX probes the path to provide `REMOTE_FILE_ALREADY_EXISTS` when observable. Explicit `--overwrite` uses direct SFTP create/truncate. Remote temporary-file rename is not yet implemented, so upload replacement is not atomic, a failed upload may leave a partial remote file, and interrupted uploads are not automatically replayed or cleaned up. OPX never deletes an unrelated remote file.

Downloads stream to an operation-owned temporary file in the destination directory, verify available remote size against bytes received, then finalize only after successful SFTP close. Without `--overwrite`, a no-clobber filesystem operation rejects any existing destination, including a symlink. With `--overwrite`, the temporary file is atomically renamed over the destination where the local filesystem supports it; an existing destination symlink itself is replaced, not followed. Failed downloads discard their temporary file and preserve pre-existing destinations. No remote disk durability is promised.

A SFTP protocol response that makes no progress is bounded by a 30-second response timeout; SSH connection establishment is bounded by OpenSSH's configured 10-second connect timeout, and subsystem negotiation has a 15-second bound. There is no fixed total transfer deadline. Terminating the OPX subprocess closes/kills its SSH child and ends the session; a remote partial upload may remain as described above. There is no transfer-progress mode in v1. File bytes are never routed through manager status IPC or retained in the manager.

## Authentication and errors

Before each operation, OPX resolves the registered UUID/name, validates any explicitly selected identity reference, and requires the saved approved host-key fingerprint to still match approved local `known_hosts` material. Native OpenSSH runs with its user config disabled, strict host checking, the selected identity enforcement already used by OPX, public-key-only batch authentication, no forwarding/proxy, and no ControlMaster attachment. Unknown/changed host keys are not accepted or replaced. Password/passphrase prompts are disabled; unlock a protected selected key in the existing SSH agent before invoking the API. Authentication and file operations run as the registered remote user. Access denied by remote filesystem permissions is not bypassed.

Implemented error families include `SERVER_NOT_FOUND`, `SERVER_AMBIGUOUS`, `HOST_KEY_UNTRUSTED`, `HOST_KEY_CHANGED`, `SSH_NOT_AVAILABLE`, `AUTHENTICATION_FAILED`, `REMOTE_FILE_NOT_FOUND`, `REMOTE_PERMISSION_DENIED`, `REMOTE_FILE_ALREADY_EXISTS`, `REMOTE_DIRECTORY_NOT_EMPTY`, `REMOTE_NOT_A_FILE`, `REMOTE_NOT_A_DIRECTORY`, `REMOTE_PATH_INVALID`, `LOCAL_FILE_NOT_FOUND`, `LOCAL_FILE_ALREADY_EXISTS`, `LOCAL_PATH_INVALID`, `LOCAL_PERMISSION_DENIED`, `SFTP_UNAVAILABLE`, `SFTP_PROTOCOL_ERROR`, `TRANSFER_INTERRUPTED`, `TRANSFER_TIMEOUT`, `TRANSFER_INCOMPLETE`, `FILE_TOO_LARGE_FOR_JSON`, `FILE_NOT_UTF8`, `FILE_OPERATION_LIMIT`, and `FILE_OPERATION_UNSUPPORTED`. Unknown remote SFTP failure statuses remain a protocol error rather than being falsely classified as a specific filesystem error. Error messages contain no credentials or private-key content.

## JavaScript integration

Resolve and trust the installed executable path once, and use `execFile` (argument arrays), never a shell command string. Parse stdout only for JSON commands. For large files/raw reads, use streaming child-process APIs rather than `execFile` buffering.

```javascript
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const exec = promisify(execFile);
const opxBinary = "/absolute/path/to/opx-connect";

async function opxJson(args) {
  try {
    const { stdout } = await exec(opxBinary, [...args, "--json"], {
      encoding: "utf8",
      maxBuffer: 8 * 1024 * 1024
    });
    const response = JSON.parse(stdout);
    if (!response.ok) {
      const error = new Error(response.error?.message ?? "OPX operation failed");
      error.code = response.error?.code;
      throw error;
    }
    return response.data;
  } catch (error) {
    if (typeof error.stdout === "string") {
      try {
        const response = JSON.parse(error.stdout);
        if (response.error) {
          const opxError = new Error(response.error.message);
          opxError.code = response.error.code;
          throw opxError;
        }
      } catch (parseOrOpxError) {
        if (parseOrOpxError.code) throw parseOrOpxError;
      }
    }
    throw error;
  }
}

async function listServers() {
  return (await opxJson(["list"])).servers;
}

async function managerStatus() {
  return opxJson(["daemon", "status"]);
}

async function listDirectory(serverId, remotePath = ".") {
  return opxJson(["files", "list", serverId, remotePath]);
}

async function uploadFile(serverId, localPath, remotePath) {
  return opxJson(["files", "upload", serverId, localPath, remotePath]);
}
```

`list --json` returns registered profiles. `daemon status --json` reports current manager connection state; an application can use `connect SERVER_ID` when a persistent managed connection is desired. File commands currently establish their own direct SFTP session whether or not a manager connection exists. A future Tauri client should invoke OPX through a narrow Rust backend API, not expose unrestricted shell execution to its frontend.

## Current limitations

SFTP managed connection reuse, atomic remote upload finalization, progress events, recursive directory operations, permission editing and arbitrary remote command execution are not implemented. `files delete` removes one file or symbolic link, or removes an empty directory; it never recursively deletes and protects the SFTP root and account home directory. `files rename` checks that the destination does not exist before using the SFTP v3 rename request, and refuses directory moves into the item itself or a descendant. SFTP v3 has no atomic no-replace rename primitive, so a separate client could create the destination between the check and rename; do not use rename where that race would be unacceptable. Both operations run with the registered account's normal filesystem permissions. File operations do not auto-create parent directories and do not prompt for credentials. Remote upload failures/cancellation can leave partial files. The initial API intentionally does not expose a separate authentication mechanism or public network listener.

## Rebuild, install, and personal smoke test

From the repository root, build and install the current-user executable (the installer preserves existing profiles, keys, trust and configuration, and reconciles the saved macOS LaunchAgent preference):

```sh
cargo build --locked --release -p opx-connect
binary="$PWD/target/release/opx-connect"
digest=$(shasum -a 256 < "$binary")
bash installers/install.sh --version 0.1.0 --binary "$binary" --sha256 "${digest%% *}"
```

Open a new terminal, run `opx-connect list --json`, and copy a registered, verified server UUID. This five-minute smoke test creates a uniquely named directory relative to the SFTP user's default directory and leaves it in place so it cannot overwrite or remove existing remote data:

```sh
SERVER_ID='paste-registered-server-uuid-here'
REMOTE_DIR="opx-file-test-$(uuidgen | tr '[:upper:]' '[:lower:]')"
LOCAL_DIR=$(mktemp -d)
LOCAL_FILE="$LOCAL_DIR/source.txt"
DOWNLOADED="$LOCAL_DIR/downloaded.txt"
trap 'rm -rf "$LOCAL_DIR"' EXIT
printf 'OPX Connect SFTP check %s\n' "$(date -u +%FT%TZ)" > "$LOCAL_FILE"
opx-connect files list "$SERVER_ID" . --json
opx-connect files mkdir "$SERVER_ID" "$REMOTE_DIR" --json
opx-connect files upload "$SERVER_ID" "$LOCAL_FILE" "$REMOTE_DIR/test.txt" --json
opx-connect files read "$SERVER_ID" "$REMOTE_DIR/test.txt" --json
opx-connect files download "$SERVER_ID" "$REMOTE_DIR/test.txt" "$DOWNLOADED" --json
cmp "$LOCAL_FILE" "$DOWNLOADED" && echo 'File contents match.'
```

If authentication reports that a protected key cannot be used noninteractively, unlock the registered key through the existing SSH agent and retry. Never approve a host-key change merely to make file access proceed.
