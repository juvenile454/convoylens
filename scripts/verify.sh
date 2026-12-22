#!/usr/bin/env bash
# Runs every local verification gate. Usage: ./scripts/verify.sh [--ci]
#   --ci   always run `npm ci` in apps/desktop (default: only if node_modules is missing)
set -euo pipefail

FORCE_NPM_CI=0
for arg in "$@"; do
  case "$arg" in
    --ci) FORCE_NPM_CI=1 ;;
    -h|--help)
      echo "Usage: ./scripts/verify.sh [--ci]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: ./scripts/verify.sh [--ci]" >&2
      exit 2
      ;;
  esac
done

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "==> Version parity (Cargo.toml, Cargo.lock, package.json, package-lock.json, tauri.conf.json, App.tsx)"
python3 scripts/version_parity.py

echo "==> Dependencies on every target support the minimum Rust version"
python3 scripts/msrv_deps.py

echo "==> Rust formatting"
cargo fmt --all -- --check

echo "==> Rust workspace tests"
cargo test --workspace --locked

echo "==> Rust workspace clippy (-D warnings)"
cargo clippy --workspace --all-targets --locked -- -D warnings

echo "==> Core without default features"
cargo check -p convoylens-core --no-default-features --locked

echo "==> API documentation (rustdoc warnings are errors)"
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked -p convoylens-core -p convoylens-adapters

echo "==> crates.io packages (dry run, nothing is uploaded)"
cargo publish --workspace --exclude convoylens-desktop --dry-run --locked --allow-dirty

echo "==> Frontend typecheck, unit tests & production build"
(
  cd apps/desktop
  if [ "$FORCE_NPM_CI" -eq 1 ] || [ ! -d node_modules ]; then
    echo "--> npm ci"
    npm ci
  fi
  npm run typecheck
  npm test
  npm run build
)

echo "==> Third-party notices and license texts match the lockfiles"
python3 scripts/third_party.py --check

echo "==> Desktop binary with embedded frontend assets (custom-protocol)"
cargo check -p convoylens-desktop --features custom-protocol --locked

echo "==> All verification checks passed."
