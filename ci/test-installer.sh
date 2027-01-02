#!/usr/bin/env bash
set -euo pipefail
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
# Exercise the packaged functions without touching any actual mount or install root.
source <(sed -n '/^warn_windows_mount() {$/,/^}$/p; /^validate_zip() {$/,/^}$/p' installers/install.sh)
[[ $(warn_windows_mount /mnt/c/Comics 2>&1) == *WSL2* ]]
[[ -z $(warn_windows_mount /mnt/cache 2>&1) ]]
unzip() { printf '%s\n' "$member_name"; }
member_name=comic-sol/comic-sol
validate_zip fixture.zip
for member_name in comic-sol/.. comic-sol/. comic-sol/a/../b; do
    if (validate_zip fixture.zip) 2>/dev/null; then exit 1; fi
done
