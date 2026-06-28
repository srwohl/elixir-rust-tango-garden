defmodule Tango.Transport do
  @moduledoc """
  The **transport port** (phase 08, B1): connection-oriented byte movement and
  nothing else.

  A `Tango.Transport` adapter listens on an address, accepts connections, and for
  each one drives an injected `serve` function with a connection handle exposing
  only `recv`/`send`. It never decodes a request or knows an operation — that is
  the `Tango.Wire` adapter's job, supplied by `Tango.Listener` through `serve`.
  This keeps the transport swappable: `Tcp` today; `Tls`, `Quic`, `Unix`, or an
  in-VM `Local` later, all serving the same device processes.

  ## The `serve` contract

  `serve` is a 1-arity function the adapter calls **once per accepted connection**,
  in that connection's own process, with a `conn` map:

      %{
        recv: (non_neg_integer() -> {:ok, binary()} | {:error, term()}),
        send: (iodata() -> :ok | {:error, term()})
      }

  `recv.(n)` reads exactly `n` bytes (and `recv.(0)` returns `{:ok, <<>>}`), so a
  `Tango.Wire` adapter can frame messages over it. `serve` typically loops reading
  requests until the peer closes; returning ends the connection.
  """

  @typedoc "A per-connection byte handle handed to `serve`."
  @type conn :: %{
          recv: (non_neg_integer() -> {:ok, binary()} | {:error, term()}),
          send: (iodata() -> :ok | {:error, term()})
        }

  @typedoc "The injected per-connection serve function."
  @type serve :: (conn() -> any())

  @doc """
  Start a listening transport. Options: `:ip`, `:port` (0 = ephemeral), and
  `:serve` (required). Returns a process that owns the listen socket.
  """
  @callback start_link(keyword()) :: {:ok, pid()} | {:error, term()}

  @doc "The bound address this transport is reachable at."
  @callback endpoint(pid()) :: %{ip: :inet.ip_address(), port: :inet.port_number()}

  @doc "Gracefully stop the transport (drain in-flight connections)."
  @callback stop(pid()) :: :ok
end
