defmodule Tango.Device do
  @moduledoc """
  Behaviour for a Tango device served by `Tango.DeviceServer` — the server-side
  analogue of cppTango's `DeviceImpl` subclass.

  A device module owns an opaque state term (returned by `init/1`) and answers
  the core `Device` operations from it. `Tango.DeviceServer` serializes all
  callbacks through its GenServer, so implementations need no locking.

  Slice 1 covers the read-only identity operations (`name`, `state`, `status`).
  Commands and attributes (which may mutate state) arrive in later slices and
  will return `{result, new_state}` shapes.
  """

  @typedoc "Opaque per-device state owned by the implementation module."
  @type state :: term()

  @doc "Build the initial device state from start options."
  @callback init(keyword()) :: state()

  @doc "The device's Tango name, e.g. \"sys/elixir/1\"."
  @callback name(state()) :: binary()

  @doc "The current device state as a `Tango.DevState` atom."
  @callback dev_state(state()) :: atom()

  @doc "A human-readable status string. Defaults to a string built from state."
  @callback status(state()) :: binary()

  @doc """
  Handle a `command_inout`. `argin` is the decoded CORBA `Any` value (e.g. a
  binary for `DevString`, an integer for `DevLong`, `nil` for `DevVoid`).

  Return `{:ok, argout, new_state}` where `argout` is anything `Tango.CDR.enc_any/2`
  accepts (a typed tuple like `{:dev_long, 1}`, a bare binary = `DevString`, or
  `nil` = `DevVoid`), or `{:error, %Tango.DevFailed{}, new_state}` to raise a
  Tango user exception (e.g. `API_CommandNotFound` for an unknown command).
  """
  @callback command_inout(command :: binary(), argin :: term(), state()) ::
              {:ok, argout :: term(), state()}
              | {:error, Tango.DevFailed.t(), state()}

  @doc """
  Declare the device's commands as `DevCmdInfo_2` maps (for `command_list_query_2`
  / `command_query_2`), e.g.
  `%{cmd_name: "Echo", level: :OPERATOR, in_type: 8, out_type: 8,
     in_type_desc: "str", out_type_desc: "str"}`.
  """
  @callback commands(state()) :: [map()]

  @doc """
  Declare the device's attributes as spec maps, e.g.
  `%{name: "double_scalar", data_type: :dev_double, data_format: :SCALAR,
     writable: :READ_WRITE}`. `data_type` is a Tango scalar type atom
  (`:dev_double`, `:dev_long`, `:dev_string`, ...).
  """
  @callback attributes(state()) :: [map()]

  @doc """
  Read one attribute. Return `{:ok, value}` (a scalar, or a list for SPECTRUM) or
  `{:error, %Tango.DevFailed{}}`.
  """
  @callback read_attribute(name :: binary(), state()) ::
              {:ok, term()} | {:error, Tango.DevFailed.t()}

  @doc """
  Write one attribute. Return `{:ok, new_state}` or
  `{:error, %Tango.DevFailed{}, new_state}`.
  """
  @callback write_attribute(name :: binary(), value :: term(), state()) ::
              {:ok, state()} | {:error, Tango.DevFailed.t(), state()}

  @optional_callbacks status: 1,
                      command_inout: 3,
                      commands: 1,
                      attributes: 1,
                      read_attribute: 2,
                      write_attribute: 3
end
