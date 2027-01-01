#!/bin/sh
# Contrats démo / moteur (CLAUDE.md) : une évolution du moteur de liste/recherche, du dépliage des occurrences de
# l'agenda, ou de la démo qui les reproduit doit toucher le scénario partagé (src-tauri/tests/contract/*.json).
# Usage : check-contract-touched.sh <commit de base>
# Échappatoire : « [contrat inchangé] » dans un message de commit de la plage (changement sans effet sur les contrats).
set -eu
base="${1:-}"
case "$base" in ""|0000000000000000000000000000000000000000) echo "::warning::contrat de la liste : pas de commit de base, contrôle ignoré"; exit 0 ;; esac
git fetch --no-tags --depth=1 origin "$base" >/dev/null 2>&1 || { echo "::warning::contrat de la liste : base introuvable, contrôle ignoré"; exit 0; }
# Clone superficiel en CI : sans l'historique de la plage, `git log base..HEAD` ne verrait que le dernier commit poussé
# (et manquerait un « [contrat inchangé] » plus ancien du même push).
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  git fetch --no-tags --shallow-exclude="$base" origin "$(git rev-parse HEAD)" >/dev/null 2>&1 \
    || git fetch --no-tags --deepen=1000 origin "$(git rev-parse HEAD)" >/dev/null 2>&1 || true
fi
changed=$(git diff --name-only "$base" HEAD)
declared=$(git log --format=%B "$base..HEAD" | grep -c '\[contrat inchangé\]' || true)
# check <fichiers du moteur et de la démo (regex)> <scénario> <nom>
check() {
  if echo "$changed" | grep -Eq "^($1)$" && ! echo "$changed" | grep -q "^$2$"; then
    if [ "$declared" -gt 0 ]; then echo "$3 : contrat déclaré inchangé"; return 0; fi
    echo "$3 : le moteur ou la démo a changé sans cas dans $2." >&2
    echo "Ajoutez un cas au scénario, ou « [contrat inchangé] » dans le message de commit s'il n'est pas concerné." >&2
    exit 1
  fi
  echo "$3 : ok"
}
check 'src-tauri/crates/envelope-core/src/(thread|search)\.rs|src/lib/(mock|searchSpec)\.ts' src-tauri/tests/contract/list_threads.json "contrat de la liste"
check 'src-tauri/src/calendar/(ics|edit)\.rs|src/lib/mockCalendar\.ts' src-tauri/tests/contract/calendar_occurrences.json "contrat des occurrences"
