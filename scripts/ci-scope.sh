#!/bin/sh
# Which heavy test jobs a run needs (.github/workflows/tests.yml). Prints rust=true|false.
#
# false only when every file a feature branch changes since it left main is one the Rust tests never read. Anything else, anything unknown and every run
# that is not a plain branch push (main, a pull request, "Run workflow") gets the full suite. The Rust tests read assets/, static/ and some of docs/, so
# those are not on the list.
#
# Use: ci-scope.sh <event> <ref>            changed files come from git (origin/main...HEAD)
#      ci-scope.sh <event> <ref> --files    changed files come from stdin (the tests of this script)
set -eu
event=${1:-}
ref=${2:-}

full() { echo "rust=true"; echo "full suite: $1" >&2; exit 0; }

[ "$event" = "push" ] || full "not a branch push ($event)"
case "$ref" in refs/heads/main) full "main" ;; refs/heads/*) ;; *) full "not a branch ($ref)" ;; esac

if [ "${3:-}" = "--files" ]; then
  files=$(cat)
else
  files=$(git diff --name-only --no-renames origin/main...HEAD) || full "the changes could not be listed"
fi
[ -n "$files" ] || full "no changed files found"

while IFS= read -r f; do
  case "$f" in
    docs/WORLD_THEMES.md | docs/*.json) full "$f is read by a Rust test" ;;
    docs/*.md | README.md | CLAUDE.md) ;;
    rust/nd-gateway/tests/*.rs) full "$f" ;;
    rust/nd-gateway/tests/*.js | scripts/cloud-test.ps1) ;;
    *) full "$f" ;;
  esac
done <<LIST
$files
LIST
echo "rust=false"
echo "only Node tests or documents changed: the Rust jobs are skipped" >&2
