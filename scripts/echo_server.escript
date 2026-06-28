#!/usr/bin/env escript
%%! -noshell
%% Stand up a DemoEcho::Echo server on Erlang orber and publish its IOR.
%% Assumes ic and orber were already compiled into their vendored ebin dirs
%% (scripts/build_orber.escript). Keeps the node alive so an external omniORB
%% client can connect. Writes the stringified IOR to interop/echo/echo.ior.
main(_) ->
    Root = element(2, file:get_cwd()),
    IcEbin    = filename:join(Root, "vendor/corba/lib/ic/ebin"),
    OrberEbin = filename:join(Root, "vendor/corba/lib/orber/ebin"),
    IcInc     = filename:join(Root, "vendor/corba/lib/ic/include"),
    GenDir    = filename:join(Root, "generated/echo"),
    ImplDir   = filename:join(Root, "interop/echo"),
    IorFile   = filename:join(ImplDir, "echo.ior"),
    true = code:add_patha(IcEbin),
    true = code:add_patha(OrberEbin),
    ok = filelib:ensure_dir(filename:join(GenDir, "x")),

    io:format("OTP ~s; gen + compile Echo~n", [erlang:system_info(otp_release)]),
    ok = ic:gen(filename:join(Root, "idl/Echo.idl"),
                [{be, erl_corba}, {outdir, GenDir}]),
    Co = [{outdir, GenDir}, {i, GenDir}, {i, IcInc}, report_errors],
    Compile = fun(F) ->
        case compile:file(F, Co) of
            {ok, _} -> ok;
            Err -> io:format("compile ~s FAILED: ~p~n", [F, Err]), halt(2)
        end end,
    lists:foreach(Compile, filelib:wildcard(filename:join(GenDir, "*.erl"))),
    Compile(filename:join(ImplDir, "DemoEcho_Echo_impl.erl")),
    true = code:add_patha(GenDir),

    io:format("boot orber~n", []),
    application:set_env(mnesia, dir, "/tmp/orber_mnesia_echo"),
    catch mnesia:create_schema([node()]),
    ok = mnesia:start(),
    ok = orber:install([node()], [{ifr_storage_type, ram_copies}]),
    ok = application:start(orber),
    io:format("orber up: port=~p giop=~p~n",
              [orber:iiop_port(), orber:giop_version()]),

    Obj = 'DemoEcho_Echo':oe_create(),
    IOR = corba:object_to_string(Obj),
    ok = file:write_file(IorFile, IOR),
    io:format("ECHO READY ior_file=~s len=~p~n", [IorFile, length(IOR)]),
    io:format("~s~n", [IOR]),
    %% stay alive for the client
    timer:sleep(infinity).
