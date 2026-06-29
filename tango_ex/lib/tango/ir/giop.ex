defmodule Tango.IR.Giop do
  @moduledoc """
  Hand-authored IR nodes for the GIOP 1.0 / IOP transport framing structs.

  The Tango *type* IR is derived from `ic` (tango.idl). The GIOP framing structs
  live in GIOP.idl / IIOP.idl instead — but they are the same kind of artifact:
  ordinary CORBA structs/enums, pure CDR layout, version-frozen. Rather than wire
  up a second `ic` compile for a handful of tiny, never-changing definitions, we
  author them directly here in the exact IR shape `Tango.CDR.Interp` consumes, so
  the request/reply *headers* can be marshalled off the IR just like the bodies.

  Modelled (layouts verified against orber's `cdr_encode.erl`):

    * `ServiceContext`      — `{ulong context_id; sequence<octet> context_data}`
    * `ReplyStatusType`     — enum (1.0/1.1): NO_EXCEPTION/USER_EXCEPTION/
                              SYSTEM_EXCEPTION/LOCATION_FORWARD
    * `ReplyStatusType_1_2` — adds LOCATION_FORWARD_PERM, NEEDS_ADDRESSING_MODE
    * `TargetAddress`       — 1.2 addressing union switched on `short`
                              (KeyAddr=0 -> object_key). ProfileAddr/ReferenceAddr
                              are deferred: Tango/omniORB clients always address by
                              key, and the other two pull in the full IIOP profile
                              / IOR-addressing graph. Honest enrichment seam.
    * `RequestHeader_1_0`   — svc_ctx, request_id, response_expected, object_key,
                              operation, requesting_principal
    * `RequestHeader_1_1`   — == 1_0 plus `octet reserved[3]` after
                              response_expected. (That array lands exactly where
                              the 1.0 layout's alignment padding sits, so with
                              reserved = {0,0,0} the bytes are identical to 1_0 —
                              cross-checked in the diff test.)
    * `RequestHeader_1_2`   — REORDERED: request_id, response_flags(octet),
                              reserved[3], target(TargetAddress), operation,
                              service_context
    * `ReplyHeader_1_0`     — svc_ctx, request_id, reply_status
    * `ReplyHeader_1_2`     — REORDERED: request_id, reply_status, service_context

  (No `ReplyHeader_1_1` / `ReplyStatusType_1_1`: GIOP 1.1 reuses the 1.0 reply
  header and status enum unchanged.)

  Nested types are inlined (a `ServiceContextList` element carries the full
  `ServiceContext` struct; `target`/`reply_status` carry the full union/enum) —
  the same denormalization `Tango.IR.from_module/1` produces for nested types.

  ## What is NOT a CDR struct (the procedural remainder)

  Two facts can't be expressed as node layout and stay as a thin "wire profile":

    * the 12-byte GIOP *message* header (`"GIOP"` magic, version, flags, type, and
      the **back-patched size** computed after the body is encoded);
    * **GIOP 1.2 aligns the request/reply body to an 8-byte boundary** relative to
      message start (see `body_alignment/1`). 1.0/1.1 bodies follow with natural
      CDR alignment.

  These remain hand-written in `Tango.GIOP`; `body_alignment/1` records the rule
  declaratively so a generator can emit it per version.
  """

  @ir_version "0"

  @doc "All hand-authored GIOP node names."
  @spec names() :: [String.t()]
  def names,
    do:
      ~w(ServiceContext ReplyStatusType ReplyStatusType_1_2 TargetAddress
         RequestHeader_1_0 RequestHeader_1_1 RequestHeader_1_2
         ReplyHeader_1_0 ReplyHeader_1_2)

  @doc """
  Forced body alignment (bytes) for a GIOP version, or `nil` for natural CDR
  alignment. The single procedural framing fact that is not a CDR struct: GIOP
  1.2 starts the request/reply body on an 8-octet boundary; 1.0/1.1 do not.
  """
  @spec body_alignment({non_neg_integer(), non_neg_integer()}) :: pos_integer() | nil
  def body_alignment({1, 2}), do: 8
  def body_alignment({1, 1}), do: nil
  def body_alignment({1, 0}), do: nil

  @doc "Build the enveloped IR document for a GIOP node by name."
  @spec node(String.t()) :: map()
  def node(name) do
    Map.merge(raw(name), %{
      "ir_version" => @ir_version,
      "version" => nil,
      "source" => %{"from" => "hand-authored", "spec" => "GIOP 1.0 / IOP"}
    })
  end

  # ---- leaf node builders ------------------------------------------------
  defp ulong, do: %{"kind" => "primitive", "name" => "ulong"}
  defp octet, do: %{"kind" => "primitive", "name" => "octet"}
  defp short, do: %{"kind" => "primitive", "name" => "short"}
  defp boolean, do: %{"kind" => "primitive", "name" => "boolean"}
  defp string, do: %{"kind" => "string", "idl_bound" => nil, "profile_bound" => nil}
  # GIOP 1.1/1.2 `octet reserved[3]` — a fixed-length array, not a sequence.
  defp reserved3, do: %{"kind" => "array", "element" => octet(), "length" => 3}

  defp octet_seq,
    do: %{
      "kind" => "sequence",
      "element" => %{"kind" => "primitive", "name" => "octet"},
      "idl_bound" => nil,
      "profile_bound" => nil
    }

  defp service_context_list,
    do: %{
      "kind" => "sequence",
      "element" => raw("ServiceContext"),
      "idl_bound" => nil,
      "profile_bound" => nil
    }

  # ---- the framing structs -----------------------------------------------
  defp raw("ServiceContext") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/IOP/ServiceContext:1.0",
      "name" => "ServiceContext",
      "fields" => [
        %{"name" => "context_id", "type" => ulong()},
        %{"name" => "context_data", "type" => octet_seq()}
      ]
    }
  end

  defp raw("ReplyStatusType") do
    %{
      "kind" => "enum",
      "repo_id" => "IDL:omg.org/GIOP/ReplyStatusType_1_0:1.0",
      "name" => "ReplyStatusType",
      "members" => [
        %{"name" => "NO_EXCEPTION", "value" => 0},
        %{"name" => "USER_EXCEPTION", "value" => 1},
        %{"name" => "SYSTEM_EXCEPTION", "value" => 2},
        %{"name" => "LOCATION_FORWARD", "value" => 3}
      ]
    }
  end

  defp raw("ReplyStatusType_1_2") do
    %{
      "kind" => "enum",
      "repo_id" => "IDL:omg.org/GIOP/ReplyStatusType_1_2:1.0",
      "name" => "ReplyStatusType_1_2",
      "members" => [
        %{"name" => "NO_EXCEPTION", "value" => 0},
        %{"name" => "USER_EXCEPTION", "value" => 1},
        %{"name" => "SYSTEM_EXCEPTION", "value" => 2},
        %{"name" => "LOCATION_FORWARD", "value" => 3},
        %{"name" => "LOCATION_FORWARD_PERM", "value" => 4},
        %{"name" => "NEEDS_ADDRESSING_MODE", "value" => 5}
      ]
    }
  end

  # GIOP 1.2 TargetAddress: union switch(short). Only KeyAddr (the disposition
  # every Tango/omniORB client uses) is modelled; ProfileAddr/ReferenceAddr are
  # deferred enrichment seams (full IIOP profile / IOR-addressing graph).
  defp raw("TargetAddress") do
    %{
      "kind" => "union",
      "repo_id" => "IDL:omg.org/GIOP/TargetAddress:1.0",
      "name" => "TargetAddress",
      "discriminant" => short(),
      "default_case" => nil,
      "cases" => [
        %{"label" => "KeyAddr", "label_value" => 0, "field" => "object_key", "type" => octet_seq()}
      ]
    }
  end

  defp raw("RequestHeader_1_0") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/GIOP/RequestHeader_1_0:1.0",
      "name" => "RequestHeader_1_0",
      "fields" => [
        %{"name" => "service_context", "type" => service_context_list()},
        %{"name" => "request_id", "type" => ulong()},
        %{"name" => "response_expected", "type" => boolean()},
        %{"name" => "object_key", "type" => octet_seq()},
        %{"name" => "operation", "type" => string()},
        %{"name" => "requesting_principal", "type" => octet_seq()}
      ]
    }
  end

  defp raw("RequestHeader_1_1") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/GIOP/RequestHeader_1_1:1.0",
      "name" => "RequestHeader_1_1",
      "fields" => [
        %{"name" => "service_context", "type" => service_context_list()},
        %{"name" => "request_id", "type" => ulong()},
        %{"name" => "response_expected", "type" => boolean()},
        %{"name" => "reserved", "type" => reserved3()},
        %{"name" => "object_key", "type" => octet_seq()},
        %{"name" => "operation", "type" => string()},
        %{"name" => "requesting_principal", "type" => octet_seq()}
      ]
    }
  end

  defp raw("RequestHeader_1_2") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/GIOP/RequestHeader_1_2:1.0",
      "name" => "RequestHeader_1_2",
      "fields" => [
        %{"name" => "request_id", "type" => ulong()},
        # response_flags: octet bitfield (bit1 = response expected -> value 3).
        %{"name" => "response_flags", "type" => octet()},
        %{"name" => "reserved", "type" => reserved3()},
        %{"name" => "target", "type" => raw("TargetAddress")},
        %{"name" => "operation", "type" => string()},
        %{"name" => "service_context", "type" => service_context_list()}
      ]
    }
  end

  defp raw("ReplyHeader_1_0") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/GIOP/ReplyHeader_1_0:1.0",
      "name" => "ReplyHeader_1_0",
      "fields" => [
        %{"name" => "service_context", "type" => service_context_list()},
        %{"name" => "request_id", "type" => ulong()},
        %{"name" => "reply_status", "type" => raw("ReplyStatusType")}
      ]
    }
  end

  defp raw("ReplyHeader_1_2") do
    %{
      "kind" => "struct",
      "repo_id" => "IDL:omg.org/GIOP/ReplyHeader_1_2:1.0",
      "name" => "ReplyHeader_1_2",
      "fields" => [
        %{"name" => "request_id", "type" => ulong()},
        %{"name" => "reply_status", "type" => raw("ReplyStatusType_1_2")},
        %{"name" => "service_context", "type" => service_context_list()}
      ]
    }
  end
end
