# WinSwitch doctor

```powershell
WinSwitch doctor
WinSwitch doctor --json
WinSwitch doctor --dhcp --json
```

Run in an elevated Windows terminal for a reliable result. Check the physical
interfaces, the eligible index list, the existing bridge inventory and warnings.
A successful diagnostic can report zero eligible interfaces. When Windows
supplies no usable adapter table, JSON reports `"eligibility_known": false`.
In this case the empty candidate list is inconclusive. The command changes
no settings. Review interface IDs before sharing raw diagnostics.

Windows must support [netsh bridge](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/netsh-bridge).
An empty or unknown table blocks writes. Check the Windows build, driver
support and adapter bindings. Check for an existing bridge or external
virtual switch. Avoid remote setup over an interface that would be changed.

DHCP is required. Manual DNS is supported on the uplink only. A fixed IP,
static DNS on a target, scoped DNS, persistent routes or a conflicting Hyper-V
binding can prevent startup. Do not remove those settings just to run a test.

## Missing IPv4 on the host

Check `status.host.ipv4` and `dhcp` together. An address in 169.254/16
indicates link-local connectivity. The event list matches the bridge MAC,
which can also belong to the uplink. Check timestamps before attributing
an error to this session. The `renewal_interface_matched` field indicates
whether IP Helper reports the current bridge GUID and index together.
WinSwitch refuses renewal if this check fails. A pending DHCP call can
take over two minutes.
Use `WinSwitch renew` as administrator to request another attempt on the
verified bridge. Check `WinSwitch status` afterwards. A queued request
alone proves nothing about the lease.

### Optional one-shot packet trace

Run `./scripts/trace_dhcp.ps1` from the repository in an elevated Windows
PowerShell session with an active bridge and an idle DHCP worker. It uses
the release binary in dist. Supply `-WinSwitch` to select another copy.
The script requires an idle English-language PktMon with no filters.
It limits collection to IPv4 UDP ports 67 and 68 on the bridge and uplink,
requests one renewal through the controller, and reports message counts by
transaction and component. Temporary files can include client DHCP data.
The script removes them during cleanup. Never stop another user's capture.

Compare messages with the same transaction ID. A remembered lease may
start with REQUEST. If neither DISCOVER nor REQUEST appears, check the
service and bindings. If only the bridge sees a request, check forwarding
and filters. A request at the uplink without OFFER or ACK calls for a
router-side check. Responses seen at the uplink alone point to the return
path. For ACK at the host, check duplicate detection and route assignment.
Absence at a capture point alone cannot identify a faulty driver.
