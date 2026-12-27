# WinSwitch status

```powershell
WinSwitch status --json
```

Check the machine's journal, service configuration and previous controller
error. An elevated status request can verify the running controller through
its local pipe. An unelevated caller may see an unverified session. A stored
profile is not evidence that a cable is connected or a DHCP lease was issued.
For network checks use [doctor](doctor.md). For an abandoned session use
[recovery](recovery.md).

## Host connectivity

`bridge_active` checks the saved GUID and exact membership. `health` can be
`degraded` while the switch continues forwarding client traffic. The host
section reports usable addresses, gateway, DHCP and the latest renewal
attempt. A route on another interface never counts. IPv6 availability
indicates a preferred non-link-local source address. Test actual internet
reachability separately on the host and on each client.

### Automatic host protection

`host.internet` is the Windows connectivity hint for this bridge.
It can be true, false or unknown. WinSwitch subscribes to future Windows
NCSI events and does not send its own Internet probes. On Windows 11 it
recognizes event 4042 version 0 when a bridge loses Internet after a failed
gateway probe. If 30 seconds later Windows still reports no Internet on that
bridge, WinSwitch checks the host and membership again before stopping.
If the NCSI channel is unavailable, address protection remains active.

On a connected uplink, loss of a previously working IPv4 address or
default route for 90 seconds also triggers protection. On IPv6-only networks
the guard tracks IPv6 instead. A physical uplink disconnect cancels these deadlines.
The guard runs independently of the DHCP helper. It uses no periodic timer
on a healthy switch.

Protection prioritizes the host. It stops reconnecting, removes only the
verified bridge and checks the physical uplink as described in
[emergency recovery](recovery.md). Clients lose forwarding. Check
`last_controller_error` for the reason. Windows may miss a failure or
report a local connection when an Internet probe is restricted. A driver
failure or external outage can persist after cleanup.

IPv6 discovery runs independently of DHCP. When the uplink previously
had working IPv6, the controller can request a router advertisement
after a virtual adapter rebind. It sends at most three ICMPv6 Router
Solicitations on the verified bridge while the default route is missing.
The host needs a preferred link-local address and Windows router discovery
must be enabled. Windows assigns the addresses and routes. The controller
waits for address and route notifications between attempts. Check
`host.ipv6.default_route`, `discovery_attempts` and `last_error` in JSON.

WinSwitch records the uplink configuration before creation. When IPv4
worked there, the controller normally waits 10 seconds for Windows to initialize.
On a DHCP uplink that previously had a usable address and default route,
a new bridge may still have only a link-local address or no address.
In that case WinSwitch tries one compatibility adjustment before renewing
the lease. If the virtual adapter has both IPv4 and UDPv4 checksum
offloading set to RxTxEnabled, it lets Windows compute those checksums
and allows another 10 seconds for address acquisition. This may briefly
interrupt forwarding while Windows rebinds the virtual adapter. Physical
NICs, TCP and IPv6 offloads remain untouched. The change goes away with
the virtual adapter. The controller stages both changes before requesting
one virtual adapter restart. Manual renewal skips this adjustment.

After observing a working DHCP lease and default route with software
checksums, WinSwitch saves a hint under HKLM for the most recent matching
setup. It stores interface GUIDs, driver versions, the OS build and revision,
and whether IPv6 was working. With an exact match, WinSwitch can skip the
first 10-second wait. It checks bridge ownership and current settings before
preparing a new virtual adapter. On a matching system, Windows can start
acquiring addresses while WinSwitch transfers manual DNS settings. The
controller still verifies DNS before confirming startup. A DHCP lease
with a default route can wake the last IPv6 solicitation as soon as four
seconds have elapsed since the previous request.
If the early attempt makes no change, the normal grace period and guarded
check still apply. A successful adjustment cannot trigger a second rebind
during the same startup. No cached address, route or DNS value is applied.

Windows address conflict detection does not restart the grace period.
WinSwitch waits for address validation to finish before renewing. If the
lease becomes usable in the meantime, the automatic request is skipped.
If needed, WinSwitch requests up to three bridge-only DHCP renewals with 15 and
30 seconds between attempts. Each helper has a 145-second deadline.
The controller rechecks the result and waits for notifications when
healthy or out of retries. A successful lease or physical link cycle
allows a new recovery sequence. An IPv6-only baseline starts no DHCP
recovery. A local network with no previous gateway requires none.

The application uses native Windows Management Infrastructure for adapter
queries and checksum settings, IP Helper for DNS and DHCP, and Windows
Event Log for DHCP errors. Slow provider calls run in a time-limited
WinSwitch process. The application still uses `netsh bridge` for bridge
membership. The optional packet trace in the repository uses PowerShell.

An older saved session can lack baseline information. In that case the
display flags missing IPv4 conservatively. Automatic retries start only
after a usable configuration was observed. Restart an older controller
before using the new renewal command.
