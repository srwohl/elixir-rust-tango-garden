defmodule Tango.DevFailed do
  @moduledoc "Tango `DevFailed` user exception."

  defexception message: "Tango DevFailed", repo_id: "IDL:Tango/DevFailed:1.0", errors: []

  @type t :: %__MODULE__{
          message: binary(),
          repo_id: binary(),
          errors: [Tango.DevError.t()]
        }

  @doc "Return the first Tango DevError, which is conventionally the headline error."
  @spec first_error(t()) :: Tango.DevError.t() | nil
  def first_error(%__MODULE__{errors: [error | _]}), do: error
  def first_error(%__MODULE__{errors: []}), do: nil

  @doc "Build a DevFailed with the headline message populated."
  @spec new([Tango.DevError.t()]) :: t()
  def new(errors) when is_list(errors) do
    exception = %__MODULE__{errors: errors}
    %{exception | message: message(exception)}
  end

  @doc "Build a DevFailed wrapping a single `:ERR`-severity `DevError` — the common case."
  @spec error(binary(), binary(), binary()) :: t()
  def error(reason, desc, origin) do
    new([%Tango.DevError{reason: reason, severity: :ERR, desc: desc, origin: origin}])
  end

  @impl Exception
  def message(%__MODULE__{errors: []}), do: "Tango DevFailed"

  def message(%__MODULE__{} = exception),
    do: exception |> first_error() |> Tango.DevError.message()
end

defimpl String.Chars, for: Tango.DevFailed do
  def to_string(exception), do: Exception.message(exception)
end
