# Security Policy

## Supported versions

The latest published prerelease or stable release receives security fixes. Older release candidates may be superseded without backports.

## Reporting a vulnerability

Do not open a public issue for a vulnerability, leaked credential, unsafe archive behavior, path-containment bypass, arbitrary file write, or dependency compromise.

Use GitHub's private vulnerability reporting for `wenn-id/comicsol` when available. If that interface is unavailable, contact the repository owner privately through the contact method shown on the owner's GitHub profile and include:

- affected version or commit;
- reproduction steps and impact;
- operating system and installation method;
- whether credentials or private project data may have been exposed;
- any proposed mitigation.

Do not include live secrets. Revoke exposed credentials before reporting and replace values with `[REDACTED]`.

## Scope

Security-sensitive areas include project path containment, archive extraction, transactional configuration writes, provider metadata sanitization, release checksums, bundled runtimes, MCP output-root isolation, and generated artifact validation.

### MCP trust boundary

The optional MCP server uses local `stdio` and has no authentication. Any local process able to launch the configured command can invoke the complete tool surface inside its configured `--root`. Use a dedicated absolute output root containing only Comic Sol projects, and run it only from a trusted client configuration. Do not point MCP at a home directory, repository root, or shared multi-user folder. Containment and symlink rejection limit filesystem reach; they do not authenticate clients. CLI commands accepting `project_dir` should likewise use paths under the intended output root.

Comic Sol does not bundle image-provider credentials or send data by itself. When an agent invokes an external image capability, that provider's privacy and retention policy applies.

### Resource limits on untrusted project input

Everything a caller can place inside the project root is untrusted, so the engine bounds every project-relative input before reading or decoding it. The central limits live in `scripts/input_limits.py` and `scripts/raster_limits.py`, and every violation fails with the stable structured error `CS-SEC-002`:

- A project JSON document is at most 2 MiB of UTF-8, at most 64 levels of nesting, at most 4096 entries per array or object, and at most 65,536 characters per string. The append-only `logs/events.jsonl` log is capped at 8 MiB as a whole.
- A raster is checked against a 128 MiB encoded-byte ceiling before decode, in addition to the existing decoded-pixel ceiling (`MAX_DECODED_PIXELS`).
- All project reads go through the no-follow bounded readers in `scripts/project_io.py` (`read_contained_bytes`, `read_contained_json`, `read_bytes_nofollow`, `read_json_nofollow`); file size is checked before any read or decode.
- Transaction journals inline base64 append tails/payloads, so they carry their own documented caps (64 MiB document, 16 Mi-character strings, 65,536 entries), enforced by both writers before publishing and by both recovery readers; the native limits are generated from the canonical Python constants so the runtimes cannot drift.

### Project-directory trust boundary

A project directory on disk is trusted local state for journal integrity. The recovery guarantees depend on the runtime and journal format:

- Python recovery replays only a `publishing` journal. It cleans up `staging`, `rolled_back` and `committed` journals without undo. It quarantines unsafe journals and preserves their backups. Once project writes resume, re-arming a quarantined journal can only complete undo that leaves the targets unchanged.
- For replacements, the current Python writer records SHA-256 digests of staged bytes and any backup. Recovery checks for intervening changes and damaged or missing backups. Deleting a file created by a replacement also requires a matching staged or evidence file.
- For appends, Python checks the log size and suffix against the recorded payload and original tail. Ordinary rollback may remove a newly created log whose contents match a prefix of the payload. Append entries carry no digests and require no separate evidence file.
- Legacy Python replacement entries without digests skip the intervening-change and backup-integrity checks during ordinary recovery before writes resume, because their provenance cannot be verified; the writes-resumed restriction above still applies to them.
- Native (Rust) recovery also replays only `publishing` journals, honours the writes-resumed marker by leaving the journal untouched, and requires staged/evidence corroboration to delete a file created by a replacement. It does not have the Python digest guards or quarantine: a malformed or unreadable journal is left in place without undo, and a replacement restore is not checked against intervening change. Operators who need those guarantees should let Python recovery run first.

A journal supplied inside an imported handoff archive is not trusted — archive import rejects lock and transaction-journal members outright. Do not open a project directory copied from an untrusted source and expect recovery to distinguish a fully fabricated journal (with corroborating staged/backup/evidence files) from genuine crash debris; import it through the handoff archive path instead.

### Narrative field limits and hygiene

Titles (200 characters), transition warnings (500 characters), and panel override reasons (1000 characters) are persisted operator notes, not story content. They are validated on every CLI and MCP write path and re-checked on validation: over-length or credential-shaped values are rejected, and validation flags them when found in persisted artifacts. Narrative fields must never contain source text, PII, or credentials; obvious secrets are rejected outright rather than redacted, because a redacted note would still claim to be an accepted override.

## Repository hardening

The repository uses GitHub vulnerability alerts, Dependabot security updates,
secret scanning with push protection, and CodeQL analysis on pull requests and
the `main` branch. Changes to `main` require an independent approving review,
dismiss stale approvals, and keep the existing required CI checks and
conversation-resolution rule.

Release supply-chain integrity — the complete subject set, the Sigstore-signed
checksum manifest, build-provenance attestations, and the qualification steps
that bind tag, commit, workflow identity, and artifact digests together — is
defined in
[`docs/releases/release-trust-chain.md`](docs/releases/release-trust-chain.md).
Dependency locks are generated from canonical inputs under `requirements/` with
the reproducible commands in `requirements/README.md`.

All third-party GitHub Actions are pinned to full commit SHAs. If an action
cannot be pinned, the pull request must document the action, the reason, the
owner responsible for the exception, and an expiry date before merge.
