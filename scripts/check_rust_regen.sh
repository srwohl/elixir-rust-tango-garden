#!/usr/bin/env bash
# Historical emitter comparison (docs/15 §E, docs/17 T11). This is not a
# Rust release check: runtime sources have evolved beyond the templates.
# Format scratch outputs before comparing; never modify the working tree.
#
# Usage: scripts/check_rust_regen.sh
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Keep the historical comparison available without overwriting runtime sources.
OUT="$(mktemp -d)" || exit 1
trap 'rm -rf -- "$OUT"' EXIT

echo "# generating historical Rust outputs in a scratch directory"
if ! (cd "$ROOT" && TANGO_RUST_GEN_OUT="$OUT" scripts/mix.sh run ../scripts/gen_rust.exs); then
  echo "check_rust_regen: gen_rust.exs failed" >&2
  exit 1
fi

GENERATED=(
  rust/tango-types/src/generated.rs
  rust/tango-types/src/canonical.rs
  rust/tango-server/src/idl/server.rs
  rust/tango-server/src/idl/facade.rs
  rust/tango-giop/src/giop.rs
)

status=0
for path in "${GENERATED[@]}"; do
  rustfmt --edition 2021 "$OUT/$path" || exit 1
  diff -u "$ROOT/$path" "$OUT/$path" || status=1
done
diff -ur "$ROOT/experiments/legacy-wire-fixtures" "$OUT/fixtures" || status=1
if (( status != 0 )); then
  echo "check_rust_regen: historical emitter output differs; do not overwrite the current runtime." >&2
fi
exit "$status"
