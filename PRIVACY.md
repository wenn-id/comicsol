# Comic Sol Privacy Policy

**Last updated:** 2026-12-30

Comic Sol is a local-first product published by Alwan Juliawan (`wenn-id`) at
[github.com/wenn-id/comicsol](https://github.com/wenn-id/comicsol). The native
Rust + Blood distribution ships as a single self-contained executable with a
CLI, an embedded Agent Skill bundle, an optional local `stdio` MCP server (18
tools), and a local `stdio` Studio gateway (`comic-sol studio`). This policy
covers every surface.

## Data handled locally

- Comic Sol has no hosted backend, account system, analytics, advertising, or
  remote database on any surface.
- Project files, prompts, generated images, composed pages, PDFs, logs, and QA
  artifacts are written only to the local project/output directory selected by
  the user (platform default output root for CLI/Skill, explicit `--root` for
  `mcp` and `studio`).
- The software does not collect names, email addresses, payment data,
  credentials, API keys, or device identifiers, and adds zero telemetry.
- Logs keep sanitized relative paths, SHA-256 hashes, categories, and state
  changes rather than raw credentials or story content.

## Data that leaves the machine

- The native `comic-sol` binary makes no outbound network requests at runtime.
- An external agent host (e.g. Codex, Claude, Cursor) or Comic Sol Studio
  backend may transmit prompts and local reference files to an image provider
  configured by the user. Provider retention and processing are governed by that
  provider's terms and privacy policy.

## What Comic Sol does not do

Comic Sol does not upload project files to any Comic Sol server, sell personal
information, or store provider credentials in manifests, prompts, or logs.

## Manual opt-in dogfood reports

`comic-sol dogfood preview|report|validate|summary` operate 100% locally and
offline with no automatic upload. Persisting a report requires explicit
`--consent-to-share` and strips story text, prompts, images, credentials, and
filesystem paths down to allowlisted scalar and category metrics.

## Retention and deletion

Local artifacts remain until you delete them. Upgrading or uninstalling Comic
Sol never deletes user projects.

## Container use

The OCI image runs the native CLI. Files in mounted directories remain on
the host after the container exits. Mount only directories the job needs.

## Contact

GitHub issues are public. Keep credentials, private stories, generated art
and identifying details out of reports. Never attach project archives,
raw provider responses, private paths or logs containing story text.
See the [opt-in dogfood guide](docs/dogfood.md) for the fields included
in a consented report.

For support or privacy questions, open an issue at
[github.com/wenn-id/comicsol/issues](https://github.com/wenn-id/comicsol/issues).
For private or sensitive disclosures, follow [`SECURITY.md`](SECURITY.md).
