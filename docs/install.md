# Installing Comic Sol (Native)

Build candidates using the [source instructions](../README.md). No signed native release is authorized by this migration. The commands below apply to a future independently verified bundle.
Comic Sol ships as a single native executable
compiled from Rust and Blood with native raster codecs and platform libraries. **No
Python interpreter, virtual environment, or pip installation is required at
runtime.**

## 1. Platform Support

See [`support-matrix.md`](support-matrix.md) for verified platforms, text
shaping backends, and current qualification status (including WSL2).

## 2. Installing from a Signed Release Bundle

Verify the release signature and checksums **before** executing the installer
(see [`releases/native-release-trust-chain.md`](releases/native-release-trust-chain.md)).

### Linux & macOS

```sh
sh install.sh \
  --archive ./comic-sol-<version>-<platform>.zip \
  --sha256 <archive-sha256> \
  --checksums ./SHA256SUMS \
  --signature ./SHA256SUMS.sigstore.json
```

Default install root:
- Linux / WSL2: `$HOME/.local/share/comic-sol`
- macOS: `$HOME/.local/share/comic-sol`
- Override via `--install-root PATH` or `COMIC_SOL_INSTALL_ROOT`.

> **WSL2 filesystem recommendation:** Install and store Comic Sol projects on
> the native Linux ext4 filesystem (`$HOME/...`), not `/mnt/<drive>`, to avoid
> cross-filesystem locking, permission, and metadata performance issues.
> `install.sh` emits a warning if `--install-root` points under `/mnt/<drive>`.

### Windows (PowerShell 5.1 or PowerShell 7+)

```powershell
.\install.ps1 `
  -Archive .\comic-sol-<version>-windows-x86_64.zip `
  -SHA256 <archive-sha256> `
  -Checksums .\SHA256SUMS `
  -Signature .\SHA256SUMS.sigstore.json
```

Default install root: `$HOME\AppData\Local\ComicSol` (override via `-InstallRoot`
or `$env:COMIC_SOL_INSTALL_ROOT`).

## 3. Post-Install Verification

```sh
comic-sol --version
comic-sol --json doctor --output-root "$HOME/Comic Sol"
comic-sol --json init --title "First Light" --starter minimal-one-page --output-root "$HOME/Comic Sol"
```

## 4. Configuring MCP & Agent Skills

- **MCP server (18 tools, local stdio):**
  ```sh
  comic-sol setup --output-root "$HOME/Comic Sol" --client cursor
  # Or launch directly:
  comic-sol mcp --root /absolute/path/to/projects
  ```
- **Agent Skill bundle:**
  ```sh
  comic-sol skill-install --target codex --scope user
  ```

## 5. Upgrading, Rollback, and Uninstalling

- **Upgrade**: Re-run the installer with the new verified archive; existing
  projects and MCP configs are preserved, and failed upgrades automatically roll
  back to the previous version.
- **Uninstall**:
  ```sh
  comic-sol uninstall --output-root "$HOME/Comic Sol"
  comic-sol skill-uninstall --target codex --scope user
  sh install.sh --uninstall
  ```
  User project directories are **never** deleted or modified by upgrade or
  uninstall. See [`releases/native-rollback-runbook.md`](releases/native-rollback-runbook.md).

## Local Linux amd64 container

First build and extract the unsigned native candidate on Ubuntu 24.04 using
[the package example](native.md). From the root run `bash ci/container.sh`
on a disposable Docker host. It checks the numeric user, binary, doctor,
MCP handshake and tool count, and inventories OS libraries. The candidate
SBOM and container OS BOM belong together. No image is pushed.

For local stdio use `docker compose run --rm --build -T comic-sol` with
a dedicated volume. The service uses UID/GID 10001, no network, a read-only
root, dropped capabilities, no new privileges, bounded CPU, memory and
processes, and the default seccomp policy. Keep the data volume, back it up
before upgrades, and never run a volume-removing teardown on project data.
This minimal image has basic text shaping only. Keep complex-script work on
a qualified Linux host with FriBiDi. The image is outside production release
qualification until its OS inventory, signing and lifecycle gates pass.
