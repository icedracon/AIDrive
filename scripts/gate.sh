#!/usr/bin/env bash
# Pre-release checks. Compiles the workspace, so run one at a time per machine.
# The database and API flows are separate: scripts/db-check.sh, scripts/api-check.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in deny audit; do
    cargo "$tool" --version >/dev/null 2>&1 || { echo "cargo-$tool is not installed; the gate cannot pass without it" >&2; exit 1; }
done
python="$(command -v python3 || command -v python)"

cargo deny check
cargo audit
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
"$python" -I -B scripts/test-audit-publication.py
"$python" -I -B scripts/test-public-snapshot.py
echo "gate passed"
