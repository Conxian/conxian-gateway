#!/usr/bin/env bash
# Verifies the promotion backmerge invariant: main ⊆ staged ⊆ dev.
#
# After a staged->main promotion, main runs ahead until it is backmerged into
# staged and dev. This guard fails (exit 1) when main has commits that staged or
# dev lack, so the drift cannot sit unnoticed (see issue #1394). It is advisory
# on a schedule; it does not block pull requests.
set -uo pipefail

REMOTE="${REMOTE:-origin}"
REF_MAIN="${REF_MAIN:-$REMOTE/main}"
REF_STAGED="${REF_STAGED:-$REMOTE/staged}"
REF_DEV="${REF_DEV:-$REMOTE/dev}"

git fetch "$REMOTE" --quiet 2>/dev/null || true

fail=0
check() { # $1 = ancestor ref, $2 = descendant ref, $3 = label
  if git merge-base --is-ancestor "$1" "$2" 2>/dev/null; then
    echo "OK    $3"
  else
    ahead=$(git rev-list --count "$2..$1" 2>/dev/null || echo "?")
    behind=$(git rev-list --count "$1..$2" 2>/dev/null || echo "?")
    echo "DRIFT $3: $1 is not an ancestor of $2 ($ahead ahead / $behind behind)"
    fail=1
  fi
}

check "$REF_MAIN" "$REF_STAGED" "main ⊆ staged"
check "$REF_STAGED" "$REF_DEV" "staged ⊆ dev"

if [ "$fail" -ne 0 ]; then
  echo
  echo "Branch provenance drift: main has run ahead of staged/dev."
  echo "Reconcile with scripts/backmerge.sh (dry run) then --apply."
  exit 1
fi

echo "Branch provenance OK (main ⊆ staged ⊆ dev)."
