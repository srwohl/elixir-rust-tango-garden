# `:live_db` tests need a real Tango Database (localhost:10000) reachable from the
# test VM (run with `DOCKER_NET=host ./scripts/mix.sh test --include live_db`); the
# default suite stays hermetic.
ExUnit.start(exclude: [:live_db])
