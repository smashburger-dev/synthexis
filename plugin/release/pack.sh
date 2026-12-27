#!/bin/bash
# Builds, signs and packages the macOS release archive:
#   plugin/release/dist/synthexis-macos.zip
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
plugin_dir="$(cd "$here/.." && pwd)"
root_dir="$(cd "$plugin_dir/.." && pwd)"

cd "$plugin_dir"
TARGET=$(./target-dir.sh)
if [ "$TARGET" != "$PWD/target" ]; then
    . ./target-lock.sh
    target_lock "$TARGET"
fi
GUARD_MAX_LOAD=${GUARD_MAX_LOAD:-80} ./guarded-cargo.sh xtask bundle synthexis --release
BUNDLED="$TARGET/bundled"

for bundle in synthexis.vst3 synthexis.clap synthexis.component synthexis.app; do
    codesign --force --deep -s - "$BUNDLED/$bundle"
done

dist="$here/dist"
mkdir -p "$dist"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

mkdir -p "$stage/models" "$stage/fl" "$stage/live/synthexis_bridge" "$stage/logic/synthexis.device" "$stage/assistant/completion" "$stage/LICENSES"

cp -R "$BUNDLED/synthexis.vst3" "$stage/"
cp -R "$BUNDLED/synthexis.clap" "$stage/"
cp -R "$BUNDLED/synthexis.component" "$stage/"
cp -R "$BUNDLED/synthexis.app" "$stage/"

for name in seg hand face; do
    cp -R "$plugin_dir/models/$name.mlpackage" "$stage/models/"
done

cp "$plugin_dir/fl/device_synthexis_bridge.py" "$stage/fl/"
cp "$plugin_dir/live/synthexis_bridge/__init__.py" "$plugin_dir/live/synthexis_bridge/bridge.py" "$stage/live/synthexis_bridge/"
cp "$plugin_dir/logic/synthexis.device/config.lua" "$stage/logic/synthexis.device/"

cp "$plugin_dir/assistant/install.sh" "$plugin_dir/assistant/parser.release" "$plugin_dir/assistant/NOTICE.txt" "$stage/assistant/"
cp -R "$plugin_dir/assistant/completion/." "$stage/assistant/completion/"
cp -R "$root_dir/LICENSES/." "$stage/LICENSES/"
cp "$root_dir/LICENSE" "$stage/"
cp "$here/install.command" "$stage/"
chmod +x "$stage/install.command" "$stage/assistant/install.sh"

zip_path="$dist/synthexis-macos.zip"
rm -f "$zip_path"
(cd "$stage" && COPYFILE_DISABLE=1 zip -qry "$zip_path" .)
unzip -tq "$zip_path"
sha=$(shasum -a 256 "$zip_path" | cut -d' ' -f1)
size=$(ls -lh "$zip_path" | awk '{print $5}')
echo "packaged $zip_path ($size, sha256 $sha)"
