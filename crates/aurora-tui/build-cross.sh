#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || ( $# -eq 2 && "$2" != "--dev" ) ]]; then
    echo "Usage: $0 {all|x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|x86_64-pc-windows-gnu} [--dev]" >&2
    exit 2
fi
case "$1" in
    all)
        targets=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-gnu)
        ;;
    x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|x86_64-pc-windows-gnu)
        targets=("$1")
        ;;
    *)
        echo "Unknown target: $1" >&2
        exit 2
        ;;
esac
profile=(--release)
if [[ "${2:-}" == "--dev" ]]; then
    profile=()
fi
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
if ! command -v cross >/dev/null; then
    echo "Install cross first: cargo install cross --locked --version 0.2.5" >&2
    exit 1
fi
export CROSS_CONFIG="$root/crates/aurora-tui/Cross.toml"
# A worktree's .git file points outside the container's /project mount.
# Preserve real version provenance without copying Git or inventing a tag.
if [[ -f .git ]]; then
    git_dir="$(git rev-parse --path-format=absolute --git-common-dir)"
    export CROSS_CONTAINER_OPTS="${CROSS_CONTAINER_OPTS:-} --volume='$git_dir:$git_dir:ro'"
fi
for target in "${targets[@]}"; do
    echo "Building $target (${2:---release})"
    cross build --locked -p aurora-tui --target "$target" --target-dir "$root/target/cross/$target" "${profile[@]}"
done
