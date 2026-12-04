# SDK security model

OPX Connect remains the local source of truth for server registration, identity references, approved SSH host keys, direct SFTP and background manager connections. The SDK invokes fixed CLI argument arrays and validates CLI JSON schema version 1 and capabilities before use. It does not read private keys, copy the server registry, accept changed host keys, invoke remote shell commands, use an external backend, download binaries or open network listeners.

Automatic discovery checks the OPX user installation (`~/.opx/bin/opx-connect`), documented macOS locations and safe PATH candidates. The binary must identify as `opx-connect` and pass capabilities validation. Automatic candidates in the system temp directory or with unsafe ownership/write permissions are ignored. An explicitly supplied path is the application's deliberate selection and is validated by execution/capabilities; do not accept an untrusted path from remote input.

Captured JSON output is bounded at 24 MiB and diagnostics at 64 KiB in Rust; the Node adapter bounds captured output and uses process timeouts. SFTP binary data is handled by the existing CLI transfer implementation, not retained as a JSON blob. File upload/download defaults reject existing destinations. Opt-in manual overwrite retains the documented non-atomic remote upload limitation.

Application storage bindings are local convenience metadata and relative-path validation is not a sandbox. The SSH account's normal permissions remain effective; a separate local process can invoke OPX Connect directly. This release has no third-party application permission grant, server/directory allowlist, revocation, auditing or capability token. Do not describe these bindings as isolation or authorization. A real enforceable permission system requires a future native authorization boundary and is not simulated by SDK checks.

Tauri WebViews must call narrow native commands only. `TauriOpxTransport` has an allowlisted operation union; applications must not expose a generic process execution command or allow a caller to pick arbitrary operation names. The existing OPX Files backend's command allowlist is the integration reference. Tauri features absent from its registered commands remain unsupported until implemented natively.

Deferred security work: application identity/registration, user-visible authorization prompts, enforced per-app storage/server restrictions, revocation, audit trail and capability-based access. No public third-party security isolation is claimed for v0.1.
