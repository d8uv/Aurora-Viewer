#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."
tree=$(cargo tree --locked -p aurora-tui --edges normal,build --target all --prefix none --format '{p} features:{f}')
failed=false
while read -r package rest; do
    case "$package" in
        aurora-assets)
            # V-HACD is compiled by build.rs, not listed as a Cargo package.
            features=${rest##*features:}
            if [[ ",$features," == *,visual,* ]]; then
                printf 'Forbidden TUI feature: aurora-assets/visual\n' >&2
                failed=true
            fi
            ;;
        aurora-render|aurora-viewer|aurora-j2k|aurora-audio|aurora-voice|aurora-media|\
        wgpu*|naga*|ash|egui*|winit|openxr*|neo-j2k|openjpeg*|\
        parry*|meshopt*|vhacd*|sonora*|webrtc*|rtc|rtc-*|gstreamer*|\
        cpal|rodio|symphonia*|image|vorbis*)
            printf 'Forbidden TUI dependency: %s\n' "$package" >&2
            failed=true
            ;;
    esac
done <<< "$tree"

if "$failed"; then
    exit 1
fi
printf 'aurora-tui: no forbidden normal/build dependencies on any target\n'
