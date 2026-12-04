# OPX SDK v0.1

Implementation: local Rust SDK at [`sdk/rust/opx-connect-sdk`](../../sdk/rust/opx-connect-sdk) and TypeScript package at [`sdk/typescript`](../../sdk/typescript). The crate and npm package are both version `0.1.0` and are intentionally not published. OPX Files retains its existing subprocess integration; no migration is included in this milestone. OPX Connect's engine behavior is unchanged; narrow JSON-mode support for connection-control commands is used by the SDK.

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
