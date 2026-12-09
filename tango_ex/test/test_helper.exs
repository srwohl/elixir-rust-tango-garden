# `:live_db` / `:live_tango` tests need a real Tango Database (localhost:10000)
# and TangoTest device reachable from the test VM (run with
# `DOCKER_NET=host ./scripts/mix.sh test --include live_tango`); the default suite
# stays hermetic.
# Put the ic-generated CORBA typecodes (repo-root generated/erl_corba) on the
# code path so the IR round-trip golden test can call Tango_<Type>.tc/0.
Code.append_path(Path.expand("../../generated/erl_corba", __DIR__))

# Native QUIC is opt-in: MIX_ENV=quic mix test --include quic <test-file>.
ExUnit.start(exclude: [:live_db, :live_tango, :quic])
