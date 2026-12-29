#!/usr/bin/env bash
# Builds a Linux archive: dist/whats-rs-linux-<arch>.tar.gz.
# This is a local smoke artifact (see LOCAL-SMOKE-ONLY.txt in the archive):
# the Windows packaging notice assembly in packaging/package-desktop.ps1 is
# not ported yet, so do not redistribute these archives. See #78.
# The bridge is built here from the current source, so a stale bridge/dist
# from an older tree cannot be packaged by accident.
# Node.js is copied from PATH into runtime/; FFmpeg and FFplay must be on
# PATH at run time.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

command -v node >/dev/null || { echo 'node was not found on PATH. Install Node.js >= 22.18.' >&2; exit 1; }
(cd bridge && npm ci && npm run build)
for tool in ffmpeg ffplay; do
    command -v "$tool" >/dev/null || { echo "$tool was not found on PATH. Install FFmpeg (with FFplay) or set FFMPEG_PATH/FFPLAY_PATH." >&2; exit 1; }
done

arch="$(uname -m)"
case "$arch" in
    x86_64) native_pkg='linux-x64-gnu' ;;
    aarch64) native_pkg='linux-arm64-gnu' ;;
    *) echo "Unsupported architecture: $arch" >&2; exit 1 ;;
esac
for file in bridge.mjs baileys_voip_bg.wasm wasm/nosimd.wasm wasm/simd.wasm \
    node_modules/node-datachannel/package.json \
    "node_modules/@node-datachannel/$native_pkg/package.json" \
    "node_modules/@node-datachannel/$native_pkg/node_datachannel.node"; do
    if [[ ! -f "bridge/dist/$file" ]]; then
        echo "Bridge runtime file is missing: bridge/dist/$file. Run npm ci and npm run build in bridge/ on Linux $arch." >&2
        exit 1
    fi
done

cargo build --release --locked --manifest-path desktop/Cargo.toml

# Config::locate looks for runtime/node and bridge/ beside the executable.
name="whats-rs-linux-$arch"
stage="dist/$name"
rm -rf "$stage" "$stage.tar.gz" "$stage.tar.gz.sha256"
mkdir -p "$stage/runtime"
install -m755 desktop/target/release/whats-rs "$stage/whats-rs"
install -m755 "$(readlink -f "$(command -v node)")" "$stage/runtime/node"
cp -r bridge/dist "$stage/bridge"
cp -r licenses LICENSE THIRD_PARTY_NOTICES.md "$stage/"
install -m644 packaging/linux/whats-rs.desktop "$stage/whats-rs.desktop"
install -m644 crates/dak/assets/icon.png "$stage/whats-rs.png"
cat > "$stage/LOCAL-SMOKE-ONLY.txt" <<'EOF'
LOCAL SMOKE TEST ONLY - NOT FOR DISTRIBUTION

This archive was built by packaging/linux/package.sh from a local tree.
Linux packaging for the desktop preview is not finished yet: the desktop
crate notice assembly in packaging/package-desktop.ps1 (PowerShell/Windows)
has no Linux equivalent yet, so this archive ships the repository licenses
only. It is a smoke-test artifact for Linux QA under #78, not a release.
EOF

tar -C dist --owner=0 --group=0 -czf "$stage.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "Built $stage.tar.gz ($(du -h "$stage.tar.gz" | cut -f1))"
