# WinSwitch doctor

```powershell
WinSwitch doctor
WinSwitch doctor --json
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
