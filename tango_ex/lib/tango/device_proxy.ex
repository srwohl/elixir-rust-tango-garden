defmodule Tango.DeviceProxy do
  @moduledoc """
  Client handle to a Tango device — the project's north-star API
  (see `docs/06-toward-deviceproxy.md`).

  Milestone M1 starts here: build a proxy from a stringified IOR/corbaloc and
  make the first plain-GIOP client calls (`ping`, `name`, `state`). Rich Tango
  calls (`read_attribute`, `command_inout`) arrive once the CDR data-plane grows
  enough structs, unions, and anys.
  """
  alias Tango.GIOP
  alias Tango.IOR

  @enforce_keys [:type_id, :host, :port, :object_key]
  defstruct [:name, :type_id, :host, :port, :version, :object_key, :ior, :socket, :idl_version]

  # Default device IDL version assumed when the type_id does not name one (e.g.
  # the Database reached via corbaloc). Every modern cppTango device is >= 5.
  @default_idl_version 5

  @type t :: %__MODULE__{
          name: binary() | nil,
          type_id: binary(),
          host: binary(),
          port: non_neg_integer(),
          version: {non_neg_integer(), non_neg_integer()},
          object_key: binary(),
          ior: IOR.t() | nil,
          socket: port() | nil
        }

  @doc """
  Build a proxy from the currently supported address forms.

  Full Tango name resolution is still future work. For now, this accepts a
  stringified IOR, an IIOP corbaloc, or the Database device name
  (`"sys/database/2"`) plus `:tango_host`, `:host`/`:port`, or `TANGO_HOST`.
  """
  @spec new(binary(), keyword()) :: {:ok, t()} | {:error, term()}
  def new(address, opts \\ [])

  def new("IOR:" <> _ = ior, opts), do: new_from_ior(ior, opts)

  def new("corbaloc:iiop:" <> _ = corbaloc, opts), do: new_from_corbaloc(corbaloc, opts)

  def new("sys/database/2" = name, opts) do
    with {:ok, {host, port}} <- database_host(opts) do
      opts = Keyword.put_new(opts, :name, name)
      new_from_corbaloc("corbaloc:iiop:#{host}:#{port}/database", opts)
    end
  end

  def new(name, opts) do
    with {:ok, ior} <- import_device(name, opts) do
      new_from_ior(ior, name: name)
    end
  end

  @doc "Build a proxy from a stringified IOR."
  @spec new_from_ior(binary(), keyword()) :: {:ok, t()} | {:error, term()}
  def new_from_ior(ior_string, opts \\ []) do
    with {:ok, ior} <- IOR.parse(ior_string),
         {:ok, p} <- IOR.endpoint(ior) do
      {:ok,
       %__MODULE__{
         name: Keyword.get(opts, :name),
         type_id: ior.type_id,
         host: p.host,
         port: p.port,
         version: p.version,
         object_key: p.object_key,
         ior: ior,
         idl_version: idl_version_from_type_id(ior.type_id)
       }}
    end
  end

  @doc """
  Build a proxy from an IIOP corbaloc, e.g.
  `corbaloc:iiop:localhost:10000/database`.
  """
  @spec new_from_corbaloc(binary(), keyword()) :: {:ok, t()} | {:error, term()}
  def new_from_corbaloc(corbaloc, opts \\ [])

  def new_from_corbaloc("corbaloc:iiop:" <> rest, opts) do
    with {:ok, profile} <- parse_iiop_corbaloc(rest) do
      type_id = Keyword.get(opts, :type_id, "")

      {:ok,
       %__MODULE__{
         name: Keyword.get(opts, :name),
         type_id: type_id,
         host: profile.host,
         port: profile.port,
         version: profile.version,
         object_key: profile.object_key,
         idl_version: idl_version_from_type_id(type_id)
       }}
    end
  end

  def new_from_corbaloc(_, _opts), do: {:error, :unsupported_corbaloc}

  @doc "The `{host, port}` an IIOP/GIOP transport will connect to."
  @spec endpoint(t()) :: {binary(), non_neg_integer()}
  def endpoint(%__MODULE__{host: h, port: p}), do: {h, p}

  @doc """
  The device's Tango interface (IDL) version, e.g. `5` for `Device_5`.

  Derived from the IOR `type_id`; falls back to #{@default_idl_version} when the
  type_id does not name a version. Used to dispatch versioned operations.
  """
  @spec idl_version(t()) :: pos_integer()
  def idl_version(%__MODULE__{idl_version: nil}), do: @default_idl_version
  def idl_version(%__MODULE__{idl_version: v}), do: v

  @doc "Open and retain a TCP connection to the device's IIOP endpoint."
  @spec connect(t(), timeout()) :: {:ok, t()} | {:error, term()}
  def connect(%__MODULE__{} = dev, timeout \\ 5000) do
    with {:ok, sock} <- GIOP.connect(dev.host, dev.port, timeout) do
      {:ok, %{dev | socket: sock}}
    end
  end

  @doc "Close a retained TCP connection, if any."
  @spec close(t()) :: :ok
  def close(%__MODULE__{socket: nil}), do: :ok

  def close(%__MODULE__{socket: sock}) do
    :gen_tcp.close(sock)
  end

  @doc "Invoke Tango `Device::ping`."
  @spec ping(t(), keyword()) :: :ok | {:error, term()}
  def ping(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, _body, _off, _order} <- call(dev, "ping", opts) do
      :ok
    end
  end

  @doc "Read Tango `Device::name`."
  @spec name(t(), keyword()) :: {:ok, binary()} | {:error, term()}
  def name(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "_get_name", opts) do
      {name, _off} = Tango.CDR.dec_string(body, off, order)
      {:ok, name}
    end
  end

  @doc "Read Tango `Device::state` as a `Tango::DevState` atom."
  @spec state(t(), keyword()) :: {:ok, atom()} | {:error, term()}
  def state(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "_get_state", opts) do
      {state, _off} = Tango.CDR.dec_long(body, off, order)
      {:ok, dev_state(state)}
    end
  end

  @doc "Invoke Tango `Device::info`, returning the decoded `DevInfo` map."
  @spec info(t(), keyword()) :: {:ok, map()} | {:error, term()}
  def info(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "info", opts) do
      {dev_class, o} = Tango.CDR.dec_string(body, off, order)
      {server_id, o} = Tango.CDR.dec_string(body, o, order)
      {server_host, o} = Tango.CDR.dec_string(body, o, order)
      {server_version, o} = Tango.CDR.dec_long(body, o, order)
      {doc_url, _o} = Tango.CDR.dec_string(body, o, order)

      {:ok,
       %{
         dev_class: dev_class,
         server_id: server_id,
         server_host: server_host,
         server_version: server_version,
         doc_url: doc_url
       }}
    end
  end

  @doc "Invoke CORBA `_is_a` for a repository id."
  @spec is_a(t(), binary(), keyword()) :: {:ok, boolean()} | {:error, term()}
  def is_a(%__MODULE__{} = dev, repo_id, opts \\ []) when is_binary(repo_id) do
    body =
      dev.object_key
      |> GIOP.request_argument_message_offset("_is_a")
      |> Tango.CDR.encode_at(fn acc -> Tango.CDR.enc_string(acc, repo_id) end)

    with {:ok, body, off, _order} <- call(dev, "_is_a", opts, body) do
      {result, _off} = Tango.CDR.dec_boolean(body, off)
      {:ok, result}
    end
  end

  @doc "Invoke CORBA `_non_existent`."
  @spec non_existent(t(), keyword()) :: {:ok, boolean()} | {:error, term()}
  def non_existent(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, _order} <- call(dev, "_non_existent", opts) do
      {result, _off} = Tango.CDR.dec_boolean(body, off)
      {:ok, result}
    end
  end

  @doc "Read Tango `Device::status`."
  @spec status(t(), keyword()) :: {:ok, binary()} | {:error, term()}
  def status(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "_get_status", opts) do
      {status, _off} = Tango.CDR.dec_string(body, off, order)
      {:ok, status}
    end
  end

  @doc """
  Invoke Tango `Device::command_inout` with a supported input Any.

  `nil` encodes `DevVoid`, and a bare binary remains the shorthand for
  `DevString`. Other supported carriers use explicit tuples, for example
  `{:dev_long, 1}` or `{:dev_var_double_array, [1.0, 2.0]}`.
  """
  @spec command_inout(t(), binary(), term(), keyword()) ::
          {:ok, term()} | {:error, term()}
  def command_inout(%__MODULE__{} = dev, command, argin, opts \\ [])
      when is_binary(command) do
    body =
      dev.object_key
      |> GIOP.request_argument_message_offset("command_inout")
      |> Tango.CDR.encode_at(fn acc ->
        acc
        |> Tango.CDR.enc_string(command)
        |> encode_any_arg(argin)
      end)

    with {:ok, body, off, order} <- call(dev, "command_inout", opts, body) do
      case Tango.CDR.dec_any(body, off, order) do
        {{_typecode, value}, _off} -> {:ok, value}
      end
    end
  end

  defp encode_any_arg(acc, nil), do: Tango.CDR.enc_any_void(acc)
  defp encode_any_arg(acc, argin) when is_binary(argin), do: Tango.CDR.enc_any_string(acc, argin)
  defp encode_any_arg(acc, argin), do: Tango.CDR.enc_any(acc, argin)

  @doc """
  Read one Tango attribute through `Device_5::read_attributes_5`.

  By default this returns the decoded Elixir value. Pass `metadata: true` to
  receive the full decoded `AttributeValue_5` map.
  """
  @spec read_attribute(t(), binary(), keyword()) :: {:ok, term()} | {:error, term()}
  def read_attribute(%__MODULE__{} = dev, name, opts \\ []) when is_binary(name) do
    with {:ok, [attribute]} <- read_attributes(dev, [name], opts) do
      if Keyword.get(opts, :metadata, false) do
        {:ok, attribute}
      else
        {:ok, attribute_value(attribute)}
      end
    end
  end

  @doc """
  Read multiple Tango attributes, dispatching to the right versioned operation
  for the device's IDL version: `read_attributes_5` for Device_5+,
  `read_attributes_4` for Device_4. Older interfaces are not yet supported.
  """
  @spec read_attributes(t(), [binary()], keyword()) :: {:ok, [map()]} | {:error, term()}
  def read_attributes(%__MODULE__{} = dev, names, opts \\ []) when is_list(names) do
    case idl_version(dev) do
      v when v >= 5 -> read_attributes_5(dev, names, opts)
      4 -> read_attributes_4(dev, names, opts)
      v -> {:error, {:unsupported_idl_version, v}}
    end
  end

  @doc "Read multiple Tango attributes through `Device_5::read_attributes_5`."
  @spec read_attributes_5(t(), [binary()], keyword()) :: {:ok, [map()]} | {:error, term()}
  def read_attributes_5(%__MODULE__{} = dev, names, opts \\ []) when is_list(names) do
    with {:ok, body, off, order} <- read_attributes_call(dev, "read_attributes_5", names, opts) do
      {attributes, _off} = Tango.CDR.dec_attribute_value_5_seq(body, off, order)
      {:ok, attributes}
    end
  end

  @doc "Read multiple Tango attributes through `Device_4::read_attributes_4`."
  @spec read_attributes_4(t(), [binary()], keyword()) :: {:ok, [map()]} | {:error, term()}
  def read_attributes_4(%__MODULE__{} = dev, names, opts \\ []) when is_list(names) do
    with {:ok, body, off, order} <- read_attributes_call(dev, "read_attributes_4", names, opts) do
      {attributes, _off} = Tango.CDR.dec_attribute_value_4_seq(body, off, order)
      {:ok, attributes}
    end
  end

  # read_attributes_4 and read_attributes_5 share the same request shape
  # (names, DevSource, ClntIdent); only the operation name and reply struct differ.
  defp read_attributes_call(dev, operation, names, opts) do
    source = Keyword.get(opts, :source, :DEV)

    body =
      dev.object_key
      |> GIOP.request_argument_message_offset(operation)
      |> Tango.CDR.encode_at(fn acc ->
        acc
        |> Tango.CDR.enc_string_seq(names)
        |> Tango.CDR.enc_dev_source(source)
        |> Tango.CDR.enc_clnt_ident_cpp()
      end)

    call(dev, operation, opts, body)
  end

  @doc """
  Write one Tango attribute through `Device_4::write_attributes_4`.

  The value is given as an explicit typed tuple, mirroring `command_inout/4`:

  - scalar: `{:dev_double, 42.0}`, `{:dev_long, 1}`, `{:dev_string, "x"}`, ...
  - spectrum/array: `{:dev_var_double_array, [1.0, 2.0]}`,
    `{:dev_var_long_array, [1, 2]}`, ...

  Returns `:ok` on success, or `{:error, %Tango.DevFailed{}}` if the device
  rejects the write.
  """
  @spec write_attribute(t(), binary(), term(), keyword()) :: :ok | {:error, term()}
  def write_attribute(%__MODULE__{} = dev, name, value, opts \\ []) when is_binary(name) do
    {union, data_format, nb} = attr_write_union(value)

    attr = %{
      value: union,
      name: name,
      quality: :ATTR_VALID,
      data_format: Keyword.get(opts, :data_format, data_format),
      r_dim: %{dim_x: 0, dim_y: 0},
      w_dim: Keyword.get(opts, :w_dim, %{dim_x: nb, dim_y: 0})
    }

    write_attributes_4(dev, [attr], opts)
  end

  @doc "Write multiple Tango attributes through `Device_4::write_attributes_4`."
  @spec write_attributes_4(t(), [map()], keyword()) :: :ok | {:error, term()}
  def write_attributes_4(%__MODULE__{} = dev, attrs, opts \\ []) when is_list(attrs) do
    body =
      dev.object_key
      |> GIOP.request_argument_message_offset("write_attributes_4")
      |> Tango.CDR.encode_at(fn acc ->
        acc
        |> Tango.CDR.enc_attribute_value_4_seq(attrs)
        |> Tango.CDR.enc_clnt_ident_cpp()
      end)

    with {:ok, _body, _off, _order} <- call(dev, "write_attributes_4", opts, body) do
      :ok
    end
  end

  # Map an explicit typed value to {AttrValUnion, data_format, element_count}.
  defp attr_write_union({:dev_boolean, v}), do: {{:ATT_BOOL, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_short, v}), do: {{:ATT_SHORT, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_ushort, v}), do: {{:ATT_USHORT, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_long, v}), do: {{:ATT_LONG, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_ulong, v}), do: {{:ATT_ULONG, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_long64, v}), do: {{:ATT_LONG64, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_ulong64, v}), do: {{:ATT_ULONG64, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_float, v}), do: {{:ATT_FLOAT, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_double, v}), do: {{:ATT_DOUBLE, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_uchar, v}), do: {{:ATT_UCHAR, [v]}, :SCALAR, 1}
  defp attr_write_union({:dev_string, v}), do: {{:ATT_STRING, [v]}, :SCALAR, 1}

  defp attr_write_union({:dev_var_boolean_array, vs}),
    do: {{:ATT_BOOL, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_short_array, vs}), do: {{:ATT_SHORT, vs}, :SPECTRUM, length(vs)}
  defp attr_write_union({:dev_var_long_array, vs}), do: {{:ATT_LONG, vs}, :SPECTRUM, length(vs)}
  defp attr_write_union({:dev_var_float_array, vs}), do: {{:ATT_FLOAT, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_ushort_array, vs}),
    do: {{:ATT_USHORT, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_ulong_array, vs}), do: {{:ATT_ULONG, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_long64_array, vs}),
    do: {{:ATT_LONG64, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_ulong64_array, vs}),
    do: {{:ATT_ULONG64, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_double_array, vs}),
    do: {{:ATT_DOUBLE, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_char_array, vs}), do: {{:ATT_UCHAR, vs}, :SPECTRUM, length(vs)}

  defp attr_write_union({:dev_var_string_array, vs}),
    do: {{:ATT_STRING, vs}, :SPECTRUM, length(vs)}

  # Raw AttrValUnion form: {:ATT_DOUBLE, [..]} etc.
  defp attr_write_union({att, vs}) when is_atom(att) and is_list(vs) do
    {{att, vs}, if(length(vs) == 1, do: :SCALAR, else: :SPECTRUM), length(vs)}
  end

  defp attribute_value(%{value: %{value: value}, r_dim: r_dim, data_format: data_format}) do
    value
    |> read_value_slice(r_dim)
    |> format_attribute_value(data_format)
  end

  defp read_value_slice(value, %{dim_x: x, dim_y: y}) when is_binary(value) do
    binary_part(value, 0, read_value_count(x, y))
  end

  defp read_value_slice(value, %{dim_x: x, dim_y: y}) when is_list(value) do
    Enum.take(value, read_value_count(x, y))
  end

  defp read_value_slice(value, _r_dim), do: value

  defp read_value_count(x, y) when y in [0, 1], do: max(x, 0)
  defp read_value_count(x, y), do: max(x * y, 0)

  defp format_attribute_value([value], :SCALAR), do: value
  defp format_attribute_value(value, _data_format), do: value

  @doc "Read Tango `Device::adm_name` (the device server's admin device name)."
  @spec adm_name(t(), keyword()) :: {:ok, binary()} | {:error, term()}
  def adm_name(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "_get_adm_name", opts) do
      {adm, _off} = Tango.CDR.dec_string(body, off, order)
      {:ok, adm}
    end
  end

  @doc """
  Resolve and build a proxy to this device's admin device
  (`dserver/<server>/<instance>`) through the Tango Database.

  Pass `:tango_host`/`:host`+`:port`/`TANGO_HOST` for the lookup, as `new/2`.
  """
  @spec admin_proxy(t(), keyword()) :: {:ok, t()} | {:error, term()}
  def admin_proxy(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, adm} <- adm_name(dev, opts) do
      new(adm, opts)
    end
  end

  @doc """
  Start (or update) server-side polling for an attribute via the admin
  `AddObjPolling` command.

  Tango can only push periodic/change events for a *polled* object, so this is
  the prerequisite for `subscribe_event/4` against attributes that are not
  already polled. Idempotent: an `API_AlreadyPolled` reply is treated as `:ok`.
  """
  @spec poll_attribute(t(), binary(), pos_integer(), keyword()) :: :ok | {:error, term()}
  def poll_attribute(%__MODULE__{} = dev, attribute, period_ms \\ 1000, opts \\ [])
      when is_binary(attribute) and is_integer(period_ms) do
    device_name = dev.name || ""

    argin = %{
      lvalue: [period_ms],
      svalue: [String.downcase(device_name), "attribute", String.downcase(attribute)]
    }

    with {:ok, admin} <- admin_proxy(dev, opts) do
      case command_inout(admin, "AddObjPolling", {:dev_var_long_string_array, argin}, opts) do
        {:ok, _} -> :ok
        {:error, %Tango.DevFailed{errors: [%{reason: "API_AlreadyPolled"} | _]}} -> :ok
        error -> error
      end
    end
  end

  @doc """
  Subscribe to a device event and return the ZMQ rendezvous as a
  `%Tango.EventSubscription{}` (endpoints + topic), without yet opening a SUB
  socket.

  This resolves the device's admin device (`adm_name`) through the Tango
  Database, then invokes the `ZmqEventSubscriptionChange` admin command. Pass
  `:tango_host`/`:host`+`:port`/`TANGO_HOST` for the Database lookup, exactly as
  `new/2`.

  `event_type` is a Tango event name string such as `"change"`, `"periodic"`,
  `"archive"`, or `"user_event"`. Note the device must already be polling the
  attribute (see `poll_attribute/4`) for periodic/change events.
  """
  @spec subscribe_event(t(), binary(), binary(), keyword()) ::
          {:ok, Tango.EventSubscription.t()} | {:error, term()}
  def subscribe_event(%__MODULE__{} = dev, attribute, event_type, opts \\ [])
      when is_binary(attribute) and is_binary(event_type) do
    device_name = dev.name || ""

    with {:ok, admin} <- admin_proxy(dev, opts),
         {:ok, reply} <- zmq_event_subscription_change(admin, device_name, attribute, event_type) do
      Tango.EventSubscription.from_reply(reply,
        device: device_name,
        attribute: attribute,
        event_type: event_type
      )
    end
  end

  @doc """
  Invoke the raw `ZmqEventSubscriptionChange` admin command on an admin-device
  proxy, returning the decoded `DevVarLongStringArray` reply.
  """
  @spec zmq_event_subscription_change(t(), binary(), binary(), binary(), keyword()) ::
          {:ok, map()} | {:error, term()}
  def zmq_event_subscription_change(
        %__MODULE__{} = admin,
        device,
        attribute,
        event_type,
        opts \\ []
      ) do
    idl = Keyword.get(opts, :client_lib_version, "5")

    argin = [
      String.downcase(device),
      String.downcase(attribute),
      "subscribe",
      event_type,
      to_string(idl)
    ]

    command_inout(admin, "ZmqEventSubscriptionChange", {:dev_var_string_array, argin}, opts)
  end

  @doc "Return the device command list using `command_list_query_2`."
  @spec command_list(t(), keyword()) :: {:ok, [map()]} | {:error, term()}
  def command_list(%__MODULE__{} = dev, opts \\ []) do
    with {:ok, body, off, order} <- call(dev, "command_list_query_2", opts) do
      {commands, _off} = Tango.CDR.dec_dev_cmd_info_2_seq(body, off, order)
      {:ok, commands}
    end
  end

  @doc "Return one command's `DevCmdInfo_2` using `command_query_2`."
  @spec command_query(t(), binary(), keyword()) :: {:ok, map()} | {:error, term()}
  def command_query(%__MODULE__{} = dev, command, opts \\ []) when is_binary(command) do
    body =
      dev.object_key
      |> GIOP.request_argument_message_offset("command_query_2")
      |> Tango.CDR.encode_at(fn acc -> Tango.CDR.enc_string(acc, command) end)

    with {:ok, body, off, order} <- call(dev, "command_query_2", opts, body) do
      {info, _off} = Tango.CDR.dec_dev_cmd_info_2(body, off, order)
      {:ok, info}
    end
  end

  @doc """
  Read attribute configuration, dispatching to the modern Device_5 carrier for
  Device_5+ and Device_2 config for older Device_2-4 peers.
  """
  @spec get_attribute_config(t(), [binary()] | binary(), keyword()) ::
          {:ok, [map()]} | {:ok, map()} | {:error, term()}
  def get_attribute_config(dev, names_or_name, opts \\ [])

  def get_attribute_config(%__MODULE__{} = dev, name, opts) when is_binary(name) do
    with {:ok, [config]} <- get_attribute_config(dev, [name], opts), do: {:ok, config}
  end

  def get_attribute_config(%__MODULE__{} = dev, names, opts) when is_list(names) do
    case idl_version(dev) do
      v when v >= 5 -> get_attribute_config_5(dev, names, opts)
      v when v in 2..4 -> get_attribute_config_2(dev, names, opts)
      v -> {:error, {:unsupported_idl_version, v}}
    end
  end

  @doc "Read attribute configuration through `Device_5::get_attribute_config_5`."
  @spec get_attribute_config_5(t(), [binary()], keyword()) :: {:ok, [map()]} | {:error, term()}
  def get_attribute_config_5(%__MODULE__{} = dev, names, opts \\ []) when is_list(names) do
    with {:ok, body, off, order} <-
           get_attribute_config_call(dev, "get_attribute_config_5", names, opts) do
      {configs, _off} = Tango.CDR.dec_attribute_config_5_seq(body, off, order)
      {:ok, configs}
    end
  end

  @doc "Read attribute configuration through `Device_2::get_attribute_config_2`."
  @spec get_attribute_config_2(t(), [binary()], keyword()) :: {:ok, [map()]} | {:error, term()}
  def get_attribute_config_2(%__MODULE__{} = dev, names, opts \\ []) when is_list(names) do
    with {:ok, body, off, order} <-
           get_attribute_config_call(dev, "get_attribute_config_2", names, opts) do
      {configs, _off} = Tango.CDR.dec_attribute_config_2_seq(body, off, order)
      {:ok, configs}
    end
  end

  defp get_attribute_config_call(dev, operation, names, opts) do
    body =
      dev.object_key
      |> GIOP.request_argument_message_offset(operation)
      |> Tango.CDR.encode_at(fn acc -> Tango.CDR.enc_string_seq(acc, names) end)

    call(dev, operation, opts, body)
  end

  @doc "Resolve a device name through the Tango Database and return its exported IOR."
  @spec import_device(binary(), keyword()) :: {:ok, binary()} | {:error, term()}
  def import_device(name, opts \\ []) when is_binary(name) do
    with {:ok, db} <- new("sys/database/2", opts),
         {:ok, %{type: :dev_var_long_string_array, lvalue: lvalue, svalue: svalue}} <-
           command_inout(db, "DbImportDevice", name, opts) do
      case {lvalue, svalue} do
        {[exported | _], [_dev_name, "IOR:" <> _ = ior | _]} when exported != 0 ->
          {:ok, ior}

        {[0 | _], [_dev_name, raw_ior | _]} ->
          {:error, {:device_not_exported, name, raw_ior}}

        _ ->
          {:error, {:unexpected_db_import_device_reply, lvalue, svalue}}
      end
    end
  end

  defp call(%__MODULE__{} = dev, operation, opts, body \\ <<>>) do
    timeout = Keyword.get(opts, :timeout, 5000)
    request_id = Keyword.get(opts, :request_id, System.unique_integer([:positive]))

    with_socket(dev, timeout, fn sock ->
      result =
        case GIOP.invoke_trace(sock, request_id, dev.object_key, operation, body, timeout) do
          {:ok, :ok, body, off, order, trace} ->
            capture(dev, operation, {:ok, body, off, order}, trace, opts)
            {:ok, body, off, order}

          {:ok, :user_exception, body, off, order, trace} ->
            decoded = decode_user_exception(body, off, order)
            capture(dev, operation, decoded, trace, opts)
            decoded

          {:ok, status, _body, _off, _order, trace} ->
            error = {:error, {:giop_reply, status}}
            capture(dev, operation, error, trace, opts)
            error

          {:error, reason} ->
            {:error, reason}
        end

      result
    end)
  end

  defp capture(dev, operation, outcome, trace, opts) do
    case Keyword.get(opts, :capture_dir) || System.get_env("TANGO_CAPTURE_DIR") do
      nil -> :ok
      "" -> :ok
      dir -> :ok = Tango.DeviceProxy.Capture.write(dir, dev, operation, outcome, trace)
    end
  end

  defp decode_user_exception(body, off, order) do
    case Tango.CDR.dec_user_exception(body, off, order) do
      {exception, _off} -> {:error, exception}
    end
  end

  defp with_socket(%__MODULE__{socket: nil} = dev, timeout, fun) do
    with {:ok, sock} <- GIOP.connect(dev.host, dev.port, timeout) do
      try do
        fun.(sock)
      after
        :gen_tcp.close(sock)
      end
    end
  end

  defp with_socket(%__MODULE__{socket: sock}, _timeout, fun), do: fun.(sock)

  defp dev_state(n), do: Tango.DevState.atom(n)

  # Parse the IDL version from a Tango type_id, e.g. "IDL:Tango/Device_5:1.0" -> 5.
  # The unversioned base "IDL:Tango/Device:1.0" is version 1; anything else nil.
  defp idl_version_from_type_id("IDL:Tango/Device_" <> rest) do
    case Integer.parse(rest) do
      {v, ":" <> _} -> v
      _ -> nil
    end
  end

  defp idl_version_from_type_id("IDL:Tango/Device:" <> _), do: 1
  defp idl_version_from_type_id(_), do: nil

  defp parse_iiop_corbaloc(rest) do
    captures =
      Regex.named_captures(
        ~r/^(?:(?<major>\d+)\.(?<minor>\d+)@)?(?<host>[^:\/]+):(?<port>\d+)\/(?<key>.+)$/,
        rest
      )

    case captures do
      %{"host" => host, "key" => key, "major" => "", "minor" => "", "port" => port} ->
        {:ok,
         %{
           host: host,
           port: String.to_integer(port),
           version: {1, 0},
           object_key: key
         }}

      %{"host" => host, "key" => key, "major" => major, "minor" => minor, "port" => port} ->
        {:ok,
         %{
           host: host,
           port: String.to_integer(port),
           version: {String.to_integer(major), String.to_integer(minor)},
           object_key: key
         }}

      _ ->
        {:error, :unsupported_corbaloc}
    end
  end

  defp database_host(opts) do
    cond do
      Keyword.has_key?(opts, :host) and Keyword.has_key?(opts, :port) ->
        {:ok, {Keyword.fetch!(opts, :host), Keyword.fetch!(opts, :port)}}

      tango_host = Keyword.get(opts, :tango_host) || System.get_env("TANGO_HOST") ->
        parse_tango_host(tango_host)

      true ->
        {:error, :missing_tango_host}
    end
  end

  defp parse_tango_host(tango_host) do
    tango_host
    |> String.split(",", parts: 2)
    |> hd()
    |> String.split(":", parts: 2)
    |> case do
      [host, port] -> {:ok, {host, String.to_integer(port)}}
      _ -> {:error, :bad_tango_host}
    end
  rescue
    ArgumentError -> {:error, :bad_tango_host}
  end
end
