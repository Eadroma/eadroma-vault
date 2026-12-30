#!/usr/bin/env bash
# Teste « seal », « open » et « forget » d'eadroma-unseal sur une copie : dossier temporaire,
# systemd-creds factice. Ni root, ni Polkit, ni TPM.
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "ÉCHEC : $*" >&2; exit 1; }

mkdir "$work/bin" "$work/sealed"
printf '#!/bin/sh\necho appel >>"%s/calls"\necho secret-factice\n' "$work" >"$work/bin/systemd-creds"
chmod +x "$work/bin/systemd-creds"
sed -e "s|^export PATH=/usr/bin\$|export PATH=$work/bin:/usr/bin|" \
  -e "s|^dir=/var/lib/eadroma-vault\$|dir=$work/sealed|" \
  -e "s|\\\$EUID == 0|0 == 0|" "$src/eadroma-unseal" >"$work/helper"
grep -qF "export PATH=$work/bin:" "$work/helper" || fail "PATH non remplacé"
grep -qxF "dir=$work/sealed" "$work/helper" || fail "dossier non remplacé"
grep -qF '0 == 0' "$work/helper" || fail "contrôle root non remplacé"
helper() { code=0; out=$(PKEXEC_UID=1000 bash -p "$work/helper" "$1") || code=$?; }

# 1. Copie absente : code 66, systemd-creds n'est pas appelé.
helper open
[[ $code -eq 66 && -z $out ]] || fail "copie absente : code 66 attendu, reçu $code"
[[ ! -e "$work/calls" ]] || fail "copie absente : systemd-creds ne doit pas être appelé"

# 2. Copie d'un autre compte : toujours absente pour celui-ci.
touch "$work/sealed/vault-1001"
helper open
[[ $code -eq 66 ]] || fail "copie d'un autre compte : code 66 attendu, reçu $code"

# 3. Copie présente : systemd-creds la déchiffre.
touch "$work/sealed/vault-1000"
helper open
[[ $code -eq 0 && $out == secret-factice ]] || fail "copie présente : secret attendu"

# 4. Échec du déchiffrement : ce n'est pas une copie absente.
printf '#!/bin/sh\nexit 1\n' >"$work/bin/systemd-creds"
helper open
[[ $code -eq 1 ]] || fail "déchiffrement impossible : code 1 attendu, reçu $code"

# 5. « forget » n'efface que la copie du compte, et réussit aussi sans copie.
helper forget
[[ $code -eq 0 && ! -e "$work/sealed/vault-1000" && -e "$work/sealed/vault-1001" ]] || fail "forget"
helper forget
[[ $code -eq 0 ]] || fail "forget sans copie : succès attendu"

# 6. Lien symbolique cassé : vu comme absent par « open », retiré par « forget ».
rm -f "$work/calls"
printf '#!/bin/sh\necho appel >>"%s/calls"\n' "$work" >"$work/bin/systemd-creds"
ln -s "$work/nulle-part" "$work/sealed/vault-1000"
helper open
[[ $code -eq 66 && ! -e "$work/calls" ]] || fail "lien cassé : code 66 attendu, reçu $code"
helper forget
[[ $code -eq 0 && ! -L "$work/sealed/vault-1000" ]] || fail "lien cassé : « forget » doit le retirer"

# 7. « seal » sans copie existante : la recrée, et « open » la rend (réassociation).
# « install -o root » demande root : remplacé par un simple mkdir.
cat >"$work/bin/install" <<'SH'
#!/bin/sh
for d; do :; done
mkdir -p "$d"
SH
cat >"$work/bin/systemd-creds" <<'SH'
#!/bin/sh
if [ "$1" = encrypt ]; then cat; else cat "$3"; fi
SH
chmod +x "$work/bin/install"
code=0; printf 'secret-factice-2' | PKEXEC_UID=1000 bash -p "$work/helper" seal || code=$?
[[ $code -eq 0 && -s "$work/sealed/vault-1000" ]] || fail "seal : copie attendue, code $code"
helper open
[[ $code -eq 0 && $out == secret-factice-2 ]] || fail "seal puis open : secret attendu"

echo "eadroma-unseal : 7 cas OK"
