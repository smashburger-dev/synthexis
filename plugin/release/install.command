#!/bin/bash
# Installs the synthexis release on this Mac: the VST3, CLAP and AU plug-ins,
# the camera relay app (for Logic Pro), the perception models, the FL Studio
# device script, the Ableton Live 12 Remote Script, the Logic Pro MIDI device
# script, and the sentence parser (downloaded once, about 320 MB).
# Run it with FL Studio, Ableton Live and Logic Pro closed.
set -euo pipefail
cd "$(dirname "$0")"

if pgrep -x OsxFL >/dev/null; then
    echo "FL Studio is running. Quit it, then run this again."
    exit 1
fi
if pgrep -f "Logic Pro.app/Contents/MacOS/Logic Pro" >/dev/null; then
    echo "Logic Pro is running. Quit it, then run this again."
    exit 1
fi
if pgrep -f "Ableton Live.*/Contents/MacOS/Live" >/dev/null; then
    echo "Ableton Live is running. Quit it, then run this again."
    exit 1
fi

# Downloaded files carry Apple's quarantine flag; the ad-hoc signed
# plug-ins would not load with it.
xattr -dr com.apple.quarantine . 2>/dev/null || true

VST3="$HOME/Library/Audio/Plug-Ins/VST3"
CLAP="$HOME/Library/Audio/Plug-Ins/CLAP"
AU="$HOME/Library/Audio/Plug-Ins/Components"
APP="$HOME/Library/Application Support/synthexis"
mkdir -p "$VST3" "$CLAP" "$AU" "$APP/models"
rm -rf "$VST3/synthexis.vst3" "$CLAP/synthexis.clap" "$AU/synthexis.component" "$APP/synthexis.app"
cp -R synthexis.vst3 "$VST3/"
cp -R synthexis.clap "$CLAP/"
echo "installed synthexis.vst3 and synthexis.clap"
if [ -d synthexis.component ]; then
    cp -R synthexis.component "$AU/"
    killall -9 AudioComponentRegistrar 2>/dev/null || true
    echo "installed synthexis.component"
fi
if [ -d synthexis.app ]; then
    cp -R synthexis.app "$APP/"
    echo "installed synthexis.app (camera relay for Logic Pro)"
    printf '1' > "$APP/.permission-request"
    echo "checking camera permission for Logic Pro helper (allow if macOS prompts)..."
    /usr/bin/open -W -n -a "$APP/synthexis.app" --args --request-camera-permission 2>/dev/null || true
    rm -f "$APP/.permission-request"
fi

for name in seg hand face; do
    rm -rf "$APP/models/$name.mlmodelc" "$APP/models/$name.mlpackage" "$APP/models/$name.source-sha256"
    tmp=$(mktemp -d)
    if xcrun coremlcompiler compile "models/$name.mlpackage" "$tmp" >/dev/null 2>&1; then
        mv "$tmp"/*.mlmodelc "$APP/models/$name.mlmodelc"
    else
        # without Xcode tools the plug-in compiles the model when it loads
        cp -R "models/$name.mlpackage" "$APP/models/"
    fi
    rm -rf "$tmp"
done
echo hybrid > "$APP/models/backend"
echo "installed the perception models"

FL_HW="$HOME/Documents/Image-Line/FL Studio/Settings/Hardware"
if [ -d "$FL_HW" ]; then
    mkdir -p "$FL_HW/synthexis bridge"
    cp fl/device_synthexis_bridge.py "$FL_HW/synthexis bridge/"
    echo "installed the FL Studio device script"
else
    echo "FL Studio settings folder not found (skipped FL script)"
fi

if [ -d "$HOME/Music/Ableton" ] || ls -d "/Applications/Ableton Live"* >/dev/null 2>&1; then
    LIVE_RS="$HOME/Music/Ableton/User Library/Remote Scripts/synthexis_bridge"
    mkdir -p "$LIVE_RS"
    cp live/synthexis_bridge/__init__.py live/synthexis_bridge/bridge.py "$LIVE_RS/"
    echo "installed the Ableton Live Remote Script -> $LIVE_RS"
fi

if [ -d "/Applications/Logic Pro.app" ]; then
    LOGIC_DS="$HOME/Library/Application Support/MIDI Device Scripts/synthexis/synthexis.device"
    mkdir -p "$LOGIC_DS"
    cp logic/synthexis.device/config.lua "$LOGIC_DS/"
    echo "installed the Logic Pro MIDI Device Script -> $LOGIC_DS"
fi

SYNTHEXIS_ASSISTANT=release SYNTHEXIS_DATA=/nonexistent ./assistant/install.sh \
    || echo "sentence parser not installed (no internet?). Run install.command again later."

echo
echo "Done. Next steps per DAW:"
echo "  FL Studio:    add synthexis from the plug-in list and allow camera access."
echo "  Ableton Live: Settings > Link, Tempo & MIDI -> Control Surface 'synthexis_bridge' (In/Out 'synthexis')."
echo "  Logic Pro:    load synthexis (AU Instrument). Camera permission was pre-checked during install; use Cmd+L + Learn for knobs."
