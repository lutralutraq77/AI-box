#!/usr/bin/env bash
# Builds and installs claude-box for the user who runs it. Needs no administrator rights, and no Rust:
# the building happens in a container without a network. The rest of claude-box is written in Rust.
set -euo pipefail
FROM="$(cd "$(dirname "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd)"
TO="${HOME:?}/.local/share/claude-box/app"
RUST=docker.io/library/rust:1-alpine

stop() {
  echo "$1" >&2
  exit 1
}

[ "$(id -u)" != 0 ] || stop "Run this as a normal user, not as root. To make one: adduser <name>"
ENGINE=""
for try in ${CLAUDE_BOX_ENGINE:-podman docker}; do
  if command -v "$try" >/dev/null && "$try" info >/dev/null 2>&1; then
    ENGINE="$try"
    break
  fi
done
[ -n "$ENGINE" ] || stop "Podman is needed first. On Debian or Ubuntu: sudo apt install podman   On Fedora: sudo dnf install podman"

BUILD="$(mktemp -d)"
trap 'rm -rf -- "$BUILD"' EXIT
OURS=""
if ! "$ENGINE" image inspect "$RUST" >/dev/null 2>&1; then
  OURS=yes
  echo "Downloading what is needed to build claude-box..."
  "$ENGINE" pull -q "$RUST" >/dev/null
fi

echo "Building claude-box..."
OPTIONS=(--rm --network none --cap-drop ALL --security-opt no-new-privileges --security-opt label=disable --user "$(id -u):$(id -g)")
[ "$ENGINE" != podman ] || OPTIONS+=(--userns=keep-id)
# crt-static: the program brings everything it needs, so it works on every Linux and in the box
"$ENGINE" run "${OPTIONS[@]}" \
  --mount "type=bind,src=$FROM,dst=/source,readonly" --mount "type=bind,src=$BUILD,dst=/build" --workdir /source \
  --env CARGO_HOME=/build/cargo --env CARGO_TARGET_DIR=/build/target --env RUSTFLAGS="-C target-feature=+crt-static" \
  "$RUST" cargo build --quiet --release --locked --offline
[ -z "$OURS" ] || "$ENGINE" image rm "$RUST" >/dev/null || true

mkdir -p "$TO" "$HOME/.local/bin"
# A new file in place of the old one, so that sessions that are running keep theirs
install -m 0755 "$BUILD/target/release/claude-box" "$TO/claude-box.new"
mv "$TO/claude-box.new" "$TO/claude-box"
ln -sf "$TO/claude-box" "$HOME/.local/bin/claude-box"

echo "Installed. Go to a project's folder and type: claude-box"
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "First sign out of the server and in again, so that it finds the command. If it still doesn't, type: ~/.local/bin/claude-box" ;;
esac
