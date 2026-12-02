# Proposed local file-access interface

## Recommendation

Extend OPX Connect's existing per-user manager IPC with a small, versioned, allowlisted file interface and provide a client library for local applications. The manager already owns the registered-server identity, host-key trust, selected-identity validation, persistent OpenSSH control master, and connection state. A future file application should delegate to those facilities rather than build authentication, trust prompts, or an independent credential store.

Use the registered server UUID for every operation. Keep server discovery, live connection status, and explicit connect requests on the manager's current request/response model. Add only these file operations:

- `sftp.list_directory(server_id, remote_path)`
- `sftp.read_file(server_id, remote_path, bounded_size)`
- `sftp.download(server_id, remote_path, local_destination)`
- `sftp.upload(server_id, local_source, remote_path)`

Implement the data plane with the platform's native OpenSSH `sftp` client in batch mode. When a verified managed control master exists, attach only through its profile- and generation-bound control path with the existing pinned host-key material and selected identity; use a fail-closed local proxy so a lost master cannot silently create another connection. Otherwise, establish an independent native OpenSSH SFTP session using the same strict trust and identity rules. The manager's existing `connect` operation can establish the persistent session first when requested.

Do not expose `ssh` command strings, shell execution, arbitrary OpenSSH options, proxy configuration, or a remote agent. The file IPC should validate UUIDs and paths, bound request and transfer sizes, keep local file access explicitly user-selected, and return structured errors/progress metadata rather than a command channel. Remote path normalization and symlink policy should be explicitly designed before implementation; do not assume lexical `..` filtering alone prevents server-side symlink traversal.

This is a proposed interface only. No file-access IPC, SFTP API, or separate application is implemented in this release.
