#!/usr/bin/bash
set -eu
cd "$(dirname "$0")"
install -o root -g root -Dm755 eadroma-unseal /usr/local/libexec/eadroma-unseal
install -o root -g root -Dm644 io.github.eadroma.Vault.policy /usr/share/polkit-1/actions/io.github.eadroma.Vault.policy
