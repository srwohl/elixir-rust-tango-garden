defmodule Tango.Reply do
  @moduledoc """
  A successful Tango operation result in **meaning terms** (phase 08, B1).

  `payload` is the decoded, transport-neutral result the device produced — a
  name string, a `Tango.DevState` atom, a typed command `argout`, a list of
  canonical `AttributeValue`/`AttrConfig`/`DevCmdInfo` maps, a boolean, or `nil`
  for void replies. The `Tango.Wire` adapter turns it into bytes for the specific
  operation; the core never encodes.
  """
  defstruct [:payload]
  @type t :: %__MODULE__{payload: term()}

  @doc "Wrap a semantic payload as a reply."
  @spec new(term()) :: t()
  def new(payload \\ nil), do: %__MODULE__{payload: payload}
end

defmodule Tango.Fault do
  @moduledoc """
  A failed Tango operation in **meaning terms** (phase 08, B1).

    * `kind: :system` — a CORBA system exception identified by repository `id`
      (e.g. `BAD_OPERATION`, `OBJECT_NOT_EXIST`).
    * `kind: :user` — a Tango user exception carrying `exception`
      (`Tango.DevFailed` or `Tango.MultiDevFailed`).

  The `Tango.Wire` adapter renders it into the codec's exception framing.
  """
  defstruct [:kind, :id, :exception]

  @type t :: %__MODULE__{
          kind: :system | :user,
          id: binary() | nil,
          exception: Tango.DevFailed.t() | Tango.MultiDevFailed.t() | nil
        }

  @doc "A CORBA system exception fault (`id` is the repository id)."
  @spec system(binary()) :: t()
  def system(id), do: %__MODULE__{kind: :system, id: id}

  @doc "A Tango user exception fault (`DevFailed`/`MultiDevFailed`)."
  @spec user(struct()) :: t()
  def user(exception), do: %__MODULE__{kind: :user, exception: exception}
end
