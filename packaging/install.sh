#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
install -Dm755 eadroma-vault "$HOME/.local/bin/eadroma-vault"

dest="$HOME/.local/share/applications/eadroma-vault.desktop"
new=$(mktemp)
trap 'rm -f "$new"' EXIT
# Chemin d'installation d'Omarchy, testé aussi hors de son PATH (ssh, --noprofile).
# EADROMA_OMARCHY_SHELL ne sert qu'aux tests.
omarchy_shell=${EADROMA_OMARCHY_SHELL:-/usr/share/omarchy/bin/omarchy-shell}
if command -v omarchy-shell >/dev/null || [[ -x "$omarchy_shell" ]]; then
  # Omarchy : ferme le coffre quand la session est verrouillée (voir README).
  sed 's|^Exec=eadroma-vault$|Exec=env EADROMA_OMARCHY=1 eadroma-vault|' eadroma-vault.desktop >"$new"
  grep -qx 'Exec=env EADROMA_OMARCHY=1 eadroma-vault' "$new" || {
    echo "Ligne Exec inattendue dans eadroma-vault.desktop : lanceur non installé" >&2
    exit 1
  }
else
  cp eadroma-vault.desktop "$new"
  echo "Omarchy non détecté : lanceur sans EADROMA_OMARCHY=1" >&2
fi

if [[ -f "$dest" ]] && ! cmp -s "$new" "$dest"; then
  backup="$dest.bak"
  [[ -e "$backup" ]] && backup=$(mktemp --suffix=.bak "$dest.XXXXXX")
  cp -p "$dest" "$backup"
  echo "Lanceur existant différent, sauvegardé dans $backup" >&2
fi
install -Dm644 "$new" "$dest"
