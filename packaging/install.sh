#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
install -Dm755 eadroma-vault "$HOME/.local/bin/eadroma-vault"
install -Dm644 eadroma-vault.desktop "$HOME/.local/share/applications/eadroma-vault.desktop"
