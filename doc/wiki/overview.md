# WinSwitch command overview

| Invocation | Effect |
| --- | --- |
| [WinSwitch](tui.md) | Open setup or reconnect to an existing session. |
| [WinSwitch list](list.md) | List physical Ethernet candidates. |
| [WinSwitch status](status.md) | Read the controller and recorded session. |
| [WinSwitch doctor](doctor.md) | Compare Windows bridge support with the detected adapters. |
| [WinSwitch doctor --dhcp](doctor.md) | Inspect the host DHCP client, bridge bindings and recent errors. |
| WinSwitch renew | Queue a DHCPv4 renewal on the current verified bridge. |
| WinSwitch background UPLINK PORT... | Start This Session with explicit physical interface GUIDs from `list`. |
| [WinSwitch stop](recovery.md) | Stop the active switch and restore the saved settings. |
| [WinSwitch restore](recovery.md) | End switching or recover an interrupted session and verify host Internet on Ethernet. |
| [WinSwitch recover](recovery.md) | Retry verified cleanup after an interrupted session. |
| [WinSwitch uninstall](recovery.md) | Stop and remove the matching autostart service. |

Use `-h` or `--help` for command help. Use `-V` or `--version` for the
package version. Diagnostic commands can emit JSON and never start a switch.
Run background, renew, stop, restore, recover and uninstall from an elevated terminal.
Exit codes are 0 for a completed command, 1 for an execution error and 2 for
invalid syntax. Read the warnings array when evaluating a diagnostic report.
