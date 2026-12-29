#!/usr/bin/env bash
# The one check for this project. Exit 0 means everything passed.
# Used by: you, Claude's Stop hook (.claude/settings.json) and CI (.github/workflows/checks.yml).
# Needs: shellcheck, python3, Podman or Docker, and the internet. Don't run it as root.
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1

shellcheck claude-box install.sh image/entry.sh scripts/check.sh
python3 -m unittest tests/test_proxy.py
python3 -m unittest tests/test_box.py

echo "All checks passed"
