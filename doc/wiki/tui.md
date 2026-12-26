# Terminal interface

Start `WinSwitch` in Windows Terminal. A unique active physical Ethernet
default route is proposed on first use. Check it before starting.
Adapters use Windows interface GUIDs, so a change of interface index does not
silently change the stored selection.

**Configure Devices › Select Mode › Review**

Move with the arrow keys. Press Enter to advance or confirm the review.
Esc goes back. Windows may open an elevated review window for confirmation.

| Key | Action |
| --- | --- |
| U | Move the uplink role to this interface. |
| Space | Toggle a target, clear the highlighted uplink, or cycle the mode list. |
| R | In a session, request DHCP renewal from the elevated TUI. |
| D | In a session, toggle host diagnostics. Esc also closes the details. |
| Q | Quit. The owning Temporary window stops its switch first. |
| ? | Show or hide help. |

Temporary ends with the owning terminal. This Session (Background) stages
a protected copy under Program Files and starts a demand-start service.
It is marked for removal after stopping and requests cleanup before Windows
shuts down. Its copy is scheduled for deletion at reboot. Autostart installs
a separate persistent service. See [cleanup and recovery](recovery.md).

Choose a single physical path to the router. No NAT or firewall separates
the selected ports. Leave unrelated adapters off. With no cable a selected
port can show No link. Remove stale selections after reinstalling a NIC.

At 64 columns and wider, the table shows the adapter model, connection
type and Windows interface index next to each Ethernet name. Long model
names wrap within the row. Narrower terminals show those details below
the table for the selected interface.

RX and TX show changes in Windows byte counters from each adapter's point
of view, in decimal Mbit/s. A blank sample follows a disconnect or a counter
reset. These readings are indicative, not a substitute for end-to-end tests.

## Automatic reconnection

The controller watches all selected adapters in Temporary, This Session and
Autostart. It registers Windows IP interface, network device and power
resume notifications before checking the bridge. It groups bursts for
300 ms. A healthy background session waits without a periodic adapter scan,
bridge check or command loop timer. The open TUI still samples traffic
counters once per second.

When an adapter is absent, the controller waits for a device notification.
A failed operation with the adapters present is retried after ten seconds.
Windows driver operations and reconfiguration can take longer. Use
`WinSwitch status` for details. Some driver or binding changes can be
silent. Inspect `WinSwitch doctor` and restart the session if necessary.

A cable reconnect with intact membership needs no bridge changes. If a
selected adapter returns outside the bridge, WinSwitch checks its saved
identity and settings before adding it. Other available ports can rejoin
independently. Disabled adapters stay disabled. A new GUID requires a new
selection. A different bridge or unknown member blocks automatic changes.

If Windows loses the entire bridge, WinSwitch waits for the full selected
profile and verifies the baseline before recreating it. Run `WinSwitch stop` before
making manual changes. Stopping ends automatic retries. Opening the TUI
alone does not activate a saved profile.
