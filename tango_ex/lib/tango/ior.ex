defmodule Tango.IOR do
  @moduledoc """
  Parse a stringified CORBA IOR into its repository id and IIOP endpoint(s).

  This is step 1 of `Tango.DeviceProxy`: turn the opaque `"IOR:..."` a Tango
  device hands out into "connect to host:port and address object_key". Built on
  `Tango.CDR`.

  Wire shape (a CDR encapsulation; each encapsulation begins with a 1-byte byte
  order flag, alignment relative to its own offset 0):

      IOR { string type_id; sequence<TaggedProfile> profiles }
      TaggedProfile { ProfileId tag; sequence<octet> profile_data }
      // tag 0 = TAG_INTERNET_IOP, profile_data is itself an encapsulation:
      IIOPProfile { Version{octet major, minor}; string host; ushort port;
                    sequence<octet> object_key; /* + components (1.1+) */ }
  """
  alias Tango.CDR

  @tag_internet_iop 0

  defstruct type_id: "", profiles: []

  @type profile :: %{
          host: binary(),
          port: non_neg_integer(),
          version: {non_neg_integer(), non_neg_integer()},
          object_key: binary()
        }
  @type t :: %__MODULE__{type_id: binary(), profiles: [profile()]}

  @doc "Parse a stringified IOR (`\"IOR:<hex>\"`) into a `%Tango.IOR{}`."
  @spec parse(binary()) :: {:ok, t()} | {:error, term()}
  def parse("IOR:" <> hex) do
    with {:ok, enc} <- decode_hex(hex) do
      order = byte_order(enc)
      # content starts after the 1-byte flag; alignment is from offset 0
      {type_id, o} = CDR.dec_string(enc, 1, order)
      {nprof, o} = CDR.dec_ulong(enc, o, order)
      {profiles, _o} = parse_profiles(enc, o, order, nprof, [])
      {:ok, %__MODULE__{type_id: type_id, profiles: profiles}}
    end
  end

  def parse(_), do: {:error, :not_an_ior}

  @doc "The first IIOP profile, the usual connection target."
  @spec endpoint(t()) :: {:ok, profile()} | {:error, :no_iiop_profile}
  def endpoint(%__MODULE__{profiles: [p | _]}), do: {:ok, p}
  def endpoint(%__MODULE__{}), do: {:error, :no_iiop_profile}

  @doc """
  Build an `%Tango.IOR{}` for a single IIOP endpoint.

  Defaults to IIOP version `{1, 0}` so a stock CORBA client negotiates GIOP 1.0
  (which `Tango.DeviceServer` speaks) from the profile.
  """
  @spec build(
          binary(),
          binary(),
          non_neg_integer(),
          binary(),
          {non_neg_integer(), non_neg_integer()}
        ) ::
          t()
  def build(type_id, host, port, object_key, version \\ {1, 0}) do
    %__MODULE__{
      type_id: type_id,
      profiles: [%{host: host, port: port, version: version, object_key: object_key}]
    }
  end

  @doc "Encode an `%Tango.IOR{}` to its stringified `\"IOR:<hex>\"` form."
  @spec encode(t()) :: binary()
  def encode(%__MODULE__{type_id: type_id, profiles: profiles}) do
    enc =
      <<1>>
      |> CDR.enc_string(type_id)
      |> CDR.enc_ulong(length(profiles))
      |> encode_profiles(profiles)

    "IOR:" <> Base.encode16(enc, case: :lower)
  end

  defp encode_profiles(acc, profiles) do
    Enum.reduce(profiles, acc, fn profile, acc -> encode_profile(acc, profile) end)
  end

  defp encode_profile(acc, profile) do
    acc
    |> CDR.enc_ulong(@tag_internet_iop)
    |> CDR.enc_octet_seq(encode_iiop(profile))
  end

  # IIOP profile body is its own little-endian encapsulation.
  defp encode_iiop(%{host: host, port: port, version: {major, minor}, object_key: object_key}) do
    <<1, major, minor>>
    |> CDR.enc_string(host)
    |> CDR.enc_ushort(port)
    |> CDR.enc_octet_seq(object_key)
  end

  # ---- internals ---------------------------------------------------------
  defp decode_hex(hex) do
    case Base.decode16(hex, case: :mixed) do
      {:ok, bin} -> {:ok, bin}
      :error -> {:error, :bad_hex}
    end
  end

  defp byte_order(<<flag, _::binary>>), do: if(flag == 1, do: :little, else: :big)

  defp parse_profiles(_enc, off, _order, 0, acc), do: {Enum.reverse(acc), off}

  defp parse_profiles(enc, off, order, n, acc) do
    {tag, o} = CDR.dec_ulong(enc, off, order)
    {pdata, o} = CDR.dec_octet_seq(enc, o, order)

    acc =
      case tag do
        @tag_internet_iop -> [parse_iiop(pdata) | acc]
        _ -> acc
      end

    parse_profiles(enc, o, order, n - 1, acc)
  end

  # IIOP profile is its own encapsulation.
  defp parse_iiop(pd) do
    order = byte_order(pd)
    <<_flag, major, minor, _::binary>> = pd
    {host, o} = CDR.dec_string(pd, 3, order)
    {port, o} = CDR.dec_ushort(pd, o, order)
    {object_key, _o} = CDR.dec_octet_seq(pd, o, order)
    %{host: host, port: port, version: {major, minor}, object_key: object_key}
  end
end
