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
