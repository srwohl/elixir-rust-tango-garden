#!/usr/bin/env escript
%%! -noshell
%% Compile the vendored chumak (pure-Erlang ZMQ) under current OTP and run a
%% PUB->SUB multipart self-test to confirm the library works on OTP 26.
main(_) ->
    Root = element(2, file:get_cwd()),
    Src  = filename:join(Root, "vendor/chumak/src"),
    Inc  = filename:join(Root, "vendor/chumak/include"),
    Ebin = filename:join(Root, "vendor/chumak/ebin"),
    ok = filelib:ensure_dir(filename:join(Ebin, "x")),
    io:format("OTP ~s; compile chumak~n", [erlang:system_info(otp_release)]),
    {Ok, Bad} = lists:foldl(
        fun(F, {O,B}) ->
            case compile:file(F, [{outdir, Ebin}, {i, Src}, {i, Inc}, return_errors]) of
                {ok,_} -> {O+1,B};
                Err -> io:format("  FAIL ~s: ~p~n",[filename:basename(F),Err]), {O,[F|B]}
            end end, {0,[]}, filelib:wildcard(filename:join(Src, "*.erl"))),
    io:format("  chumak compile: ok=~p fail=~p~n", [Ok, length(Bad)]),
    Bad =:= [] orelse halt(2),
    {ok,[App]} = file:consult(filename:join(Src, "chumak.app.src")),
    ok = file:write_file(filename:join(Ebin, "chumak.app"),
                         lists:flatten(io_lib:format("~p.~n",[App]))),
    true = code:add_patha(Ebin),
    {ok, _} = application:ensure_all_started(chumak),

    Port = 5571,
    {ok, Pub} = chumak:socket(pub),
    {ok, _}   = chumak:bind(Pub, tcp, "127.0.0.1", Port),
    {ok, Sub} = chumak:socket(sub),
    ok = chumak:subscribe(Sub, <<"evt">>),
    {ok, _}   = chumak:connect(Sub, tcp, "127.0.0.1", Port),
    timer:sleep(300),  %% let SUB subscription propagate

    Frames = [<<"evt-topic">>, <<1>>, <<"hello-chumak">>],
    Reader = spawn(fun() ->
        {ok, Msg} = chumak:recv_multipart(Sub),
        io:format("SELFTEST recv: ~p~n", [Msg])
    end),
    timer:sleep(100),
    ok = chumak:send_multipart(Pub, Frames),
    _ = Reader,
    timer:sleep(400),
    io:format("CHUMAK SELFTEST DONE~n", []),
    halt(0).
