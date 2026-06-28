defmodule Tango.Device do
  @moduledoc """
  Behaviour for a Tango device served by `Tango.Device.Server` — the server-side
  analogue of cppTango's `DeviceImpl` subclass (phase 08, the `BY_DEVICE`
  topology; the legacy `Tango.DeviceServer` is the frozen reference oracle).

  A device module owns an opaque state term (returned by `init/1`) and answers
  the core `Device` operations from it. Its `Tango.Device.Server` process
  serializes all callbacks through one mailbox, so implementations need no
  locking. Prefer `use Tango.Device`, which injects this behaviour plus
  overridable defaults for the optional callbacks and static-introspection
  caching; only `init/1`, `name/1`, and `dev_state/1` are then mandatory.

  Real devices often cross from Tango semantics into user-defined hardware I/O.
  These callbacks are that semantic boundary, but they do not have to be the
  blocking I/O boundary. If a read/write/command talks to slow hardware, prefer a
  supervised worker, `Task.Supervisor`, port/NIF wrapper, or cache process with an
  explicit timeout. Polling uses the same read semantics, so a callback that may
  block longer than its poll period should usually return cached data or delegate
  to a bounded worker instead of monopolizing the device process.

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

  Implementations may read live hardware, return a cached value, or call a
  bounded worker. For slow or shared hardware, cached reads with explicit quality
  / error reporting are usually better than blocking the device process and every
  poll that depends on it.
  """
  @callback read_attribute(name :: binary(), state()) ::
              {:ok, term()} | {:error, Tango.DevFailed.t()}

  @doc """
  Write one attribute. Return `{:ok, new_state}` or
  `{:error, %Tango.DevFailed{}, new_state}`.

  Slow writes should be isolated the same way as slow reads: use a hardware
  worker, bounded task, or command-specific state machine when the physical
  operation may outlive a normal Tango request timeout.
  """
  @callback write_attribute(name :: binary(), value :: term(), state()) ::
              {:ok, state()} | {:error, Tango.DevFailed.t(), state()}

  @optional_callbacks status: 1,
                      command_inout: 3,
                      commands: 1,
                      attributes: 1,
                      read_attribute: 2,
                      write_attribute: 3

  @doc """
  Make a module a Tango device with the conventional boilerplate filled in
  (phase 08, B5 — the `use Tango.Device` ergonomics).

  `use Tango.Device` injects `@behaviour Tango.Device` and overridable defaults
  for every *optional* callback, so a minimal device implements only the three
  required ones (`init/1`, `name/1`, `dev_state/1`) and overrides the rest as
  needed:

    * `status/1` → `"The device is in <state> state."`
    * `commands/1` / `attributes/1` → `[]` (no commands/attributes)
    * `command_inout/3` → `API_CommandNotFound`
    * `read_attribute/2` / `write_attribute/3` → `API_AttrNotFound`

  ## Static-introspection caching

  `attributes/1` and `commands/1` are state-independent for almost every device,
  yet were re-derived on every read/config/command query. By default a device is
  `introspection: :static`: `Tango.Device.Server` calls these **once** at `init`
  (and once per explicit `Init`) and caches the result, so the per-request path
  never rebuilds the matrix. A device whose declared surface really does change
  with state opts out with `use Tango.Device, introspection: :dynamic`, and the
  callbacks are invoked live on every query as before.
  """
  defmacro __using__(opts) do
    introspection = Keyword.get(opts, :introspection, :static)

    unless introspection in [:static, :dynamic] do
      raise ArgumentError,
            "use Tango.Device expects :introspection to be :static or :dynamic, " <>
              "got: #{inspect(introspection)}"
    end

    quote do
      @behaviour Tango.Device

      @doc false
      def __tango_introspection__, do: unquote(introspection)

      @impl Tango.Device
      def status(state), do: "The device is in #{dev_state(state)} state."

      @impl Tango.Device
      def commands(_state), do: []

      @impl Tango.Device
      def attributes(_state), do: []

      @impl Tango.Device
      def command_inout(command, _argin, state) do
        {:error,
         Tango.DevFailed.error(
           "API_CommandNotFound",
           "Command #{command} not found",
           inspect(__MODULE__)
         ), state}
      end

      @impl Tango.Device
      def read_attribute(name, _state) do
        {:error,
         Tango.DevFailed.error(
           "API_AttrNotFound",
           "Attribute #{name} not found",
           inspect(__MODULE__)
         )}
      end

      @impl Tango.Device
      def write_attribute(name, _value, state) do
        {:error,
         Tango.DevFailed.error(
           "API_AttrNotFound",
           "Attribute #{name} not found",
           inspect(__MODULE__)
         ), state}
      end

      defoverridable status: 1,
                     commands: 1,
                     attributes: 1,
                     command_inout: 3,
                     read_attribute: 2,
                     write_attribute: 3
    end
  end

  @doc """
  The introspection mode (`:static` | `:dynamic`) a device module declares via
  `use Tango.Device`. Plain `@behaviour Tango.Device` modules (no macro) are
  treated as `:dynamic` — their `attributes/1`/`commands/1` are called live.
  """
  @spec introspection_mode(module()) :: :static | :dynamic
  def introspection_mode(mod) do
    if function_exported?(mod, :__tango_introspection__, 0),
      do: mod.__tango_introspection__(),
      else: :dynamic
  end

  @doc "The device's declared attribute specs, or `[]` if it declares none."
  @spec declared_attributes(module(), term()) :: [map()]
  def declared_attributes(mod, state) do
    if function_exported?(mod, :attributes, 1), do: mod.attributes(state), else: []
  end

  @doc "The device's declared command infos, or `[]` if it declares none."
  @spec declared_commands(module(), term()) :: [map()]
  def declared_commands(mod, state) do
    if function_exported?(mod, :commands, 1), do: mod.commands(state), else: []
  end
end
