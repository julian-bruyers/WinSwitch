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

If the host loses Internet while switching, run `.\WinSwitch.exe restore`
as administrator. This ends client forwarding and checks the original Ethernet
uplink. See [emergency recovery](doc/wiki/recovery.md).

### Usage
- [Terminal interface](doc/wiki/tui.md)
- [Command reference](doc/wiki/overview.md)
- [Compatibility and diagnostics](doc/wiki/doctor.md)
- [Stop and recover](doc/wiki/recovery.md)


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
