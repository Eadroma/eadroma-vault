#!/usr/bin/env bash
# Teste install.sh dans un HOME et un PATH temporaires.
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "ÉCHEC : $*" >&2; exit 1; }

pkg="$work/pkg"
mkdir -p "$pkg" "$work/omarchy-bin"
cp "$src/install.sh" "$src/eadroma-vault.desktop" "$pkg/"
printf '#!/bin/sh\n' >"$pkg/eadroma-vault"
printf '#!/bin/sh\necho true\n' >"$work/omarchy-bin/omarchy-shell"
chmod +x "$work/omarchy-bin/omarchy-shell"
# PATH minimal : seuls les outils utilisés, pour que le vrai omarchy-shell
# (présent dans /usr/bin sur Omarchy) ne fausse pas le cas « sans Omarchy ».
mkdir "$work/bin"
for tool in bash cat cmp cp date dirname install mktemp rm sed; do
  ln -s "$(command -v "$tool")" "$work/bin/$tool"
done
base_path="$work/bin"

run() { # $1 = HOME, $2 = PATH
  HOME="$1" PATH="$2" bash "$pkg/install.sh" 2>"$work/stderr"
}
backups() { find "$1/.local/share/applications" -name '*.bak' | wc -l; }

# 1. Sans Omarchy : lanceur identique à celui du paquet.
h="$work/h1"
run "$h" "$base_path"
cmp -s "$src/eadroma-vault.desktop" "$h/.local/share/applications/eadroma-vault.desktop" \
  || fail "sans Omarchy, le lanceur doit être celui du paquet"
[[ -x "$h/.local/bin/eadroma-vault" ]] || fail "binaire non installé"

# 2. Avec Omarchy : EADROMA_OMARCHY=1 posé.
h="$work/h2"
run "$h" "$work/omarchy-bin:$base_path"
grep -qx 'Exec=env EADROMA_OMARCHY=1 eadroma-vault' "$h/.local/share/applications/eadroma-vault.desktop" \
  || fail "avec Omarchy, Exec doit poser EADROMA_OMARCHY=1"

# 3. Relancer avec un lanceur identique : aucune sauvegarde, aucun message.
run "$h" "$work/omarchy-bin:$base_path"
[[ $(backups "$h") -eq 0 ]] || fail "lanceur identique : pas de sauvegarde attendue"
[[ ! -s "$work/stderr" ]] || fail "lanceur identique : pas de message attendu"

# 4. Lanceur personnalisé : sauvegardé et signalé, deux fois sans écraser.
dest="$h/.local/share/applications/eadroma-vault.desktop"
echo 'perso 1' >"$dest"
run "$h" "$work/omarchy-bin:$base_path"
[[ $(cat "$dest.bak") == 'perso 1' ]] || fail "le lanceur personnalisé doit être en .bak"
grep -q "$dest.bak" "$work/stderr" || fail "la sauvegarde doit être signalée"
echo 'perso 2' >"$dest"
run "$h" "$work/omarchy-bin:$base_path"
[[ $(cat "$dest.bak") == 'perso 1' ]] || fail "un .bak existant ne doit pas être écrasé"
[[ $(backups "$h") -eq 2 ]] || fail "la seconde sauvegarde doit être horodatée"
run "$h" "$work/omarchy-bin:$base_path"
[[ $(backups "$h") -eq 2 ]] || fail "relancer ne doit pas créer de sauvegarde en plus"

echo "install.sh : 4 cas OK"
