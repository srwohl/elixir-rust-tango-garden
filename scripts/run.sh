#!/usr/bin/env bash
# Run the ic build+gen experiment inside a stock current-OTP container.
# The container provides ONLY a clean modern Erlang; `ic` is built from the
# vendored erlang/corba source at runtime -- nothing old is used as a runtime.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${ERL_IMAGE:-erlang:26}"
IDL="${1:-vendor/tango-idl/include/tango.idl}"
OUTDIR="${2:-generated/erl_corba}"
BACKEND="${3:-erl_corba}"

mkdir -p "$ROOT/$OUTDIR"

# Apply our local fixes to the vendored erlang/corba tree (idempotent: skip a
# patch that is already applied). Keeps both backends compilable after a fresh
# `git clone` of vendor/corba.
if [ -d "$ROOT/vendor/corba/.git" ]; then
  for p in "$ROOT"/patches/*.patch; do
    [ -e "$p" ] || continue
    if git -C "$ROOT/vendor/corba" apply --reverse --check "$p" >/dev/null 2>&1; then
      echo "# patch already applied: $(basename "$p")"
    elif git -C "$ROOT/vendor/corba" apply "$p" 2>/dev/null; then
      echo "# patch applied: $(basename "$p")"
    else
      echo "# WARN: could not apply $(basename "$p")" >&2
    fi
  done
fi

echo "# image=$IMAGE backend=$BACKEND idl=$IDL out=$OUTDIR"

docker run --rm -v "$ROOT":/work -w /work \
  -e ERL_LIBS=/work/vendor/corba/lib "$IMAGE" \
  escript scripts/build_and_gen.escript \
    vendor/corba/lib/ic "$IDL" "$OUTDIR" "$BACKEND"
