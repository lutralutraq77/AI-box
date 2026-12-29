#!/usr/bin/env bash
# Installs claude-box for the user who runs it. Needs no administrator rights.
set -euo pipefail
FROM="$(cd "$(dirname "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd)"
TO="${HOME:?}/.local/share/claude-box/app"

if [ "$(id -u)" = 0 ]; then
  echo "Run this as a normal user, not as root. To make one: adduser <name>" >&2
  exit 1
fi
if ! command -v podman >/dev/null && ! command -v docker >/dev/null; then
  echo "Podman is needed first. On Debian or Ubuntu: sudo apt install podman   On Fedora: sudo dnf install podman" >&2
  exit 1
fi

rm -rf -- "$TO.new"
mkdir -p "$TO.new" "$HOME/.local/bin"
cp -R "$FROM/claude-box" "$FROM/image" "$TO.new/"
chmod 0755 "$TO.new/claude-box"
rm -rf -- "$TO"
mv "$TO.new" "$TO"
ln -sf "$TO/claude-box" "$HOME/.local/bin/claude-box"

echo "Installed. Go to a project's folder and type: claude-box"
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "First sign out of the server and in again, so that it finds the command. If it still doesn't, type: ~/.local/bin/claude-box" ;;
esac
