defmodule Tango.DevError do
  @moduledoc "A single Tango `DevError` entry carried by `DevFailed`."

  @enforce_keys [:reason, :severity, :desc, :origin]
  defstruct [:reason, :severity, :desc, :origin]

  @type severity :: :WARN | :ERR | :PANIC | {:unknown_err_severity, non_neg_integer()}

  @type t :: %__MODULE__{
          reason: binary(),
          severity: severity(),
          desc: binary(),
          origin: binary()
        }

  @doc "Human-oriented one-line summary for a Tango DevError."
  @spec message(t()) :: binary()
  def message(%__MODULE__{reason: reason, desc: ""}), do: reason
  def message(%__MODULE__{reason: reason, desc: desc}), do: "#{reason}: #{desc}"
end

defimpl String.Chars, for: Tango.DevError do
  def to_string(error), do: Tango.DevError.message(error)
end
