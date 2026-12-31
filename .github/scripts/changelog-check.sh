#!/usr/bin/env bash
# Vérifie la section « ## Changelog » du corps d'une PR, lu dans la variable BODY.
# BODY est un texte de tiers : il n'est ni évalué, ni réaffiché (une ligne « ::… » serait une commande du runner).
set -euo pipefail
export LC_ALL=C.UTF-8 # la longueur se compte en caractères, pas en octets

readonly MAX=300
readonly HELP="1 ou 2 phrases pour le propriétaire sur ce qui change à l’usage, ou « Aucun changement visible. »"
# Titre de niveau 2 : 3 espaces au plus devant, comme en Markdown (à 4, c'est un bloc de code).
readonly HEADING='^ {0,3}## '
readonly CHANGELOG=$HEADING$'[ \t]*changelog[ \t]*$' # comparé à la ligne en minuscules
# Ligne entière faite de références de ticket (« Closes #1 », « - Fixes #2, #3. »), comparée en minuscules.
readonly REF='([a-z0-9_.-]+/[a-z0-9_.-]+)?#[0-9]+'
readonly WORD='(close[sd]?|fix(e[sd])?|resolve[sd]?|refs?):?'$'[ \t]+'
readonly REFS=$'^([-*+][ \t]+)?'"$WORD$REF("$'[ \t,]+'"($WORD)?$REF)*"$'[ \t,.;]*$'

fail() {
  echo "::error title=Changelog::$1"
  exit 1
}

found=false
in_section=false
in_comment=false
text=''

while IFS= read -r line || [[ -n $line ]]; do
  line=${line%$'\r'}

  if $in_comment; then
    [[ $line == *'-->'* ]] || continue
    line=${line#*'-->'}
    in_comment=false
  fi
  while [[ $line == *'<!--'* ]]; do
    before=${line%%'<!--'*}
    after=${line#*'<!--'}
    if [[ $after == *'-->'* ]]; then
      line=$before${after#*'-->'}
    elif $in_section || [[ $before =~ ^[[:space:]]*$ ]]; then
      line=$before
      in_comment=true
    else
      break # « <!-- » cité au milieu d'une phrase, hors de la section : pas un commentaire
    fi
  done

  if [[ $line =~ $HEADING ]]; then
    $in_section && break
    if [[ ${line,,} =~ $CHANGELOG ]]; then
      found=true
      in_section=true
    fi
    continue
  fi

  if $in_section; then
    line=${line#"${line%%[![:space:]]*}"}
    line=${line%"${line##*[![:space:]]}"}
    # Lignes d'attribution, souvent en fin de description : elles ne remplissent pas la section.
    [[ $line == '🤖 Generated with'* || $line == [Cc]o-[Aa]uthored-[Bb]y:* ]] && continue
    # GitHub lit ces lignes pour fermer les tickets : elles ne disent rien au propriétaire.
    [[ ${line,,} =~ $REFS ]] && continue
    [[ -z $line ]] || text+=${text:+$'\n'}$line
  fi
done <<<"${BODY:-}"

$found || fail "Section « ## Changelog » absente. Dans la description de la PR, écrivez exactement « ## Changelog » seul sur une ligne, puis $HELP"
[[ $text =~ [[:alnum:]] ]] || fail "Section « ## Changelog » vide. Écrivez-y $HELP"
((${#text} <= MAX)) || fail "Section « ## Changelog » trop longue : ${#text} caractères, $MAX au plus. Gardez $HELP"

echo "Section « ## Changelog » valide (${#text} caractères)."
