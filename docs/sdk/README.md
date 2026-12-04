# OPX Connect SDK v0.2.0

Implementation: local Rust SDK at [`sdk/rust/opx-connect-sdk`](../../sdk/rust/opx-connect-sdk) and TypeScript package at [`sdk/typescript`](../../sdk/typescript). Both SDK artifacts are version `0.2.0` and remain unpublished; consuming applications are not changed. v0.2 adds optional verified staged transfers with progress/cancellation and storage-root-scoped file operations to the existing CLI engine. The v0.1 methods and CLI file API remain available; v0.1 engines return explicit unsupported-capability errors from v0.2-only methods.

Start with [Getting started](getting-started.md). Other references: [API reference](api-reference.md), [application storage](application-storage.md), [error codes](errors.md), [security model](security.md), and [OPX Business integration](opx-business-integration.md).

Local dependency setup:

```toml
# Cargo.toml, path relative to the consuming Rust app
opx-connect-sdk = { path = "../../sdk/rust/opx-connect-sdk" }
```

```sh
# From a trusted Node.js app directory
npm install ../../sdk/typescript
```

Build package JavaScript/types before consuming the TypeScript local package: `cd sdk/typescript && npm install && npm run build`. No npm or crates.io publication is part of this milestone. For Rust: `cargo check -p opx-connect-sdk`; example: `cargo run --manifest-path examples/sdk-rust/Cargo.toml`.
