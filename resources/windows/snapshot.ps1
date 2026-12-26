# Invoked with canonical interface GUIDs from the controller.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$ids = @(__GUIDS__)
$devices = @(Get-NetAdapter -Physical)
$rows = foreach ($id in $ids) {
  $matchesById = @($devices | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$id })
  if ($matchesById.Count -ne 1) { throw "Ambiguous physical adapter $id" }
  $adapter = $matchesById[0]
  $idx = $adapter.ifIndex
  $interfaces = @(Get-NetIPInterface -InterfaceIndex $idx | Sort-Object AddressFamily)
  $v4 = @($interfaces | Where-Object AddressFamily -eq IPv4)
  if ($v4.Count -ne 1 -or $v4[0].Dhcp -ne 'Enabled') { throw "Select DHCP Ethernet adapters only ($id)" }
  $addresses = @(Get-NetIPAddress -InterfaceIndex $idx -ErrorAction SilentlyContinue | Where-Object PrefixOrigin -eq Manual)
  if ($addresses.Count) { throw "Manual network addresses on $id" }
  $manualDns = @()
  foreach ($stack in @('Tcpip','Tcpip6')) {
    $path = "HKLM:\SYSTEM\CurrentControlSet\Services\$stack\Parameters\Interfaces\$id"
    if (Test-Path -LiteralPath $path) {
      foreach ($entry in ((Get-ItemProperty -LiteralPath $path).NameServer -split '[,;\s]+')) {
        if ($entry) {
          $ip = [ipaddress]::Parse($entry)
          if ($ip.IsIPv6LinkLocal) { throw "Scoped DNS requires manual setup on $id" }
          $manualDns += $ip.ToString()
        }
      }
    }
  }
  $bindings = @(Get-NetAdapterBinding -InterfaceDescription $adapter.InterfaceDescription | Where-Object Enabled | Sort-Object ComponentID | Select-Object -ExpandProperty ComponentID)
  if ($bindings -contains 'vms_pp' -or $bindings -contains 'ms_bridge') { throw "Existing bridge or virtual switch on $id" }
  $routes = @(Get-NetRoute -InterfaceIndex $idx -PolicyStore PersistentStore -ErrorAction SilentlyContinue)
  if ($routes.Count) { throw "Persistent routes on $id" }
  [ordered]@{
    guid = $id
    dns = @($manualDns)
    bindings = $bindings
    interfaces = @($interfaces | ForEach-Object {
      [ordered]@{
        family = [string]$_.AddressFamily
        dhcp = [string]$_.Dhcp
        metric = if ($_.AutomaticMetric -eq 'Enabled') { 'automatic' } else { [string]$_.InterfaceMetric }
      }
    })
  }
}
ConvertTo-Json -InputObject @($rows) -Depth 5 -Compress
