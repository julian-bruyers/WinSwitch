# WinSwitch
Use your **Windows 10/11** PC as a network switch.


### Quick start
Download or build the portable Windows AMD64 executable. It can be renamed
to `WinSwitch.exe`. No installer is needed for portable operation.

```powershell
.\WinSwitch.exe list
.\WinSwitch.exe doctor
.\WinSwitch.exe
```

### Usage
- [Terminal interface](doc/wiki/tui.md)
- [Command reference](doc/wiki/overview.md)
- [Compatibility and diagnostics](doc/wiki/doctor.md)
- [Stop and recover](doc/wiki/recovery.md)
- [Hardware acceptance procedure](resources/package/hardware-validation.md)

This version supports DHCP Ethernet configurations, including manual DNS
servers on the uplink. Target ports require automatic DNS.
Wi-Fi, NAT, VLAN configuration and per-client QoS are outside v1.
Only one Windows bridge is supported. A pre-existing bridge blocks setup.


### Build
Follow [How to Build - Windows](doc/How%20to%20Build%20-%20Windows.md).
Run from the repository root.

```powershell
task setup -- --app-only --nodebug
task build
task test
task bundle
```


### License
`WinSwitch` is licensed under the GNU General Public License, version 3 [(GPL-3.0-only)](LICENSE).

For  third-party notices and dependencies refer to the [NOTICE.md](resources/package/NOTICE.md).
