# WinSwitch list

```powershell
WinSwitch list
WinSwitch list --json
```

Enumerate physical Ethernet interfaces using GetIfTable2. USB and PCIe are
identified from Windows device information when available. Unknown means the
bus could not be determined. A listed adapter is not necessarily bridgeable.
JSON includes the interface GUID and index, names, bus, enabled and connected
flags, link speeds in bits per second and cumulative byte counters.
