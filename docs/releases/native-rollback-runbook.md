# Native Release Rollback & Recovery Runbook

This runbook covers safe upgrade, rollback, and emergency uninstallation for
the native Rust + Blood `comic-sol` runtime while guaranteeing **zero loss of
user projects or unrelated MCP client configurations**.

## 1. Pre-Upgrade Checklist

1. Stop active MCP clients (Claude Desktop, Cursor, Codex, VS Code, Windsurf,
   Hermes) and any running Comic Sol Studio backend pointing at the runtime.
2. Confirm no `.comic-sol.lock` holds an active transaction in user project
   directories.
3. Retain the previous verified release archive, `SHA256SUMS`, and
   `SHA256SUMS.sigstore.json`.
4. Verify the new release's signature and checksums per
   [`native-release-trust-chain.md`](native-release-trust-chain.md).

## 2. Atomic Upgrade & Automatic Rollback

`install.sh` and `install.ps1` stage the new version under
`<install-root>/versions/<version>` and verify `comic-sol --version` before
swapping `<install-root>/current` and `<install-root>/bin/comic-sol`.

- If archive validation, checksum verification, extraction, symlink screening,
  or `--version` smoke-testing fails, the installer aborts and rolls back
  `current`, `active-version`, and `bin/comic-sol` to the previous version.
- User project directories (e.g. `~/Comic Sol` or `~/Documents/Comic Sol`) are
  **never** modified during install, upgrade, or rollback.

## 3. Manual Rollback to a Previous Verified Release

```sh
# Linux / macOS / WSL2
sh install.sh \
  --archive /path/to/previous/comic-sol-<prev>-<platform>.zip \
  --sha256 <verified-sha256> \
  --checksums /path/to/previous/SHA256SUMS \
  --signature /path/to/previous/SHA256SUMS.sigstore.json \
  --install-root "$HOME/.local/share/comic-sol"
```

```powershell
# Windows (PowerShell 5.1+ or pwsh)
.\install.ps1 `
  -Archive C:\path\to\previous\comic-sol-<prev>-windows-x86_64.zip `
  -SHA256 <verified-sha256> `
  -Checksums C:\path\to\previous\SHA256SUMS `
  -Signature C:\path\to\previous\SHA256SUMS.sigstore.json `
  -InstallRoot "$env:LOCALAPPDATA\ComicSol"
```

After rollback:
1. Run `comic-sol --json doctor --output-root <disposable-dir>` and verify
   `ready: true` and `healthy: true`.
2. Run `comic-sol --json status <project-dir>` on an existing project and
   verify `schema_version`, `status`, and file digests are intact.
3. Restart MCP clients (if client entries need restoration, use `comic-sol
   repair --output-root <projects-root>` or restore the timestamped `.bak-*`
   config backup written by `comic-sol setup`).

## 4. Clean Uninstall (Preserving All User Projects)

```sh
# 1. Remove MCP client entries (preserves unrelated servers and user projects)
comic-sol uninstall --output-root "$HOME/Comic Sol"

# 2. Remove installed Agent Skill bundle (preserves locally edited/unmanaged files)
comic-sol skill-uninstall --target codex --scope user

# 3. Remove managed native runtime (idempotent; refuses sensitive roots like $HOME)
sh install.sh --uninstall --install-root "$HOME/.local/share/comic-sol"
```

Verify user projects remain untouched under your output root after uninstall.
