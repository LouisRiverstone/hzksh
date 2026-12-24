#!/bin/sh
# release-notes.sh [FROM_TAG] [TO_REF]: the notes of a release, from the
# titles of the pull requests merged since FROM_TAG (default: the latest
# tag), grouped by their conventional-commit type. Needs `gh` and git.
set -eu
from=${1:-$(git describe --tags --abbrev=0)}
to=${2:-HEAD}
numbers=$(git log --merges --format=%s "$from..$to" | sed -n 's/^Merge \(pull request \)\{0,1\}#\([0-9][0-9]*\).*/\2/p')
[ -n "$numbers" ] || { echo "no pull requests merged since $from" >&2; exit 1; }
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
for n in $numbers; do
  gh pr view "$n" --json title -q .title | sed "s/\$/ (#$n)/" >> "$tmp"
done
section() {
  lines=$(grep -E "^$1(\\(|:)" "$tmp" | sed -E "s/^$1(\\([^)]*\\))?: //" || true)
  [ -n "$lines" ] || return 0
  printf '### %s\n' "$2"
  printf '%s\n' "$lines" | sed 's/^/- /'
  printf '\n'
}
section feat "New"
section fix "Fixed"
section perf "Faster"
others=$(grep -vE '^(feat|fix|perf)(\(|:)' "$tmp" || true)
[ -z "$others" ] || { printf '### Other\n'; printf '%s\n' "$others" | sed 's/^/- /'; }
