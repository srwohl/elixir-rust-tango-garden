defmodule Tango.DevState do
  @moduledoc """
  The Tango `DevState` enum, shared by the client and the device server.

  The order is the canonical Tango enum order, so the integer value is the CDR
  wire encoding (a CORBA enum is marshalled as an `unsigned long`).
  """

  @states ~w(ON OFF CLOSE OPEN INSERT EXTRACT MOVING STANDBY FAULT INIT
             RUNNING ALARM DISABLE UNKNOWN)a

  @doc "All DevState atoms, in wire order."
  @spec states() :: [atom()]
  def states, do: @states

  @doc "Map a wire integer to its DevState atom (or `{:unknown_dev_state, n}`)."
  @spec atom(integer()) :: atom() | {:unknown_dev_state, integer()}
  def atom(n) when n >= 0 and n < length(@states), do: Enum.at(@states, n)
  def atom(n), do: {:unknown_dev_state, n}

  @doc "Map a DevState atom to its wire integer (unknown atoms map to UNKNOWN)."
  @spec code(atom()) :: non_neg_integer()
  def code(atom) do
    case Enum.find_index(@states, &(&1 == atom)) do
      nil -> Enum.find_index(@states, &(&1 == :UNKNOWN))
      i -> i
    end
  end
end
