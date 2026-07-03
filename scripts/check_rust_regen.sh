#!/usr/bin/env bash
# Regen-idempotence guard (docs/15 §E, docs/17 T11): prove the committed
# generated Rust files are exactly what scripts/gen_rust.exs currently
# produces, so drift between the emitters and the checked-in output can never
# silently accumulate.
#
# Fresh emitter output is not itself rustfmt-clean (the templates emit
# compact one-line arms; the committed files were fmt'd after generation), so
# this normalizes with `cargo fmt` before diffing. That is normalization for
# the comparison, not an independent formatting gate: a diff surviving fmt
# means the *emitters* drifted from what's committed, which is the only
# thing this script checks (see docs/17: "add cargo fmt --check only if
# fresh emitter output already passes it" -- it does not, so this script
# does not add that separate gate).
#
# Usage: scripts/check_rust_regen.sh
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "# regenerating rust/ from scripts/gen_rust.exs"
if ! (cd "$ROOT" && scripts/mix.sh run ../scripts/gen_rust.exs); then
  echo "check_rust_regen: gen_rust.exs failed" >&2
  exit 1
fi

echo "# cargo fmt (normalizes fresh output to the committed style)"
(cd "$ROOT/rust" && cargo fmt --all)

GENERATED=(
  rust/tango-types/src/generated.rs
  rust/tango-types/src/canonical.rs
  rust/tango-server-api/src/server.rs
  rust/tango-server-api/src/facade.rs
  rust/tango-giop/src/giop.rs
  rust/fixtures
)

cd "$ROOT"
if git diff --exit-code -- "${GENERATED[@]}"; then
  echo "# check_rust_regen: clean -- emitters match the committed output"
  exit 0
else
  echo "check_rust_regen: regeneration produced a diff above -- the emitters" >&2
  echo "and the committed files have drifted; regenerate, cargo fmt, and commit." >&2
  exit 1
fi
