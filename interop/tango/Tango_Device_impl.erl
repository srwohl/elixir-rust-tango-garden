%% Minimal server implementation for the Tango `Device` interface, enough to
%% prove an omniORB client can invoke a real Tango IDL interface served by orber.
%% Only the two operations exercised by the interop client are implemented;
%% the rest of the (large) Device interface is intentionally left out.
-module('Tango_Device_impl').
-export([init/1, terminate/2, '_get_name'/1, '_get_state'/1, ping/1]).

init(_Env)        -> {ok, []}.
terminate(_R, _S) -> ok.

%% readonly attribute string name
'_get_name'(State)  -> {reply, "tango-elixir-test-device", State}.

%% readonly attribute DevState state  -> Tango enum, mapped to an atom
'_get_state'(State) -> {reply, 'ON', State}.

%% void ping() raises(DevFailed)
ping(State)         -> {reply, ok, State}.
