#!/usr/bin/env bash
# Signs a file for a version (v1.2.3), as FILE.minisig next to it. The key is in $RELEASE_KEY, and has to
# belong to release.pub, which the app checks with.
set -euo pipefail
file=$1 version=$2
public=$(dirname "$0")/release.pub
[ "$(wc -l < "$public")" -ge 2 ] || { echo "::error::release.pub has no key. See Releasing in docs/development.md."; exit 1; }
[ -n "${RELEASE_KEY:-}" ] || { echo "::error::The secret RELEASE_KEY is missing. See Releasing in docs/development.md."; exit 1; }
command -v minisign > /dev/null || { sudo apt-get update && sudo apt-get install -y minisign; } > /dev/null

secret=$(mktemp)
trap 'rm -f "$secret"' EXIT
printf '%s\n' "$RELEASE_KEY" > "$secret"
minisign -S -s "$secret" -m "$file" -x "$file.minisig" -t "DuskHope $version"
minisign -V -p "$public" -m "$file" -x "$file.minisig"
