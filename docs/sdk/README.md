# OPX Connect SDK v0.2.0

## Implementation and completion report

The v0.2.0 SDK implementation is present in the local Rust crate at [`sdk/rust/opx-connect-sdk`](../../sdk/rust/opx-connect-sdk) and the private TypeScript package [`@atia-studios/opx-connect`](../../sdk/typescript). Both artifacts use version `0.2.0`; the Rust crate remains `publish = false` and is consumed from immutable Git revisions, while TypeScript is configured for GitHub Packages. No consuming application is changed by this release scaffold.

The v0.2.0 implementation adds optional verified staged transfers with byte progress and cooperative cancellation, SHA-256 verification, no-overwrite finalization, and storage-root-scoped operations to the existing CLI engine. Existing v0.1-compatible APIs remain available; v0.1 engines return explicit unsupported-capability errors for v0.2-only methods. See the [API reference](api-reference.md) for details and limitations.

Distribution scaffolding is complete locally:

- Rust consumer examples pin the repository to a full 40-character commit SHA rather than a checkout-relative path.
- TypeScript package metadata targets the repository owner's `@atia-studios` GitHub Packages scope. CI builds and packs it without publishing.
- `.github/workflows/publish-sdk.yml` is limited to an explicit `sdk-v*` tag push or manual dispatch against a tag, validates the tag/package version and owner scope, then uses the workflow `GITHUB_TOKEN` only for the publish step.
- The repository owner must still configure immutable SDK tag rules and GitHub Packages access/permissions. See [release and owner setup](releasing.md).

## Consumer dependencies

Rust consumers should copy the pinned `git` dependency from [`examples/sdk-rust/Cargo.toml`](../../examples/sdk-rust/Cargo.toml) and update its SHA only to a reviewed release commit. Do not replace it with a branch or movable tag.

Node.js consumers install the private v0.2.0 package from GitHub Packages after completing the [registry authentication and repository-access setup](releasing.md):

```sh
npm install @atia-studios/opx-connect@0.2.0 --registry=https://npm.pkg.github.com
```

The SDK is Node/native-adapter oriented, not a browser SDK. Start with [Getting started](getting-started.md). Other references: [API reference](api-reference.md), [application storage](application-storage.md), [agent integration handover](AGENT_INTEGRATION.md), [error codes](errors.md), [security model](security.md), [OPX Business integration](opx-business-integration.md), and the [release verification report](release-verification.md).

## Validation status

The release workflow was not dispatched and no package was published or tag created during this work. Exact local validation commands/results, large-transfer measurements, compatibility pins, pending limitations, and owner actions are recorded in the [release verification report](release-verification.md), kept separate from publication.
