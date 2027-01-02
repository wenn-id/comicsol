# Security Policy

## Supported versions

The latest published prerelease or stable release receives security fixes. Older
release candidates may be superseded without backports.

## Reporting a vulnerability

Do not open a public issue for a vulnerability, leaked credential, unsafe
archive behavior, path-containment bypass, arbitrary file write, or dependency
compromise.

Use GitHub's private vulnerability reporting for `wenn-id/comicsol` when
available. If that interface is unavailable, contact the repository owner
privately through the contact method shown on the owner's GitHub profile and
include:

- affected version or commit;
- reproduction steps and impact;
- operating system and installation method;
- whether credentials or private project data may have been exposed;
- any proposed mitigation.

Do not include live secrets. Revoke exposed credentials before reporting and
replace values with `[REDACTED]`.

## Scope

Security-sensitive areas include project path containment, archive extraction,
transactional configuration writes, provider metadata sanitization, release
checksums, native codec/font FFI bounds, bundled runtimes, MCP and Studio
gateway output-root isolation, and generated artifact validation.

### Local stdio trust boundaries (`mcp` and `studio`)

Both the optional MCP server (`comic-sol mcp --root <abs_root>`) and the local
Studio gateway (`comic-sol studio --root <abs_data_root>`) use local `stdio`
with **no authentication layer**:

- Any local process able to launch the configured command can invoke the full
  surface inside its configured root.
- Use a dedicated absolute root containing only Comic Sol projects (or Studio's
  `projects/`, `staging/`, and `project-exports/` directories). Never point
  either server at a home directory, repository root, or shared multi-user
  folder.
- Containment and no-follow symlink/reparse-point checks (`cap-primitives`
  directory handles in `rust/status/src/project_fs.rs`) limit filesystem reach;
  they do not authenticate callers. Comic Sol Studio remains responsible for
  user authentication, owner authorization, SQLite revision checks, and
  credential brokering.

Comic Sol does not bundle image-provider credentials or make network requests by
itself. When an agent or Studio invokes an external image provider, that
provider's privacy and retention policy applies.

### Resource limits on untrusted project input

Everything a caller can place inside a project root is untrusted, so the native
engine enforces pre-read byte ceilings and structural limits before parsing or
decoding (`rust/status/src/contract.rs`, `manifest.rs`, `finalize/raster.rs`,
`finalize/native.rs`, `recovery.rs`). Input limits use `CS-SEC-002` where applicable. Image and archive operations
also report format-specific errors.

- Project JSON documents: at most 2 MiB UTF-8, 64 nesting levels, 4,096 entries
  per object/array, and 65,536 characters per string or numeric token.
- The report renderer reads up to 8 MiB of `logs/events.jsonl`. It omits event
  history when the log exceeds that limit. Dogfood reports reject larger logs.
  Journaled appends use the separate
  128 MiB backup limit.
- Rasters: checked against a 128 MiB encoded-byte ceiling via file metadata
  before reading, plus explicit dimension (`<= 32,768` per axis) and decoded
  pixel (`MAX_DECODED_PIXELS`) bounds in both Rust and C FFI (`codecs.c`,
  `font.c`, `masks.c`).
- PDF verification streaming: verifies PDF headers, `%%EOF` trailer, and page
  markers in O(1) memory chunks up to 1 GiB without loading full PDFs into RAM.
- Transaction journals: capped at 64 MiB document size, 16 Mi-character strings,
  and 65,536 entries, enforced on both write and recovery.

### Project-directory trust boundary and guarded crash recovery

A project directory on disk is trusted local state for journal integrity. Native
Rust recovery (`rust/status/src/recovery.rs` and `recovery/publish.rs`) enforces
full guarded recovery:

- Journals are recovered **newest-first** under `ProjectLock`. Only `publishing`
  journals trigger rollback. Unknown phases such as `applying` are quarantined.
  Journals marked `staging`, `rolled_back`,
  and `committed` journals are cleaned up without undo.
- For replacement entries, `recovery/publish.rs` records SHA-256 digests of both
  backup and staged payloads. Recovery verifies that target files have not been
  modified by intervening newer work, verifies backup integrity against
  `backup_sha256`, and requires corroborating staged/evidence bytes before
  deleting a newly created file.
- For append entries, recovery checks the current file size and suffix against
  the recorded `original_size`, `original_tail`, and `payload` before truncating
  or removing a newly created log.
- When a `writes-resumed` marker is present, recovery permits only no-op cleanup
  where target bytes already match pre-transaction state and refuses destructive
  rollback.
- Any malformed, non-regular, traversal-attempting, or guard-failing journal is
  safely **quarantined** (no-follow rename to `journal.quarantined*.json`) while
  preserving backup files and continuing best-effort recovery of remaining
  journals. `handoff export` refuses to package any project with quarantined
  journals.

A journal supplied inside an imported `.comic-sol-handoff` archive is never
trusted — archive verification and extraction reject `.comic-sol.lock` and
`logs/transactions/**` outright. Import untrusted external projects only through
verified handoff archives.

### Narrative field limits and hygiene

Titles (200 chars), transition warnings (500 chars), and panel override reasons
(1,000 chars) are validated on every CLI, MCP, and Studio write path and
re-checked during validation. Over-length or credential-shaped values are
rejected outright rather than silently redacted.

## Repository hardening

The repository uses GitHub vulnerability alerts, Dependabot (`cargo` and
`github-actions`), secret scanning with push protection, `cargo audit --deny
yanked`, CycloneDX 1.6 SBOM vulnerability scanning, and CodeQL analysis across
C/C++, Rust, and GitHub Actions.

Release supply-chain integrity — repeatable packaging, CycloneDX 1.6 SBOMs,
Sigstore keyless Cosign verification, SLSA build provenance attestations, and
protected environment promotion — is defined in
[`docs/releases/native-release-trust-chain.md`](docs/releases/native-release-trust-chain.md).
All third-party GitHub Actions are pinned to full 40-character commit SHAs.

## Native candidates

Unsigned qualification artifacts are for isolated tests only. Verify the
[release identity and provenance](docs/releases/native-release-trust-chain.md)
before using an installer. Treat handoffs, images and gateway frames as
untrusted. Keep local stdio behind a trusted process boundary.
