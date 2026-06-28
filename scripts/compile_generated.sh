#!/usr/bin/env bash
# Compile a directory of ic-generated .erl files under current OTP, to prove the
# output is valid Erlang. ERL_LIBS exposes the vendored orber/ic headers so the
# erl_corba backend's -include_lib("orber/...") resolves.
#
# Usage: compile_generated.sh <generated_dir>
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIR="${1:-generated/erl_plain}"
IMAGE="${ERL_IMAGE:-erlang:26}"

docker run --rm -v "$ROOT":/work -w /work -e ERL_LIBS=/work/vendor/corba/lib "$IMAGE" \
  bash -c '
    cd "'"$DIR"'" || exit 2
    ok=0; fail=0; : >/tmp/err
    for f in *.erl; do
      if erlc -I . -o /tmp "$f" 2>>/tmp/err; then ok=$((ok+1)); else fail=$((fail+1)); fi
    done
    echo "# '"$DIR"': compiled=$ok failed=$fail"
    if [ "$fail" -gt 0 ]; then echo "--- errors ---"; head -30 /tmp/err; exit 1; fi
  '
