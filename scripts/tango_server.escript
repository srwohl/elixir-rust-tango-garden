#!/usr/bin/env escript
%%! -noshell
%% Serve the Tango `Device` interface on Erlang orber and publish its IOR.
%% Compiles the erl_corba-generated Tango stubs (needs orber headers via
%% ERL_LIBS) plus the hand-written Tango_Device_impl, boots orber, creates a
%% Device object, writes the IOR, and stays alive for an omniORB client.
main(_) ->
    Root = element(2, file:get_cwd()),
    IcEbin    = filename:join(Root, "vendor/corba/lib/ic/ebin"),
    OrberEbin = filename:join(Root, "vendor/corba/lib/orber/ebin"),
    IcInc     = filename:join(Root, "vendor/corba/lib/ic/include"),
    Gen       = filename:join(Root, "generated/erl_corba"),
    ImplDir   = filename:join(Root, "interop/tango"),
    IorFile   = filename:join(ImplDir, "tango.ior"),
    [true = code:add_patha(D) || D <- [IcEbin, OrberEbin]],

    io:format("OTP ~s; compile Tango erl_corba stubs~n",
              [erlang:system_info(otp_release)]),
    Co = [{outdir, Gen}, {i, Gen}, {i, IcInc}, report_errors],
    Compile = fun(F) ->
        case compile:file(F, Co) of
            {ok, _} -> ok;
            Err -> io:format("compile ~s FAILED: ~p~n", [F, Err]), halt(2)
        end end,
    lists:foreach(Compile, filelib:wildcard(filename:join(Gen, "*.erl"))),
    Compile(filename:join(ImplDir, "Tango_Device_impl.erl")),
    true = code:add_patha(Gen),

    io:format("boot orber~n", []),
    application:set_env(mnesia, dir, "/tmp/orber_mnesia_tango"),
    catch mnesia:create_schema([node()]),
    ok = mnesia:start(),
    ok = orber:install([node()], [{ifr_storage_type, ram_copies}]),
    ok = application:start(orber),
    io:format("orber up: port=~p giop=~p~n",
              [orber:iiop_port(), orber:giop_version()]),

    Obj = 'Tango_Device':oe_create(),
    IOR = corba:object_to_string(Obj),
    ok = file:write_file(IorFile, IOR),
    io:format("TANGO READY ior_file=~s len=~p~n", [IorFile, length(IOR)]),
    io:format("~s~n", [IOR]),
    timer:sleep(infinity).
