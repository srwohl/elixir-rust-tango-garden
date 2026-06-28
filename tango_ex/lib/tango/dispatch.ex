defmodule Tango.Dispatch do
  @moduledoc """
  The thin, wire-neutral router (phase 08). Resolve a decoded `Tango.Op`'s
  `target` to the owning device process through the instance `Registry`, hand it
  the operation, and return the `Tango.Reply`/`Tango.Fault` the wire adapter
  encodes.

  There is no central `objects` map and no shared lock — the device process *is*
  the lock for its object. An unknown target yields a CORBA `OBJECT_NOT_EXIST`
  system fault. Since B1 this sees only semantic ops (never bytes): the
  `Tango.Wire` adapter decodes/encodes on either side.

  ## Telemetry (B5)

  Every dispatch is a `:telemetry` span at `[:tango, :dispatch]` — the single,
  wire-neutral funnel through which all listeners' requests flow:

    * `[:tango, :dispatch, :start]` — `measurements: %{monotonic_time, system_time}`,
      `metadata: %{registry, target, op}` (`op` is the short op name, e.g. `"Ping"`).
    * `[:tango, :dispatch, :stop]` — `measurements: %{duration, ...}`, the start
      metadata plus `status: :ok | :user_fault | :system_fault | :not_found`.
    * `[:tango, :dispatch, :exception]` — if the device callback raises.

  Attach a handler (or `Tango.Telemetry`/the dashboard) to observe per-op latency,
  fault rates, and throughput with zero coupling to the codecs or transports.
  """

  @object_not_exist "IDL:omg.org/CORBA/OBJECT_NOT_EXIST:1.0"

  @spec dispatch(atom() | pid(), Tango.Op.t()) :: Tango.Reply.t() | Tango.Fault.t()
  def dispatch(registry, %{target: target} = op) do
    meta = %{registry: registry, target: target, op: op_name(op)}

    :telemetry.span([:tango, :dispatch], meta, fn ->
      result = route(registry, op)
      {result, Map.put(meta, :status, status(result))}
    end)
  end

  defp route(registry, %{target: target} = op) do
    case Registry.lookup(registry, target) do
      [{pid, _}] ->
        # No artificial server-side cap: the device process is this object's
        # serialization domain, and the connecting client owns its own timeout.
        GenServer.call(pid, {:dispatch, op}, :infinity)

      [] ->
        Tango.Fault.system(@object_not_exist)
    end
  end

  # The bare op struct name (e.g. `Tango.Op.Ping` -> "Ping") for telemetry tags.
  defp op_name(%mod{}), do: mod |> Module.split() |> List.last()
  defp op_name(_), do: "Unknown"

  defp status(%Tango.Reply{}), do: :ok
  defp status(%Tango.Fault{kind: :user}), do: :user_fault
  defp status(%Tango.Fault{kind: :system, id: @object_not_exist}), do: :not_found
  defp status(%Tango.Fault{kind: :system}), do: :system_fault
  defp status(_), do: :unknown
end
