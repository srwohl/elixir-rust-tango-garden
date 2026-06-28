#!/usr/bin/env escript
%%! -noshell
%% Build the vendored orber (pure Erlang) under current OTP and START it.
%% Proper build order: first run ic on orber's bundled CosNaming COSS IDL so the
%% generated CosNaming.hrl etc. exist, then compile all orber modules, then boot
%% (mnesia + orber:install + orber:start) and report the IIOP listen port.
%% This is the gating prerequisite for Q2 (orber<->omniORB interop).

main(_) ->
    io:format("OTP ~s~n", [erlang:system_info(otp_release)]),
    Root = element(2, file:get_cwd()),
    Base = filename:join(Root, "vendor/corba/lib/orber"),
    Src  = filename:join(Base, "src"),
    Inc  = filename:join(Base, "include"),
    Ebin = filename:join(Base, "ebin"),
    Coss = filename:join(Base, "COSS/CosNaming"),
    IcEbin = filename:join(Root, "vendor/corba/lib/ic/ebin"),
    IcInc  = filename:join(Root, "vendor/corba/lib/ic/include"),
    ok = filelib:ensure_dir(filename:join(Ebin, "x")),
    true = code:add_patha(IcEbin),

    %% ---- 1. Generate CosNaming stubs from orber's COSS IDL ----------------
    %% Order matters and mirrors orber's COSS Makefile: ext FIRST, then
    %% cos_naming.idl LAST. cos_naming_ext.idl #includes cos_naming.idl, and ic
    %% does not re-emit records for included files -- so generating ext writes an
    %% empty CosNaming.hrl. Generating cos_naming.idl last makes the
    %% record-bearing CosNaming.hrl win. The {this,...} flags select which
    %% interfaces get server-side (_impl) generation, matching the Makefile.
    io:format("~n== [1] ic:gen CosNaming COSS IDL ==~n"),
    ok = file:set_cwd(Coss),
    gen("cos_naming_ext.idl", [{this, "CosNaming::NamingContext"},
                               {this, "CosNaming::NamingContextExt"}]),
    gen("cos_naming.idl",     [{this, "CosNaming::NamingContext"}]),
    ok = file:set_cwd(Root),

    %% orber's own core IDL (mirrors lib/orber/src/Makefile IDL-GENERATED):
    %% erlang.idl -> oe_erlang, CORBA.idl -> oe_CORBA,
    %% OrberIFR.idl (+{this,"Orber::IFR"}) -> oe_OrberIFR. Generated into src/.
    io:format("~n== [1b] ic:gen orber core IDL ==~n"),
    ErlangIdl = filename:join(IcInc, "erlang.idl"),
    ok = file:set_cwd(Src),
    gen(ErlangIdl,      []),
    gen("CORBA.idl",    []),
    gen("OrberIFR.idl", [{this, "Orber::IFR"}]),
    ok = file:set_cwd(Root),

    %% ---- 2. Compile orber + generated CosNaming modules -------------------
    io:format("~n== [2] compile orber ==~n"),
    Opts = [{outdir, Ebin}, {i, Src}, {i, Inc}, {i, IcInc}, {i, Coss},
            {d, 'COMPILERVSN', "corba-5.2.2"}, return_errors, return_warnings],
    Files = filelib:wildcard(filename:join(Src, "*.erl"))
            ++ filelib:wildcard(filename:join(Coss, "*.erl")),
    {Ok, Bad} = lists:foldl(
        fun(F, {O, B}) ->
            case compile:file(F, Opts) of
                {ok,_} -> {O+1,B}; {ok,_,_} -> {O+1,B};
                Err -> io:format("  FAIL ~s: ~p~n",[filename:basename(F),Err]), {O,[F|B]}
            end end, {0,[]}, Files),
    io:format("  orber compile: ok=~p fail=~p~n", [Ok, length(Bad)]),
    case Bad of [] -> ok; _ -> halt(3) end,

    %% ---- 3. .app from .app.src, boot -------------------------------------
    {ok,[App]} = file:consult(filename:join(Src,"orber.app.src")),
    ok = file:write_file(filename:join(Ebin,"orber.app"),
                         lists:flatten(io_lib:format("~p.~n",[App]))),
    true = code:add_patha(Ebin),

    io:format("~n== [3] boot orber ==~n"),
    %% Keep mnesia off the mounted volume so every --rm run starts from a clean
    %% schema (avoids "Orber Mnesia Table(s) already exist").
    application:set_env(mnesia, dir, "/tmp/orber_mnesia"),
    try
        catch mnesia:create_schema([node()]),
        ok = mnesia:start(),
        ok = orber:install([node()], [{ifr_storage_type, ram_copies}]),
        ok = application:start(orber),
        io:format("  ORBER STARTED ok~n"),
        io:format("  iiop_port = ~p~n", [orber:iiop_port()]),
        io:format("  domain    = ~p~n", [orber:domain()]),
        io:format("  giop ver  = ~p~n", [orber:giop_version()]),
        halt(0)
    catch C:R:St ->
        io:format("  ORBER BOOT FAILED: ~p:~p~n  ~p~n",[C,R,St]), halt(4)
    end.

gen(File, Extra) ->
    case ic:gen(File, [{be, erl_corba}, {outdir, "."} | Extra]) of
        ok -> io:format("  gen ~s ok~n", [File]);
        E  -> io:format("  gen ~s FAILED: ~p~n", [File, E]), halt(2)
    end.
