#!/usr/bin/env escript
%%! -noshell
%% Tango-style ZMQ event publisher on the BEAM: chumak PUB sends the 3-frame
%% heartbeat-shaped message [topic, endian-byte, CDR(ZmqCallInfo)] in a loop.
%% The CDR is hand-rolled little-endian to match omniORB's layout (verified
%% against interop/zmq/cdr_ref). Proves a BEAM process can emit Tango events.
main(_) ->
    Root = element(2, file:get_cwd()),
    true = code:add_patha(filename:join(Root, "vendor/chumak/ebin")),
    {ok, _} = application:ensure_all_started(chumak),

    Endpoint = {tcp, "0.0.0.0", 5563},
    {tcp, Host, Port} = Endpoint,
    {ok, Pub} = chumak:socket(pub),
    {ok, _}   = chumak:bind(Pub, tcp, Host, Port),
    Topic = <<"tango-evt">>,
    CDR = enc_zmqcallinfo(1, 42, "ping", <<"ab">>, false),
    io:format("PUB bound ~p; ZmqCallInfo CDR (~p bytes): ~s~n",
              [Endpoint, byte_size(CDR), bin2hex(CDR)]),
    loop(Pub, Topic, CDR, 0).

loop(Pub, Topic, CDR, N) ->
    ok = chumak:send_multipart(Pub, [Topic, <<1>>, CDR]),  % endian 1 = little
    timer:sleep(200),
    loop(Pub, Topic, CDR, N+1).

%% Hand-rolled CORBA CDR (little-endian, stream offset 0) for ZmqCallInfo =
%% { long version; unsigned long ctr; string method_name; seq<octet> oid;
%%   boolean call_is_except }. Alignment padding is zero-filled (omniORB leaves
%% it uninitialized but the decoder skips it).
enc_zmqcallinfo(Version, Ctr, Method, Oid, IsExcept) ->
    MethodZ = <<(list_to_binary(Method))/binary, 0>>,   % NUL-terminated
    MLen = byte_size(MethodZ),
    Head = <<Version:32/little, Ctr:32/little, MLen:32/little, MethodZ/binary>>,
    Pad  = (4 - (byte_size(Head) rem 4)) rem 4,          % align oid length to 4
    OLen = byte_size(Oid),
    Bool = case IsExcept of true -> 1; false -> 0 end,
    <<Head/binary, 0:(Pad*8), OLen:32/little, Oid/binary, Bool:8>>.

bin2hex(Bin) ->
    list_to_binary([io_lib:format("~2.16.0b", [B]) || <<B>> <= Bin]).
