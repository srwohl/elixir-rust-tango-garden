%% Hand-written server implementation for the DemoEcho::Echo interface.
%% orber's erl_corba backend drives this as a gen_server-style callback module:
%% each operation is Op(State, Args...) -> {reply, Result, State}.
-module('DemoEcho_Echo_impl').
-export([init/1, terminate/2, echoString/2]).

init(_Env)        -> {ok, []}.
terminate(_R, _S) -> ok.

%% string echoString(in string mesg)
echoString(State, Mesg) ->
    {reply, Mesg, State}.
