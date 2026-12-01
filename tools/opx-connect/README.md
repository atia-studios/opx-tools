# OPX Connect 0.1.0

OPX Connect provides guided, locally persisted server onboarding and management using native OpenSSH and existing local public-key credentials. Verified profiles are stored in the private per-user OPX registry; the dashboard shows cached server facts, supports connection tests/refreshes, safe profile editing/removal, and a verified interactive SSH terminal. It never stores private keys or passwords and does not modify remote systems. SSH key management and permanent background connections are not implemented.

Build from the workspace root with `cargo build --locked --release -p opx-connect`. Run `opx-connect` to open onboarding or the dashboard, `opx-connect add` to add a server, or `opx-connect test --host HOST --username USER --port 22` to perform an unregistered direct endpoint test.

See [installation and personal acceptance](../../docs/opx-connect/installation.md), [CLI contract](../../docs/opx-connect/cli-contract.md), [configuration](../../docs/opx-connect/configuration.md), [architecture](../../docs/opx-connect/architecture.md) and [verification status](../../docs/opx-connect/verification.md). Automated SSH coverage is mocked and uses isolated temporary homes; no real SSH server was contacted for Phase 1.3 verification.
