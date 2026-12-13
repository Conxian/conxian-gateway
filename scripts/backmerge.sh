#!/usr/bin/env bash
# Fast-forward staged to main, then dev to staged, so the promotion backmerge
# invariant (main ⊆ staged ⊆ dev) holds again. Dry run by default; pass --apply
# to push. Refuses anything that is not a clean fast-forward (no history rewrite).
#
# NOTE: `staged`/`dev` are protected (PR-only, required checks), so `--apply`
# will usually be rejected by GitHub with GH013. That is the intended guardrail:
# perform the reconciliation through a backmerge pull request (the repo's
# `backmerge/main-to-staged-*` / `backmerge/staged-to-dev-*` flow) instead of a
# direct push. This script is still useful to prove the ff is clean beforehand.
set -euo pipefail

REMOTE="${REMOTE:-origin}"
APPLY=0
[ "${1:-}" = "--apply" ] && APPLY=1

git fetch "$REMOTE" --quiet

for pair in "main:staged" "staged:dev"; do
  src="${pair%%:*}"
  dst="${pair##*:}"
  if git merge-base --is-ancestor "$REMOTE/$src" "$REMOTE/$dst" 2>/dev/null; then
    echo "up-to-date: $dst already contains $src"
    continue
  fi
  if git merge-base --is-ancestor "$REMOTE/$dst" "$REMOTE/$src" 2>/dev/null; then
    echo "fast-forward $dst -> $src ($(git rev-parse --short "$REMOTE/$src"))"
    if [ "$APPLY" = "1" ]; then
      git push "$REMOTE" "$REMOTE/$src:refs/heads/$dst"
      # Refresh so the next pair sees the updated branch (dev targets new staged).
      git fetch "$REMOTE" --quiet
    fi
  else
    echo "ERROR: $dst is not an ancestor of $src; this needs a real merge, not a" >&2
    echo "       fast-forward. Refusing to rewrite shared history. Reconcile by hand." >&2
    exit 2
  fi
done

if [ "$APPLY" = "1" ]; then
  echo "Applied. Re-run scripts/check_branch_provenance.sh to confirm."
else
  echo "Dry run. Re-run with --apply to push the fast-forwards."
fi
