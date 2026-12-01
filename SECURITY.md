# Security

Report suspected vulnerabilities privately to the repository owner through an established private channel. No official public reporting endpoint exists yet. Include the version, OS and redacted reproduction steps. Do not submit actual config files, credentials or keys.

Phase 1.1 has no network client, listener, telemetry, update job, SSH invocation or service. `doctor` looks for named utilities on PATH, not key material. Configuration is data, never a source of commands. Errors do not echo malformed JSON. Diagnostic output includes local paths: redact it before sharing.

Use an ordinary OS account and its real, private local home. The OS, user profile, its ancestors, local shell, PATH utilities, installer bundle and independently supplied expected hash are trust anchors. The scripts aren't a sandbox against code already running as the same user or an administrator. Do not run them concurrently with manual profile edits, permission changes or an untrusted program modifying your home. Do not install into network shares or a shared writable profile.

Installer hashes are for the **extracted executable**, not just the archive. Hashing a download and passing its own digest is not verification of its origin. Use a trusted local build or a version/target digest authenticated through a separate owner-controlled channel. The build workflow creates review artifacts, not signed releases. No public install URL, signing key or automated release process has been established.
