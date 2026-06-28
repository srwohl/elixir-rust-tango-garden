#!/usr/bin/env bash
# Dev-loop helper: run mix in the tango_ex project inside a modern Elixir/OTP-26
# container, with orber/ic + the orber CDR shim on the code path (so both the
# "plain" and "orber" marshalling roads are exercised). Fixes file ownership
# after (mix/docker write as root).
#
# Usage: scripts/mix.sh test         (or: deps.get, compile, format, ...)
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${ELIXIR_IMAGE:-elixir:1.17.3-otp-26}"
CMD=("$@"); [ ${#CMD[@]} -eq 0 ] && CMD=(test)

SHIM=/work/tango_ex/priv/orber_shim
docker run --rm -v "$ROOT":/work -w /work/tango_ex \
  -e ORBER_SHIM_EBIN="$SHIM" \
  -e ERL_FLAGS="-pa /work/vendor/corba/lib/orber/ebin -pa /work/vendor/corba/lib/ic/ebin -pa /work/vendor/chumak/ebin -pa $SHIM" \
  "$IMAGE" sh -c '
    mkdir -p priv/orber_shim
    erlc -I /work/vendor/corba/lib/orber/src -o priv/orber_shim erl_shim/*.erl 2>&1 | head
    mix '"$(printf '%q ' "${CMD[@]}")"'
  '
status=$?
docker run --rm -v "$ROOT":/work -w /work "$IMAGE" \
  chown -R "$(id -u):$(id -g)" tango_ex >/dev/null 2>&1
exit $status
