#!/usr/bin/env escript
%%! -noshell
%% Build the vendored `ic` IDL compiler from erlang/corba against the *current*
%% OTP this escript runs under, then run ic:gen/2 on a target IDL file.
%%
%% Usage: build_and_gen.escript <ic_dir> <idl_file> <outdir> <backend>
%%   backend = erl_corba | erl_plain | erl_genserv
%%
%% Exit code 0 = ic:gen returned ok. Non-zero = build or gen failure.
%% All diagnostics go to stdout so the harness can capture a full log.

main([IcDir, Idl, OutDir, BackendStr]) ->
    io:format("== OTP release: ~s  (erts ~s) ==~n",
              [erlang:system_info(otp_release), erlang:system_info(version)]),
    Src = filename:join(IcDir, "src"),
    Ebin = filename:join(IcDir, "ebin"),
    Inc = filename:join(IcDir, "include"),
    ok = filelib:ensure_dir(filename:join(Ebin, "x")),

    %% ---- 1. Generate the yecc parser ---------------------------------------
    Yrl = filename:join(Src, "icparse.yrl"),
    Pre = filename:join(Src, "icyeccpre.hrl"),
    ParserErl = filename:join(Src, "icparse.erl"),
    io:format("~n== [1] yecc:file(~s) ==~n", [Yrl]),
    case yecc:file(Yrl, [{includefile, Pre}, {parserfile, ParserErl}, {verbose, false}]) of
        {ok, _}        -> io:format("  parser generated -> ~s~n", [ParserErl]);
        {ok, _, Ws}    -> io:format("  parser generated (warnings: ~p)~n", [Ws]);
        Err            -> io:format("  YECC FAILED: ~p~n", [Err]), halt(2)
    end,

    %% ---- 2. Compile every ic source module ---------------------------------
    io:format("~n== [2] compile ic modules (erlc-equivalent) ==~n", []),
    Files = filelib:wildcard(filename:join(Src, "*.erl")),
    %% COMPILERVSN is normally injected by the OTP build (-D'COMPILERVSN=...').
    %% ERL_LIBS (set by the wrapper) lets -include_lib("ic/...") resolve to the
    %% vendored tree.
    Opts = [{outdir, Ebin}, {i, Src}, {i, Inc},
            {d, 'COMPILERVSN', "corba-5.2.2"},
            return_errors, return_warnings],
    {Ok, Failed} =
        lists:foldl(
          fun(F, {OkA, BadA}) ->
              case compile:file(F, Opts) of
                  {ok, M}        -> {[M | OkA], BadA};
                  {ok, M, _W}    -> {[M | OkA], BadA};
                  {error, E, _W} -> io:format("  FAIL ~s~n    ~p~n",
                                              [filename:basename(F), E]),
                                    {OkA, [F | BadA]};
                  error          -> io:format("  FAIL ~s (error)~n",
                                              [filename:basename(F)]),
                                    {OkA, [F | BadA]}
              end
          end, {[], []}, Files),
    io:format("  compiled ~p modules, ~p failed~n", [length(Ok), length(Failed)]),
    case Failed of
        [] -> ok;
        _  -> io:format("  *** ic does not build cleanly on this OTP ***~n", []),
              halt(3)
    end,
    true = code:add_patha(Ebin),

    %% ---- 3. Run ic:gen on the target IDL -----------------------------------
    Backend = list_to_atom(BackendStr),
    ok = filelib:ensure_dir(filename:join(OutDir, "x")),
    GenOpts = [{be, Backend},
               {outdir, OutDir}],
    io:format("~n== [3] ic:gen(~s, [{be,~p},{outdir,~s}]) ==~n",
              [Idl, Backend, OutDir]),
    Result =
        try ic:gen(Idl, GenOpts)
        catch C:R:St ->
            io:format("  *** ic:gen raised ~p:~p ***~n  ~p~n", [C, R, St]),
            {caught, C, R}
        end,
    io:format("~n== ic:gen RESULT: ~p ==~n", [Result]),
    Gen = filelib:wildcard(filename:join(OutDir, "*")),
    io:format("== generated ~p files ==~n", [length(Gen)]),
    [io:format("    ~s~n", [filename:basename(G)]) || G <- lists:sort(Gen)],
    case Result of
        ok -> halt(0);
        _  -> halt(4)
    end;
main(A) ->
    io:format("bad args: ~p~n", [A]), halt(1).
