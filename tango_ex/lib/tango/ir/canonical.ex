defmodule Tango.IR.Canonical do
  @moduledoc """
  Canonical JSON encoding for IR documents.

  A re-checkable contract needs deterministic bytes, so we fix one canonical
  form: object keys sorted lexicographically, two-space pretty printing. Integer
  discriminants stay integers (never floats) because they come through as Elixir
  integers and `Jason` preserves them. Explicit `null`s (e.g. `idl_bound`,
  `profile_bound`) are kept, never dropped — an absent bound and an unbounded
  bound must not be confusable.
  """

  @doc "Encode an IR term to canonical JSON (sorted keys, trailing newline)."
  @spec encode!(term()) :: String.t()
  def encode!(term), do: (term |> order() |> Jason.encode!(pretty: true)) <> "\n"

  # Recursively re-key maps in sorted order using Jason.OrderedObject so the
  # emitted key order is stable regardless of Elixir map iteration order.
  defp order(%Jason.OrderedObject{} = o), do: o

  defp order(map) when is_map(map) and not is_struct(map) do
    map
    |> Enum.sort_by(fn {k, _} -> to_string(k) end)
    |> Enum.map(fn {k, v} -> {to_string(k), order(v)} end)
    |> Jason.OrderedObject.new()
  end

  defp order(list) when is_list(list), do: Enum.map(list, &order/1)
  defp order(other), do: other
end
