-module(tango_test_ffi).
-export([reference/0, server_ready/1, await_stop/0]).

reference() ->
    case os:getenv("TANGO_TEST_REFERENCE") of
        false -> erlang:error(run_pixi_test_to_start_pytango);
        Value -> unicode:characters_to_binary(Value)
    end.

server_ready(Port) ->
    File = os:getenv("TANGO_TEST_READY_FILE"),
    Temp = File ++ ".tmp",
    ok = file:write_file(Temp, integer_to_binary(Port)),
    ok = file:rename(Temp, File),
    nil.

await_stop() ->
    io:get_line(""),
    nil.
