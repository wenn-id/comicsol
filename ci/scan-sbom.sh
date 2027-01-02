#!/usr/bin/env bash
set -euo pipefail
(( $# > 0 )) || { echo "At least one SBOM is required" >&2; exit 2; }
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' \
  -o "$dir/grype.tgz" https://github.com/anchore/grype/releases/download/v0.124.0/grype_0.124.0_linux_amd64.tar.gz
echo "eac3d7bfde660dcf286c32da3e470e1dd957fe5fe31bf4b32967587b35fb28fe  $dir/grype.tgz" | sha256sum -c
tar -C "$dir" -xzf "$dir/grype.tgz" grype
for sbom in "$@"; do
  test -s "$sbom"
  "$dir/grype" "sbom:$sbom" --fail-on high
done
