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
