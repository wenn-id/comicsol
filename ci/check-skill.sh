#!/usr/bin/env bash
set -euo pipefail
bundle=skills/comic-sol
cmp SKILL.md "$bundle/SKILL.md"
for tree in references templates assets/fonts; do
    diff -qr "$tree" "$bundle/$tree"
done
jq -e '.name=="comic-sol" and .skills=="./skills/"' .codex-plugin/plugin.json >/dev/null
test -s "$(jq -r '.interface.logo' .codex-plugin/plugin.json)"
test -s "$(jq -r '.interface.composerIcon' .codex-plugin/plugin.json)"
version=$(sed -n 's/.*COMIC_SOL_VERSION=\([^"]*\)".*/\1/p' rust/status/build.rs)
test -n "$version"
jq -e --arg version "$version" '.version == $version' .codex-plugin/plugin.json >/dev/null
# Keep the published plugin on the reviewed main snapshot until promotion.
jq -e --arg pin "62fbec6d242e6aca2f2fab8a74450ad79a38e8c0" '
  [.plugins[] | select(.name == "comic-sol") | .source.sha] == [$pin]
' .agents/plugins/marketplace.json >/dev/null
