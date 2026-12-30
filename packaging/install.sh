#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
install -Dm755 eadroma-vault "$HOME/.local/bin/eadroma-vault"

dest="$HOME/.local/share/applications/eadroma-vault.desktop"
new=$(mktemp)
trap 'rm -f "$new"' EXIT
if command -v omarchy-shell >/dev/null; then
  # Omarchy : ferme le coffre quand la session est verrouillée (voir README).
  sed 's|^Exec=eadroma-vault$|Exec=env EADROMA_OMARCHY=1 eadroma-vault|' eadroma-vault.desktop >"$new"
else
  cp eadroma-vault.desktop "$new"
fi

if [[ -f "$dest" ]] && ! cmp -s "$new" "$dest"; then
  backup="$dest.bak"
  [[ -e "$backup" ]] && backup="$dest.$(date +%Y%m%d-%H%M%S).bak"
  cp -p "$dest" "$backup"
  echo "Lanceur existant différent, sauvegardé dans $backup" >&2
fi
install -Dm644 "$new" "$dest"
