#!/usr/bin/env bash
# The one check for this project. Exit 0 means everything passed.
# Used by: you, Claude's Stop hook (.claude/settings.json) and CI (.github/workflows/checks.yml).
# Needs: Rust, shellcheck, Podman or Docker, and the internet. Don't run it as root.
set -euo pipefail
cd "$(dirname "$0")/.."

shellcheck install.sh scripts/check.sh
cargo fmt --check
cargo clippy --quiet --locked --all-targets -- -D warnings
cargo test --locked --bins
cargo test --locked --test box

echo "All checks passed"
