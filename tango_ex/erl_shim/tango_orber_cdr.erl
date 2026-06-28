%% Thin shim exposing orber's CDR codec with a clean API for Elixir/tests.
%% Demonstrates the "orber road": reuse orber's battle-tested cdr_encode/decode
%% instead of our hand-rolled Tango.CDR. orber encodes big-endian (GIOP flag 0).
-module(tango_orber_cdr).
-include_lib("orber/src/orber_iiop.hrl").
-export([encode_call_info/5, zmqcallinfo_tc/0]).

%% A minimal GIOP env; version 1.2, default flags (big-endian encoding).
env() -> #giop_env{version = {1, 2}, flags = 0}.

zmqcallinfo_tc() ->
    {tk_struct, "IDL:Tango/ZmqCallInfo:1.0", "ZmqCallInfo",
     [{"version", tk_long},
      {"ctr", tk_ulong},
      {"method_name", {tk_string, 0}},
      {"oid", {tk_sequence, tk_octet, 0}},
      {"call_is_except", tk_boolean}]}.

%% Returns the big-endian CDR binary for a ZmqCallInfo.
%% Elixir passes strings/oids as binaries; orber's CDR codec wants charlists
%% (tk_string) and octet lists (tk_sequence<octet>).
encode_call_info(Version, Ctr, Method, Oid, IsExcept)
  when is_binary(Method), is_binary(Oid) ->
    Val = {'Tango_ZmqCallInfo', Version, Ctr,
           binary_to_list(Method), binary_to_list(Oid), IsExcept},
    cdr_encode:enc_type(env(), zmqcallinfo_tc(), Val).
