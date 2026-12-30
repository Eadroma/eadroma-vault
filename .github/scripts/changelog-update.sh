#!/usr/bin/env bash
# Ajoute à CHANGELOG.md la phrase « ## Changelog » de la PR fusionnée par le commit SHA, puis pousse sur main.
# Entrées : REPO (propriétaire/nom), SHA, GH_TOKEN (lecture de la PR), PUSH_TOKEN (push seulement).
# Titre et corps de PR sont des textes de tiers : jamais évalués, jamais affichés (une ligne « ::… »
# serait une commande du runner).
set -euo pipefail
export LC_ALL=C.UTF-8

readonly FILE=CHANGELOG.md TRIES=3
check=$(dirname "$0")/changelog-check.sh

fail() {
  echo "::error title=Changelog::$1"
  exit 1
}
nothing() {
  echo "::notice title=Changelog::$1 Rien n’est écrit."
  exit 0
}

[[ -f $check ]] || fail "$check est introuvable."
[[ -f $FILE ]] || fail "$FILE est introuvable."

# Vaut pour un squash comme pour un merge commit. Second essai : l'API peut suivre la fusion avec un peu de retard.
pr=''
for delay in 0 10; do
  sleep "$delay"
  pulls=$(gh api "repos/$REPO/commits/$SHA/pulls")
  pr=$(jq --arg sha "$SHA" 'map(select(.merged_at != null and .merge_commit_sha == $sha))[0] // empty' <<<"$pulls")
  [[ -z $pr ]] || break
done
[[ -n $pr ]] || nothing "Aucune PR fusionnée par le commit $SHA (push direct ?)."

number=$(jq -r '.number' <<<"$pr")
title=$(jq -r '.title' <<<"$pr")
body=$(jq -r '.body // ""' <<<"$pr")

# Même extraction que le contrôle des PR : son script est chargé tel quel dans un sous-shell, où il laisse
# la section dans « text », ou s'arrête si elle est absente, vide ou trop longue.
# shellcheck source=/dev/null
section=$(export BODY=$body && source "$check" >/dev/null && printf '%s' "${text?}") ||
  nothing "PR #$number : section « ## Changelog » absente, vide ou trop longue."

# Une seule ligne, sans caractère de contrôle ni puce en début de ligne.
phrase=''
while IFS= read -r line; do
  [[ $line =~ ^[-*+][[:space:]]+(.*)$ ]] && line=${BASH_REMATCH[1]}
  phrase+=${phrase:+ }${line//[[:cntrl:]]/ }
done <<<"$section"

[[ ! ${phrase,,} =~ ^aucun\ changement\ visible[[:space:][:punct:]]*$ ]] ||
  nothing "PR #$number : aucun changement visible."

# Type du titre : « feat: », « fix(ui)!: », « Fix : ».
readonly TYPE='^(feat|fix)(\([^)]*\))?!?[[:space:]]*:'
rubric=Modifié
if [[ ${title,,} =~ $TYPE ]]; then
  case ${BASH_REMATCH[1]} in
    feat) rubric=Ajouté ;;
    fix) rubric=Corrigé ;;
  esac
fi

link="([#$number](https://github.com/$REPO/pull/$number))"
mapfile -t lines <$FILE

# Fin de la rubrique, dans « Non publié » seulement : les versions publiées ont les mêmes rubriques.
in_unreleased=false
in_rubric=false
last=-1
for i in "${!lines[@]}"; do
  line=${lines[i]}
  # Workflow relancé à la main : la ligne est déjà là.
  [[ $line != "- "*" $link" ]] || nothing "PR #$number : déjà dans $FILE."
  case $line in
    '## [Non publié]'*) in_unreleased=true in_rubric=false ;;
    '## '*) in_unreleased=false in_rubric=false ;;
    '### '*) [[ $line == "### $rubric" ]] && in_rubric=$in_unreleased || in_rubric=false ;;
  esac
  if $in_rubric && [[ -n $line ]]; then last=$i; fi
done
((last >= 0)) || fail "$FILE : rubrique « ### $rubric » absente sous « ## [Non publié] ». Ajoutez-la, puis relancez ce workflow."

{
  printf '%s\n' "${lines[@]:0:last+1}"
  [[ ${lines[last]} != '### '* ]] || echo
  printf '%s\n' "- $phrase $link"
  ((last + 1 == ${#lines[@]})) || printf '%s\n' "${lines[@]:last+1}"
} >$FILE

export GIT_AUTHOR_NAME='github-actions[bot]' GIT_AUTHOR_EMAIL='41898282+github-actions[bot]@users.noreply.github.com'
export GIT_COMMITTER_NAME=$GIT_AUTHOR_NAME GIT_COMMITTER_EMAIL=$GIT_AUTHOR_EMAIL
# gh sert le jeton à git : il n'apparaît ni dans une commande, ni dans une URL, ni dans .git/config.
remote() { GH_TOKEN=$PUSH_TOKEN git -c credential.helper= -c credential.helper='!gh auth git-credential' "$@"; }

base=$(git rev-parse HEAD)
git add --all
git commit --quiet -m "chore(changelog): #$number [skip ci]"

for ((try = 1; ; try++)); do
  # Le jeton de l'App passe outre le ruleset de main : rien d'autre que CHANGELOG.md ne doit partir.
  [[ $(git diff --name-only "$base" HEAD) == "$FILE" ]] ||
    fail "Le commit touche autre chose que $FILE. Rien n’est poussé."
  if remote push --quiet origin HEAD:main; then
    echo "PR #$number : ajoutée à $FILE, sous « $rubric »."
    exit 0
  fi
  ((try < TRIES)) || break
  # main a bougé : rejoue le commit sur sa nouvelle tête.
  remote pull --quiet --rebase origin main ||
    fail "PR #$number : impossible de rejouer la ligne sur main. Rien n’est poussé ; relancez ce workflow."
  base=$(git rev-parse FETCH_HEAD)
done
fail "PR #$number : push refusé $TRIES fois, rien n’est poussé. Si main a un ruleset, il faut la variable de dépôt CHANGELOG_APP_CLIENT_ID, la clé de l’App dans l’environnement changelog et l’App en exception du ruleset."
