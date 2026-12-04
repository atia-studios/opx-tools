# Deferred development backlog

The immediate macOS-to-Linux operational path is prioritized. The following work remains open and is not considered completed by this release:

- Windows background manager support.
- Windows native runtime verification.
- Linux-client startup integration.
- Additional platform compatibility testing.
- OpenSSH 10 default source-penalty testing.
- Sleep/wake lifecycle edge cases.
- Comprehensive performance benchmarks.
- IPC latency optimization.
- Persistent logging and rotation.
- Additional dashboard refinements.
- Public distribution and automatic updates.
- Extended security and stress testing.
- Managed SFTP reuse after protocol/host-trust compatibility review.
- Atomic remote upload staging/finalization where server support permits.
- Transfer-progress event support for consuming applications.
- More exhaustive SFTP cancellation, stalled-transfer and server-compatibility coverage.
- Native filesystem notifications and reduced polling latency for synchronization.
- Bounded parallel synchronization jobs across multiple profiles.
- User-facing profile editing and per-profile scan-interval controls.
- Safe stale `.opx-sync-` staging-file inspection and cleanup workflow.
- Explicit conflict-copy/resolution workflow; conflicts are currently left for manual resolution.
- More filesystem-specific testing for case-folding, Unicode normalization, permissions and active-file writes.
- Cross-platform folder synchronization and managed SFTP transport reuse.
- Managed-transfer progress callbacks and cancellation support in the OPX Files Tauri adapter; it currently returns `OPX_UNSUPPORTED_OPERATION` when either is requested.

These are deferred follow-ups, not blockers for the focused macOS/Linux usage described in the installation guide. Public publication and releases remain out of scope.
