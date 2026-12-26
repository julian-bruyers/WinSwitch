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

After a virtual adapter rebind, IPv6 may wait for a router advertisement
even after IPv4 becomes ready. Confirm the IPv6 default route on the
bridge itself before evaluating dual-stack connectivity.

WinSwitch records the uplink configuration before creation. When IPv4
worked there, the controller waits 10 seconds for Windows to initialize.
On a DHCP uplink that previously had a usable address and default route,
a new bridge may still have only a link-local address or no address.
In that case WinSwitch tries one compatibility adjustment before renewing
the lease. If the virtual adapter has both IPv4 and UDPv4 checksum
offloading set to RxTxEnabled, it lets Windows compute those checksums
and allows another 10 seconds for address acquisition. This may briefly
interrupt forwarding while Windows rebinds the virtual adapter. Physical
NICs, TCP and IPv6 offloads remain untouched. The change goes away with
the virtual adapter. Manual renewal skips this adjustment.

If needed, WinSwitch requests up to three bridge-only DHCP renewals with 15 and
30 seconds between attempts. Each helper has a 145-second deadline.
The controller rechecks the result and waits for notifications when
healthy or out of retries. A successful lease or physical link cycle
allows a new recovery sequence. An IPv6-only baseline starts no DHCP
recovery. A local network with no previous gateway requires none.

An older saved session can lack baseline information. In that case the
display flags missing IPv4 conservatively. Automatic retries start only
after a usable configuration was observed. Restart an older controller
before using the new renewal command.
