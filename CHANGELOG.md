# Changelog

## 0.1.0 — local evaluation (unpublished)

- OPX Connect installation, interactive and JSON CLI, versioned local files, local diagnostics and centralized terminal presentation.
- Phase 1.2 onboarding and bounded native OpenSSH verification with explicit host-key trust, existing-key authentication and read-only Linux server information.
- Phase 1.3 permanent local server profiles, locked/atomic registry updates, cached management dashboard, verified SSH terminal, connection testing/refresh, safe edits and local-only removal.
- Phase 1.3.1 synchronous prompt input and direct inherited terminal ownership for SSH sessions, explicit OpenSSH escape instructions, and accurate session-close review behavior.
- Phase 1.3.2 field-specific server editing, local-only atomic renames, and verified endpoint updates with preserved profile state on failure.
- Phase 1.4 SSH public-identity discovery, dedicated Ed25519 generation, explicit per-profile identity selection, native OpenSSH password authorization, manual provider-console authorization, and selected-key verification.
- Per-user local-binary installers, reversible PATH integration and configuration-preserving uninstallers.
- Native build/test workflows and a reusable, localhost-only Ubuntu/OpenSSH Docker fixture for Linux authorization integration testing. Docker is test-only, not an application dependency.
- Phase 1.5.1 core Unix manager stabilization: bounded private-socket IPC, full-lifetime advisory lock, authenticated readiness over the supervised native OpenSSH transport, scoped process-group guardian, per-server state, bounded concurrent connection attempts, monotonic jittered reconnect scheduling, manual disconnect and persisted pause/resume.
- Phase 1.5.2 connection reuse: profile-signature and random-entry-epoch-bound OpenSSH control sockets; reuse for registered-server test and information refresh; explicit fresh-authentication option and mode metadata; fail-closed reuse-only attachment; two-server fixture with independent runtime host keys. Interactive shells use independent direct SSH so native OpenSSH owns terminal input/output. Real OpenSSH evidence and measured local-fixture operation counts/latencies are in `docs/opx-connect/verification.md`.
- Phase 1.5.3 terminal dashboard: snapshot-based manager/server states, individual server controls, automatic connection/reconnection and keepalive preferences, manager start/stop/pause/resume, and bounded in-memory recent events. The macOS installer now reconciles a current-user LaunchAgent with the saved startup preference; Windows manager and Windows/Linux-client startup remain deferred. Personal server acceptance remains for the owner.
- Immediate operational documentation: installation/release verification, the proposed local SFTP file-access interface, and the deferred development backlog are documented under `docs/opx-connect/`.
