defmodule Tango.MultiDevFailed do
  @moduledoc """
  Tango `MultiDevFailed` user exception.

  Raised by the multi-target operations (`write_attributes_3/_4`,
  `write_read_attributes_4/_5`) when one or more attributes in a batch fail. The
  body is a `NamedDevErrorList`: each entry names the attribute, its index in the
  call, and a normal `DevErrorList`.
  """

  defexception message: "Tango MultiDevFailed",
               repo_id: "IDL:Tango/MultiDevFailed:1.0",
               errors: []

  @type named_error :: %{
          name: binary(),
          index_in_call: integer(),
          errors: [Tango.DevError.t()]
        }

  @type t :: %__MODULE__{
          message: binary(),
          repo_id: binary(),
          errors: [named_error()]
        }

  @doc "Return the first NamedDevError, conventionally the headline failure."
  @spec first_error(t()) :: named_error() | nil
  def first_error(%__MODULE__{errors: [error | _]}), do: error
  def first_error(%__MODULE__{errors: []}), do: nil

  @doc "Build a MultiDevFailed with the headline message populated."
  @spec new([named_error()]) :: t()
  def new(errors) when is_list(errors) do
    exception = %__MODULE__{errors: errors}
    %{exception | message: message(exception)}
  end

  @impl Exception
  def message(%__MODULE__{errors: []}), do: "Tango MultiDevFailed"

  def message(%__MODULE__{} = exception) do
    case first_error(exception) do
      %{name: name, errors: [dev_error | _]} ->
        "#{name}: #{Tango.DevError.message(dev_error)}"

      %{name: name} ->
        "#{name}: MultiDevFailed"

      _ ->
        "Tango MultiDevFailed"
    end
  end
end

defimpl String.Chars, for: Tango.MultiDevFailed do
  def to_string(exception), do: Exception.message(exception)
end
