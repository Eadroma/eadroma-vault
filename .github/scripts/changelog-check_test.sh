#!/usr/bin/env bash
# Teste changelog-check.sh : seul le corps de PR (BODY) varie. Dossier temporaire, ni réseau ni GitHub.
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "ÉCHEC : $*" >&2; exit 1; }

script="$src/changelog-check.sh"
template=$(<"$src/../pull_request_template.md")
absent='::error title=Changelog::Section « ## Changelog » absente.'
empty='::error title=Changelog::Section « ## Changelog » vide.'
too_long='::error title=Changelog::Section « ## Changelog » trop longue'
cases=0

# Lance le script avec le seul BODY (non défini si aucun argument), depuis le dossier temporaire.
check() {
  code=0
  out=$(cd "$work" && env -i PATH="$PATH" ${1+"BODY=$1"} bash "$script" 2>&1) || code=$?
  cases=$((cases + 1))
}
rejects() { # $1 = cas, $2 = message attendu, $3 = corps (facultatif)
  check "${@:3}"
  [[ $code -eq 1 ]] || fail "$1 : code 1 attendu, reçu $code"
  [[ $out == *"$2"* ]] || fail "$1 : « $2 » attendu, reçu : $out"
  [[ $out == *'Aucun changement visible'* ]] || fail "$1 : le message doit dire quoi écrire"
}
accepts() { # $1 = cas, $2 = corps
  check "$2"
  [[ $code -eq 0 && $out == *valide* ]] || fail "$1 : succès attendu, reçu $code : $out"
}
repeat() { local s; printf -v s '%*s' "$2" ''; printf '%s' "${s// /$1}"; } # $1 = caractère, $2 = nombre
crlf() { printf '%s' "${1//$'\n'/$'\r\n'}"; }

# 1. Section absente.
rejects 'corps non défini' "$absent"
rejects 'corps vide' "$absent" ''
rejects 'autres sections seulement' "$absent" $'## Quoi\nUn correctif.\n\n## Tests\nVerts.'
rejects 'autre niveau de titre' "$absent" $'### Changelog\nUn correctif.'
rejects 'titre qui commence pareil' "$absent" $'## Changelog technique\nUn correctif.'
rejects 'titre dans un bloc de code' "$absent" $'    ## Changelog\nUn correctif.'
rejects 'espace insécable après le titre' "$absent" $'## Changelog\xc2\xa0\nUn correctif.'
rejects 'section entière en commentaire' "$absent" $'<!--\n## Changelog\nUn correctif.\n-->'
rejects 'message exact' 'écrivez exactement « ## Changelog » seul sur une ligne' $'## Changelogs\nX'
# Choix : Markdown accepte une tabulation après « ## », pas ce contrôle (même règle que discord-assistant).
rejects 'tabulation entre ## et Changelog' "$absent" $'##\tChangelog\nUn correctif.'

# 2. Section vide.
rejects 'rien après le titre' "$empty" '## Changelog'
rejects 'lignes vides' "$empty" $'## Changelog\n\n  \n\t\n## Tests\nVerts.'
rejects 'ponctuation seule' "$empty" $'## Changelog\n-\n\n---'
rejects 'modèle non rempli' "$empty" "$template"
rejects 'modèle non rempli, en CRLF' "$empty" "$(crlf "$template")"
rejects 'commentaire sur plusieurs lignes' "$empty" $'## Changelog\n<!-- aide\n\n## Titre\nsuite -->\n## Tests\nOk'
rejects 'commentaire multiligne en CRLF' "$empty" $'## Changelog\r\n<!-- aide\r\nsuite\r\n-->\r\n## Tests\r\nOk'
rejects 'commentaire jamais fermé' "$empty" $'## Changelog\n<!-- aide\nUn correctif.'

# 3. Section remplie.
accepts 'LF' $'## Changelog\nAucun changement visible'
accepts 'CRLF' $'## Quoi\r\nX\r\n\r\n## Changelog\r\n\r\nAucun changement visible.\r\n\r\n## Tests\r\nY'
accepts 'modèle rempli' "$template"$'\nAucun changement visible.\n'
accepts 'texte autour des commentaires' $'## Changelog\n<!-- a --> Le coffre <!-- b\nc --> s’ouvre.'
accepts '« <!-- » cité avant la section' $'## Quoi\nGère `<!--`.\n\n## Changelog\nLe coffre s’ouvre.'

# 4. Titre tolérant : casse, espaces en fin de ligne, 3 au plus en début.
for title in '## changelog' '## CHANGELOG' '  ## Changelog  ' $'   ##  ChangeLog\t'; do
  accepts "titre « $title »" $'## Quoi\nX\n\n'"$title"$'\nLe coffre s’ouvre.'
  rejects "titre « $title », section vide" "$empty" "$title"$'\n\n  ## Tests\nVerts.'
done

# 5. Les lignes d'attribution ne remplissent pas la section et ne comptent pas dans la longueur.
for line in '🤖 Generated with [Claude Code](https://claude.com/claude-code)' \
  'Co-Authored-By: Exemple <exemple@example.com>' 'Co-authored-by: Exemple <exemple@example.com>'; do
  rejects "attribution seule : $line" "$empty" $'## Changelog\n\n'"$line"$'\n'
  rejects "modèle et attribution, en CRLF : $line" "$empty" "$(crlf "$template"$'\n'"$line")"
  accepts "texte et attribution : $line" $'## Changelog\nLe coffre s’ouvre.\n\n'"$line"$'\n'
  accepts "300 caractères et attribution : $line" $'## Changelog\n'"$(repeat a 300)"$'\n\n'"$line"
done

# 6. 300 caractères au plus, accents compris, sans compter le reste du corps.
other=$(repeat x 400)
accepts '300 caractères' $'## Quoi\n'"$other"$'\n## Changelog\n<!-- '"$other"$' -->\n'"$(repeat é 300)"$'\r\n## Tests\n'"$other"
rejects '301 caractères' "$too_long : 301 caractères, 300 au plus." $'## Changelog\n'"$(repeat é 301)"
rejects '301 caractères sur deux lignes' "$too_long" $'## Changelog\n'"$(repeat a 150)"$'\n'"$(repeat b 150)"

# 7. Le corps n'est ni exécuté, ni réaffiché.
hostile=$(cat <<'FIN'
$(touch pwned) `touch pwned` "; touch pwned; " ${HOME} ' \ *
::error::pirate
FIN
)
accepts 'corps hostile' $'## Changelog\n'"$hostile"
for body in "$hostile" $'## Changelog\n'"$hostile" $'## Changelog\n'"$(repeat a 300)$hostile"; do
  check "$body"
  [[ $out != *pirate* && $out != *touch* ]] || fail "le corps ne doit pas être réaffiché : $out"
done
[[ ! -e "$work/pwned" ]] || fail "le corps ne doit pas être exécuté"

echo "changelog-check.sh : $cases cas OK"
