# Parameters are canonical GUID and IpAddr literals produced by Rust.
$ErrorActionPreference = 'Stop'
$id = [guid]'__GUID__'
$physical = __PHYSICAL__
$expected = @(__SERVERS__)
$nic = @(Get-NetAdapter -IncludeHidden | Where-Object { $_.InterfaceGuid -and [guid]$_.InterfaceGuid -eq $id })
if ($nic.Count -ne 1 -or [bool]$nic[0].HardwareInterface -ne $physical) {
  throw 'Adapter identity changed'
}
$index = $nic[0].ifIndex
$current = @()
foreach ($stack in @('Tcpip','Tcpip6')) {
  $key = "HKLM:\SYSTEM\CurrentControlSet\Services\$stack\Parameters\Interfaces\$($id.ToString('B'))"
  if (Test-Path -LiteralPath $key) {
    foreach ($entry in ((Get-ItemProperty -LiteralPath $key).NameServer -split '[,;\s]+')) {
      if ($entry) { $current += [ipaddress]::Parse($entry).ToString() }
    }
  }
}
if ($current.Count -and ($current -join ',') -ne ($expected -join ',')) {
  throw 'Another DNS configuration is present'
}
if (-not $current.Count) {
  Set-DnsClientServerAddress -InterfaceIndex $index -ServerAddresses $expected -ErrorAction Stop
}
$actual = @(Get-DnsClientServerAddress -InterfaceIndex $index | ForEach-Object {
  foreach ($value in $_.ServerAddresses) { [ipaddress]::Parse($value).ToString() }
})
foreach ($server in $expected) {
  if ($actual -notcontains $server) { throw 'Windows did not apply the DNS configuration' }
}
'verified'
