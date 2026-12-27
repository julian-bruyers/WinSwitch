# Stop and recover

## Emergency host recovery

Run this locally in an administrator terminal. **Forwarding to attached
clients will stop.** The host may briefly lose connectivity during rebinding.

```powershell
WinSwitch restore
```

WinSwitch asks the matching controller to stop and waits for exclusive
control. If the controller has exited, it retries verified cleanup using
the saved session. It refuses to delete a bridge whose ownership or
membership cannot be confirmed. It never resets Wi-Fi, disables a physical
adapter or resets the Windows network stack. Autostart remains installed
and can start the switch at the next boot.

After cleanup WinSwitch checks the original Ethernet uplink for up to
45 seconds. Windows must report Internet on that interface and the
previously routed address families must be usable again. This cannot
guarantee access to every service. If a previously working DHCPv4
configuration is still missing after 12 seconds, WinSwitch may request
one renewal after rechecking the GUID, MAC, configuration and bridge
inventory. It never releases an address.

If verification fails, check `WinSwitch status` and retry `WinSwitch restore`.
The separate `PendingUplinkV1` record allows a retry after the bridge
has already been removed. It cannot authorize bridge deletion. Successful
verification or a new controller session clears it. Without a saved session
or pending check the command makes no changes and cannot verify Internet.

## Normal shutdown and interrupted setup

From an elevated terminal run `WinSwitch stop` to stop the switch.
Run `WinSwitch uninstall` to remove the optional autostart
service and its private copy under Program Files. Use the same portable
version that installed it. Removing a local developer copy is separate.

The controller saves versioned TOML records under
`HKLM\SOFTWARE\WinSwitch` using the Windows registry. The selected
interface GUIDs, original configuration fingerprint, pending step, confirmed
bridge GUID and members are recorded before further changes. No payloads
or network traffic are stored. Windows removes the bridge and rebinds the
interfaces. WinSwitch checks the saved DHCP baseline. It does not write
old DHCP leases or force static IPs. Explicit uplink DNS servers are saved
and applied only to a verified bridge adapter with the matching GUID. If
Windows clears them on removal, WinSwitch restores them to the original
physical uplink. Conflicting DNS changes block automatic restoration.

After a crash or power loss the bridge may still exist. Without an installed
service there is no startup cleanup. Use a local administrator session.

1. Run `WinSwitch status` and `WinSwitch doctor`.
2. Reconnect any missing adapters. Review the adapter IDs and bridge.
3. If the owner has exited, run `WinSwitch recover` to retry verified cleanup.
4. If ownership is uncertain or the Windows bindings differ, inspect Network
   Connections locally. Compare the saved session with Windows before
   correcting any settings. Leave unrelated bridges alone. Retry recovery after
   restoring the original adapter configuration.

No global network reset is performed. Keep the journal until recovery is
verified. If verification fails, the journal remains for another attempt.
