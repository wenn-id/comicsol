#!/usr/bin/env bash
# Run from the checkout on the distribution's own ext4 filesystem.
set -euo pipefail
grep -qi 'microsoft.*WSL2' /proc/sys/kernel/osrelease || { echo 'Requires a live WSL2 kernel' >&2; exit 2; }
test "$(uname -m)" = x86_64
test "$(findmnt -n -o FSTYPE -T "$PWD")" = ext4
test "$(findmnt -n -o FSTYPE -T "$HOME")" = ext4
work=$(mktemp -d "$HOME/comic-sol-wsl2.XXXXXXXX")
echo "Evidence directory $work"
git rev-parse HEAD
uname -r
(cd workflow && blood test --offline)
export COMIC_SOL_REQUIRE_SYMLINK_TESTS=1
cd rust/status
cargo build --locked --release --bin comic-sol
cargo run --locked --release --example package -- "$work/bundle"
cargo run --locked --release --example installer_smoke -- "$work/bundle"
export COMIC_SOL_NATIVE_TEST_EXE="$work/bundle/unpacked/comic-sol/comic-sol"
"$COMIC_SOL_NATIVE_TEST_EXE" --version
"$COMIC_SOL_NATIVE_TEST_EXE" --json doctor --output-root "$work"
cargo test --locked --release --no-fail-fast
cargo run --locked --release --example replay -- ../.. "$work/replay"
