#!/usr/bin/env bash
# Teste changelog-update.sh contre un dépôt « origin » local, avec un faux `gh`. Ni réseau ni GitHub.
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "ÉCHEC : $*" >&2; exit 1; }

readonly REPO=exemple/depot SHA=1111111111111111111111111111111111111111
cases=0
mkdir "$work/bin" "$work/home"
# Faux gh : note l'appel et le jeton reçu, puis rend la réponse préparée. Le premier appel peut être vide (API en retard).
cat >"$work/bin/gh" <<'FIN'
#!/usr/bin/env bash
echo "$GH_TOKEN $*" >>"$WORK/gh.log"
if [[ -e $WORK/late ]]; then rm "$WORK/late"; echo '[]'; else cat "$WORK/pulls.json"; fi
FIN
printf '#!/bin/sh\n' >"$work/bin/sleep"
chmod +x "$work/bin/"*

# Environnement vide : ni la config git du poste, ni sa signature des commits.
clean() {
  env -i PATH="$work/bin:$PATH" HOME="$work/home" GIT_CONFIG_NOSYSTEM=1 WORK="$work" \
    GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com "$@"
}
g() { clean git -C "$work/seed" "$@"; }

# Nouveau dépôt « origin », dont le CHANGELOG.md est celui de $1 (facultatif).
setup() {
  rm -rf "$work"/{origin,seed,run} "$work"/{gh.log,late}
  clean git init --quiet --bare --initial-branch=main "$work/origin"
  clean git init --quiet --initial-branch=main "$work/seed"
  mkdir -p "$work/seed/.github/scripts"
  cp "$src/changelog-check.sh" "$src/changelog-update.sh" "$work/seed/.github/scripts/"
  printf '%s\n' "${1:-$blank}" >"$work/seed/CHANGELOG.md"
  g add --all
  g commit --quiet -m départ
  g remote add origin "file://$work/origin"
  g push --quiet origin main
}
# Clone superficiel, comme actions/checkout.
checkout() {
  rm -rf "$work/run"
  clean git clone --quiet --depth 1 "file://$work/origin" "$work/run"
}
pr() { # $1 = numéro, $2 = titre, $3 = corps, $4 = merge_commit_sha, $5 = merged_at
  jq -n --argjson n "$1" --arg t "$2" --arg b "$3" --arg s "${4:-$SHA}" --arg m "${5-2026-01-01T00:00:00Z}" \
    '[{number: $n, title: $t, body: $b, merge_commit_sha: $s, merged_at: (if $m == "" then null else $m end)}]' >"$work/pulls.json"
}
update() { # lance le script dans le clone
  code=0
  out=$(cd "$work/run" && clean REPO=$REPO SHA=$SHA GH_TOKEN=jeton-lecture PUSH_TOKEN=jeton-push \
    bash .github/scripts/changelog-update.sh 2>&1) || code=$?
  cases=$((cases + 1))
  [[ $out != *jeton-* ]] || fail "un jeton est affiché : $out"
}
main() { clean git -C "$work/origin" show main:CHANGELOG.md; }
commits() { clean git -C "$work/origin" rev-list --count main; }
section() { printf '## Quoi\nX\n\n## Changelog\n%s\n\n## Tests\nY\n' "$1"; }
line() { printf -- '- %s ([#%s](https://github.com/%s/pull/%s))' "$1" "$2" "$REPO" "$2"; }

ok() { # $1 = cas : succès et un commit de plus sur main
  local before
  before=$(commits)
  update
  [[ $code -eq 0 && $(commits) -eq $((before + 1)) ]] || fail "$1 : une ligne poussée attendue, reçu $code : $out"
}
same() { # $1 = cas, $2 = message attendu, $3 = code attendu (0 par défaut) : main ne bouge pas
  local before
  before=$(clean git -C "$work/origin" rev-parse main)
  update
  [[ $code -eq ${3:-0} && $out == *"$2"* ]] || fail "$1 : code ${3:-0} et « $2 » attendus, reçu $code : $out"
  [[ $(clean git -C "$work/origin" rev-parse main) == "$before" ]] || fail "$1 : main ne doit pas bouger"
}
equals() { # $1 = cas, $2 = CHANGELOG.md attendu sur main
  [[ $(main) == "$2" ]] || fail "$1 : contenu inattendu :"$'\n'"$(diff <(echo "$2") <(main))"
}

blank=$'# Journal\n\n## [Non publié]\n\n### Ajouté\n\n### Modifié\n\n### Corrigé'
opens="Le coffre s’ouvre."
added=$(line "$opens" 7)

# 1. Rubrique selon le type du titre, depuis un fichier sans aucune ligne.
for title in 'feat: x' 'feat(ui): x' 'feat!: x' 'feat(ui)!: x' 'Feat : x' 'Feat(ui)!: x'; do
  setup; checkout; pr 7 "$title" "$(section "$opens")"; ok "$title"
  equals "$title" "${blank/'### Ajouté'/$'### Ajouté\n\n'"$added"}"
done
for title in 'fix: x' 'fix(2fa): x' 'FIX : x'; do
  setup; checkout; pr 7 "$title" "$(section "$opens")"; ok "$title"
  equals "$title" "$blank"$'\n\n'"$added"
done
for title in 'ci: x' 'docs(readme): x' 'sans type' 'feature: x' 'prefix: x' 'Ajout feat: x' 'refactor!: fix: x'; do
  setup; checkout; pr 7 "$title" "$(section "$opens")"; ok "$title"
  equals "$title" "${blank/'### Modifié'/$'### Modifié\n\n'"$added"}"
done

# 2. Commit : message, auteur, un seul fichier. Lecture et push ont chacun leur jeton.
[[ $(clean git -C "$work/origin" log -1 --format='%s|%an|%cn' main) == 'chore(changelog): #7 [skip ci]|github-actions[bot]|github-actions[bot]' ]] ||
  fail 'message ou auteur du commit'
[[ $(clean git -C "$work/origin" diff --name-only main~ main) == CHANGELOG.md ]] || fail 'fichiers du commit'
[[ $(<"$work/gh.log") == "jeton-lecture api repos/$REPO/commits/$SHA/pulls" ]] || fail "appels de gh : $(<"$work/gh.log")"

# 3. Les lignes suivantes vont à la fin de la rubrique ; les versions publiées ne changent pas.
published=$'\n\n## [1.0.0] - 2026-01-01\n\n### Ajouté\n\n- Ancien.\n\n### Corrigé\n\n- Ancien.'
setup "$blank$published"
for n in 1 2; do checkout; pr $n 'feat: x' "$(section "Ajout $n.")"; ok "ajout $n"; done
checkout; pr 3 'fix: x' "$(section 'Correctif.')"; ok 'correctif avant une version'
equals 'plusieurs lignes' "${blank/'### Ajouté'/$'### Ajouté\n\n'"$(line 'Ajout 1.' 1)"$'\n'"$(line 'Ajout 2.' 2)"}"$'\n\n'"$(line Correctif. 3)$published"
checkout; pr 2 'feat: x' "$(section 'Ajout 2.')"; same 'workflow relancé' 'déjà dans CHANGELOG.md'

# 4. Rien à écrire.
setup; checkout
for text in 'Aucun changement visible' 'Aucun changement visible.' 'aucun changement visible .' '- Aucun changement visible.' $'<!-- aide -->\nAucun changement visible.\n\n🤖 Generated with X'; do
  pr 7 'feat: x' "$(section "$text")"; same "« $text »" 'aucun changement visible'
done
pr 7 'feat: x' '## Quoi'; same 'section absente' 'absente, vide ou trop longue'
pr 7 'feat: x' ''; same 'corps vide' 'absente, vide ou trop longue'
jq '.[0].body = null' "$work/pulls.json" >"$work/null" && mv "$work/null" "$work/pulls.json"
same 'corps nul' 'absente, vide ou trop longue'
pr 7 'feat: x' "$(section '<!-- aide -->')"; same 'section vide' 'absente, vide ou trop longue'
echo '[]' >"$work/pulls.json"; same 'push direct' 'Aucune PR'
pr 7 'feat: x' "$(section X)" 2222; same 'PR liée au commit, mais fusionnée par un autre' 'Aucune PR'
pr 7 'feat: x' "$(section X)" "$SHA" ''; same 'PR non fusionnée' 'Aucune PR'
pr 7 'feat: x' "$(section 'Aucun changement visible, sauf sur mobile.')"; ok 'phrase qui commence pareil'
[[ $(main) == *"$(line 'Aucun changement visible, sauf sur mobile.' 7)"* ]] || fail 'phrase qui commence pareil'
setup; checkout; pr 7 'feat: x' "$(section X)"; touch "$work/late"; ok 'API en retard'

# Lignes entières de références de ticket : jamais recopiées. Mêmes cas que test/format/changelog.test.ts (discord-assistant).
for refs in 'Closes #86' 'closed #86' 'FIXES: #12' 'Fix #12, #13' 'Resolves #1, closes #2' 'Refs #3 #4,' 'Closes Eadroma/autre#4' \
  'Fixes #1, #2, #3' 'Closes #12.' 'Closes #12 ;' '- Closes #12' '* Fixes #1, #2.' $'+\tRefs #3'; do
  setup; checkout
  pr 7 'feat: x' "$(section "$refs")"; same "« $refs » seul" 'absente, vide ou trop longue'
  pr 7 'feat: x' "$(section $'Aucun changement visible.\n'"$refs")"; same "aucun changement et « $refs »" 'aucun changement visible'
  pr 7 'feat: x' "$(section "$opens"$'\n'"$refs")"; ok "phrase et « $refs »"
  equals "phrase et « $refs »" "${blank/'### Ajouté'/$'### Ajouté\n\n'"$added"}"
done
for text in 'Corrige le bug #12 du récap.' 'Closes #86 et le reste.' 'Fixes 12' '#12' 'Suite de #12' 'Closes #12a' $'Closes\xc2\xa0#12' 'Prefix #12' \
  'Closes ＃1' 'Le récap se répare seul (#12)' 'Le récap se répare seul. Closes #12' '- Corrige le bug #12.' '- #12' '-Closes #12' 'Closes #1. Closes #2'; do
  setup; checkout; pr 7 'feat: x' "$(section "$text")"; ok "« $text » gardé"
  equals "« $text » gardé" "${blank/'### Ajouté'/$'### Ajouté\n\n'"$(line "${text#- }" 7)"}" # la puce de la phrase devient celle du journal
done

# 5. Texte hostile : ni exécuté, ni affiché, une seule ligne.
hostile=$(cat <<'FIN'
- $(touch pwned) `touch pwned` "; touch pwned; "
* ${HOME} \n %s & \1 ' \
::error::pirate
FIN
)
setup; checkout
pr 7 "feat: \$(touch pwned) \`touch pwned\` \"; touch pwned"$'\n::error::pirate' "$(section "$hostile"$'\t\e[31m')"
ok 'texte hostile'
# shellcheck disable=SC2016 # texte littéral, exprès
[[ $(main) == *$'\n'"$(line '$(touch pwned) `touch pwned` "; touch pwned; " ${HOME} \n %s & \1 '\'' \ ::error::pirate  [31m' 7)"$'\n'* ]] ||
  fail "texte hostile : $(main)"
[[ $out != *pirate* && $out != *touch* ]] || fail "le texte ne doit pas être affiché : $out"
[[ -z $(find "$work" -name pwned) ]] || fail 'le texte ne doit pas être exécuté'

# Un lien Markdown est recopié tel quel, sans échappement.
linked='Voir [le guide_v2](https://example.com/guide?a=1&b=2#debut) pour la suite.'
setup; checkout; pr 7 'feat: x' "$(section "$linked")"; ok 'lien Markdown'
equals 'lien Markdown' "${blank/'### Ajouté'/$'### Ajouté\n\n'"$(line "$linked" 7)"}"

# 6. main a bougé depuis le checkout : la ligne est rejouée, l'autre changement gardé.
setup; checkout
echo autre >"$work/seed/autre"; g add autre; g commit --quiet -m autre; g push --quiet origin main
pr 7 'fix: x' "$(section "$opens")"; ok 'main a bougé'
equals 'main a bougé' "$blank"$'\n\n'"$added"
[[ $(clean git -C "$work/origin" show main:autre) == autre ]] || fail 'main a bougé : autre commit perdu'

# 7. Même ligne écrite entre-temps par une autre exécution : arrêt net, rien n'est perdu ; relancer suffit.
setup; checkout; mv "$work/run" "$work/slow"
checkout; pr 1 'feat: x' "$(section 'Un.')"; ok 'première fusion'
rm -rf "$work/run"; mv "$work/slow" "$work/run"
pr 2 'feat: x' "$(section 'Deux.')"; same 'conflit' 'relancez ce workflow' 1
checkout; ok 'conflit, relancé'
[[ $(main) == *"$(line Un. 1)"$'\n'"$(line Deux. 2)"* ]] || fail "deux lignes attendues : $(main)"

# 8. Push refusé par une règle : trois essais, puis un message clair.
setup; checkout
printf '#!/bin/sh\necho x >>"%s/pushes"\nexit 1\n' "$work" >"$work/origin/hooks/pre-receive"
chmod +x "$work/origin/hooks/pre-receive"
pr 7 'feat: x' "$(section X)"; same 'push refusé' 'push refusé 3 fois' 1
[[ $(wc -l <"$work/pushes") -eq 3 ]] || fail 'trois essais attendus'

# 9. Un autre fichier a changé, avant le commit ou pendant : rien n'est poussé.
setup; checkout; pr 7 'feat: x' "$(section X)"
echo intrus >"$work/run/intrus"; same 'fichier ajouté' 'autre chose que CHANGELOG.md' 1
checkout; echo '# intrus' >>"$work/run/.github/scripts/changelog-check.sh"; same 'fichier modifié' 'autre chose que CHANGELOG.md' 1
checkout
printf '#!/bin/sh\necho intrus >intrus\ngit add intrus\n' >"$work/run/.git/hooks/pre-commit"
chmod +x "$work/run/.git/hooks/pre-commit"
same 'fichier glissé dans le commit' 'autre chose que CHANGELOG.md' 1

# 10. Fichier inattendu : message clair, rien n'est poussé.
setup $'# Journal\n\n## [Non publié]\n\n## [1.0.0]\n\n### Ajouté\n\n- Ancien.'; checkout
same 'rubrique absente' 'rubrique « ### Ajouté » absente' 1
rm "$work/run/.github/scripts/changelog-check.sh"; same 'changelog-check.sh absent' 'introuvable' 1

# 11. Le CHANGELOG.md du dépôt a les trois rubriques ; le workflow ne se déclenche que sur un push.
for rubric in 'feat: x' 'fix: x' 'ci: x'; do
  setup "$(<"$src/../../CHANGELOG.md")"; checkout; pr 999999 "$rubric" "$(section X)"; ok "vrai CHANGELOG.md, $rubric"
done
! grep -v '^ *#' "$src/../workflows/changelog-update.yml" | grep -E 'pull_request|workflow_run|head_ref|event\.pull' ||
  fail 'changelog-update.yml ne doit dépendre que du push'

echo "changelog-update.sh : $cases cas OK"
