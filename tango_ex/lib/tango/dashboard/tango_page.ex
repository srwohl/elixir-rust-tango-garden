defmodule Tango.Dashboard.TangoPage do
  @moduledoc """
  The custom **Tango Devices** LiveDashboard page (B5): every served object and
  active poller across all live `Tango.Server` instances, with each device's
  mailbox length as a live, non-perturbing load metric. Data comes from
  `Tango.Observe`; rows are recomputed each render so the dashboard's automatic
  refresh keeps them current.
  """
  use Phoenix.LiveDashboard.PageBuilder

  @impl true
  def menu_link(_session, _capabilities), do: {:ok, "Tango Devices"}

  @impl true
  def render(assigns) do
    assigns = assign(assigns, devices: Tango.Observe.devices(), pollers: Tango.Observe.pollers())

    ~H"""
    <h5 class="card-title">Devices</h5>
    <div class="card mb-4">
      <div class="card-body p-0">
        <table class="table table-hover mt-0 mb-0">
          <thead>
            <tr>
              <th>Device</th>
              <th>Object key</th>
              <th>Class</th>
              <th>Role</th>
              <th>State</th>
              <th class="text-right">Mailbox</th>
              <th>Server</th>
            </tr>
          </thead>
          <tbody>
            <tr :for={d <- @devices}>
              <td><%= d.name %></td>
              <td><%= d.object_key %></td>
              <td><%= d.class %></td>
              <td><%= d.role %></td>
              <td><%= d.dev_state %></td>
              <td class="text-right"><%= d.mailbox %></td>
              <td><%= d.server_id %></td>
            </tr>
            <tr :if={@devices == []}>
              <td colspan="7"><em>No live Tango devices.</em></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <h5 class="card-title">Pollers</h5>
    <div class="card">
      <div class="card-body p-0">
        <table class="table table-hover mt-0 mb-0">
          <thead>
            <tr>
              <th>Device</th>
              <th>Attribute</th>
              <th class="text-right">Period (ms)</th>
              <th class="text-right">In flight</th>
              <th class="text-right">Polls</th>
              <th class="text-right">Skipped</th>
              <th class="text-right">Timeouts</th>
            </tr>
          </thead>
          <tbody>
            <tr :for={p <- @pollers}>
              <td><%= p.device %></td>
              <td><%= p.name %></td>
              <td class="text-right"><%= p.period_ms %></td>
              <td class="text-right"><%= p.in_flight %>/<%= p.max_in_flight %></td>
              <td class="text-right"><%= p.polls %></td>
              <td class="text-right"><%= p.skipped_polls %></td>
              <td class="text-right"><%= p.timeout_count %></td>
            </tr>
            <tr :if={@pollers == []}>
              <td colspan="7"><em>No active pollers.</em></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    """
  end
end
