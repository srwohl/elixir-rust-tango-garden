-module(tango_lab_ffi).
-export([publish/2, start_dashboard/0, tango_host/0]).

tango_host() ->
    unicode:characters_to_binary(os:getenv("TANGO_HOST")).

start_dashboard() ->
    case os:getenv("TANGO_LAB_DASHBOARD_PORT") of
        false -> {ok, nil};
        Port ->
            case 'Elixir.TangoLab.Dashboard':start_link(list_to_integer(Port)) of
                {ok, _} -> {ok, nil};
                {error, Reason} -> {error, unicode:characters_to_binary(io_lib:format("~tp", [Reason]))}
            end
    end.

publish(ServerId, References) ->
    Path = os:getenv("TANGO_LAB_READY_FILE"),
    Temp = Path ++ ".tmp",
    ok = file:write_file(Temp, [[os:getpid(), "\n", ServerId, "\n"], [[Ior, "\n"] || Ior <- References]]),
    ok = file:rename(Temp, Path),
    nil.
