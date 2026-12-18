#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist
dir=$(mktemp -d)
name=eadroma-vault-linux-x86_64
mkdir "$dir/$name"
cp target/release/eadroma-vault packaging/{eadroma-vault.desktop,install.sh,eadroma-unseal,biometric.sh,io.github.eadroma.Vault.policy} README.md "$dir/$name/"
strip "$dir/$name/eadroma-vault"
tar -C "$dir" -czf "dist/$name.tar.gz" "$name"
cd dist
sha256sum "$name.tar.gz" > SHA256SUMS
