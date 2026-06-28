defmodule Tango.Op do
  @moduledoc """
  The Tango operation algebra (phase 08, B1) — the wire-neutral *lingua franca*
  between the transport/codec adapters and the device core.

  Each struct is one Tango operation expressed in **meaning terms**: already
  decoded, transport-neutral values (a `command` string, an `argin` typed value
  like `{:dev_long, 42}`, attribute names, decoded `AttributeValue_4` maps), with
  no CDR/GIOP bytes and no wire integers. A `Tango.Wire` adapter decodes bytes
  *into* one of these; `Tango.Dispatch` and the device callbacks only ever see
  these and reply with a `Tango.Reply` / `Tango.Fault`.

  Every op carries `target` — the object key the request addresses — which the
  router resolves to the owning device process. This set is deliberately thin: it
  is the same operation regardless of which GIOP version (or, later, which
  non-CORBA codec) carried it (`command_inout`/`_2`/`_4` all become
  `CommandInout`; the wire adapter owns the version-specific framing).
  """

  defmodule Ping do
    @moduledoc "CORBA `Object::ping` / liveness probe."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule GetName do
    @moduledoc "`Device::_get_name` — the device's Tango name."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule GetState do
    @moduledoc "`Device::_get_state` — the device state."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule GetStatus do
    @moduledoc "`Device::_get_status` — the device status string."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule GetAdmName do
    @moduledoc "`Device::_get_adm_name` — the admin (dserver) device name."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule Info do
    @moduledoc "`Device::info` — server/device descriptor."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule CommandInout do
    @moduledoc "`Device::command_inout[_2/_4]` — run `command` with typed `argin`."
    defstruct [:target, :command, :argin]
    @type t :: %__MODULE__{target: binary(), command: binary(), argin: term()}
  end

  defmodule CommandListQuery do
    @moduledoc "`Device::command_list_query_2` — list the device's commands."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule CommandQuery do
    @moduledoc "`Device::command_query_2` — describe one command."
    defstruct [:target, :command]
    @type t :: %__MODULE__{target: binary(), command: binary()}
  end

  defmodule ReadAttributes do
    @moduledoc "`Device::read_attributes_5` — read `names`."
    defstruct [:target, :names]
    @type t :: %__MODULE__{target: binary(), names: [binary()]}
  end

  defmodule WriteAttributes do
    @moduledoc "`Device::write_attributes_4` — write decoded `values`."
    defstruct [:target, :values]
    @type t :: %__MODULE__{target: binary(), values: [map()]}
  end

  defmodule GetAttributeConfig do
    @moduledoc "`Device::get_attribute_config_5`/`_2` — attribute configuration."
    defstruct [:target, :names, :version]
    @type t :: %__MODULE__{target: binary(), names: [binary()], version: 2 | 5}
  end

  defmodule GetPipeConfig do
    @moduledoc "`Device::get_pipe_config_5` — pipe configuration (we serve none)."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule IsA do
    @moduledoc "CORBA `Object::_is_a(repo_id)` — interface-conformance probe."
    defstruct [:target, :repo_id]
    @type t :: %__MODULE__{target: binary(), repo_id: binary()}
  end

  defmodule NonExistent do
    @moduledoc "CORBA `Object::_non_existent` — reference-validity probe."
    defstruct [:target]
    @type t :: %__MODULE__{target: binary()}
  end

  defmodule Unknown do
    @moduledoc "An operation the core does not implement (→ CORBA `BAD_OPERATION`)."
    defstruct [:target, :operation]
    @type t :: %__MODULE__{target: binary(), operation: binary()}
  end

  @typedoc "Any decoded Tango operation."
  @type t ::
          Ping.t()
          | GetName.t()
          | GetState.t()
          | GetStatus.t()
          | GetAdmName.t()
          | Info.t()
          | CommandInout.t()
          | CommandListQuery.t()
          | CommandQuery.t()
          | ReadAttributes.t()
          | WriteAttributes.t()
          | GetAttributeConfig.t()
          | GetPipeConfig.t()
          | IsA.t()
          | NonExistent.t()
          | Unknown.t()
end
