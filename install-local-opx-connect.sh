#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$repo_root"

binary="$PWD/target/release/opx-connect"
if [[ ! -f "$binary" ]]; then
    printf 'Release binary not found: %s\nBuild it first with: cargo build --locked --release -p opx-connect\n' "$binary" >&2
    exit 1
fi

digest=$(shasum -a 256 < "$binary")
bash installers/install.sh --version 0.1.0 --binary "$binary" --sha256 "${digest%% *}"
