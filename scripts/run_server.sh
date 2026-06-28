#!/usr/bin/env bash
# Run the pure-Elixir Tango device server as a long-lived instance inside the
# modern Elixir/OTP-26 container (the host's Elixir may be too old). Uses
# --network host so the container shares the host network: the listen port is
# reachable by stock clients (Jive/PyTango) and TANGO_HOST=localhost:<port>
# reaches a Database running on the host.
#
# Forwards the run-script env vars (see scripts/run_device_server.exs):
#   DEV_NAME OBJECT_KEY BIND_IP PORT ADVERTISE_HOST IOR_FILE TANGO_HOST TANGO_TRACE
#
# Usage:
#   TANGO_TRACE=1 DEV_NAME=sys/elixir/1 TANGO_HOST=localhost:10000 \
#     scripts/run_server.sh
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${ELIXIR_IMAGE:-elixir:1.17.3-otp-26}"

SHIM=/work/tango_ex/priv/orber_shim
docker run --rm --init --network host \
  -v "$ROOT":/work -w /work/tango_ex \
  -e DEV_NAME -e OBJECT_KEY -e BIND_IP -e PORT -e ADVERTISE_HOST \
  -e IOR_FILE -e TANGO_HOST -e TANGO_TRACE \
  -e ORBER_SHIM_EBIN="$SHIM" \
  -e ELIXIR_ERL_OPTIONS="+Bd" \
  -e ERL_FLAGS="-pa /work/vendor/corba/lib/orber/ebin -pa /work/vendor/corba/lib/ic/ebin -pa /work/vendor/chumak/ebin -pa $SHIM" \
  "$IMAGE" sh -c '
    mkdir -p priv/orber_shim
    erlc -I /work/vendor/corba/lib/orber/src -o priv/orber_shim erl_shim/*.erl 2>&1 | head
    exec mix run /work/scripts/run_device_server.exs
  '
status=$?
docker run --rm -v "$ROOT":/work -w /work "$IMAGE" \
  chown -R "$(id -u):$(id -g)" tango_ex >/dev/null 2>&1
exit $status
