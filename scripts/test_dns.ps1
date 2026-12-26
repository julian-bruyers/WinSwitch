# Execute the embedded DNS script against a disposable simulated Windows adapter.
$ErrorActionPreference = 'Stop'
$source = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\resources\windows\dns.ps1')
$guid = '{00000000-0000-0000-0000-000000000001}'
$source = $source.Replace('__GUID__', $guid).Replace('__SERVERS__', "'192.0.2.1','192.0.2.2'")
$script:network = @{
  Hardware = $false
  Stored = ''
  Servers = @()
  Calls = 0
}

function Get-NetAdapter {
  param([switch]$IncludeHidden)
  [pscustomobject]@{InterfaceGuid=$guid; HardwareInterface=$script:network.Hardware; ifIndex=42}
}
function Test-Path {
  param([string]$LiteralPath)
  $LiteralPath -match '\\Tcpip\\'
}
function Get-ItemProperty {
  param([string]$LiteralPath)
  [pscustomobject]@{NameServer=$script:network.Stored}
}
function Set-DnsClientServerAddress {
  param([int]$InterfaceIndex, [string[]]$ServerAddresses, [string]$ErrorAction)
  if ($InterfaceIndex -ne 42) { throw 'Unexpected adapter' }
  $script:network.Servers = $ServerAddresses
  $script:network.Stored = $ServerAddresses -join ','
  $script:network.Calls++
}
function Get-DnsClientServerAddress {
  param([int]$InterfaceIndex)
  [pscustomobject]@{ServerAddresses=$script:network.Servers}
}
function Assert-DnsTransfer {
  param([string]$Physical, [string]$Expected, [int]$Calls)
  $body = [scriptblock]::Create($source.Replace('__PHYSICAL__',$Physical))
  try {
    $observed = & $body
  } catch {
    $observed = $_.Exception.Message
  }
  if ($observed -ne $Expected -or $script:network.Calls -ne $Calls) {
    throw "Expected $Expected after $Calls writes, observed $observed"
  }
}

Assert-DnsTransfer '$false' 'verified' 1
Assert-DnsTransfer '$false' 'verified' 1
Assert-DnsTransfer '$true' 'Adapter identity changed' 1
$script:network.Hardware = $true
$script:network.Stored = '192.0.2.10'
Assert-DnsTransfer '$true' 'Another DNS configuration is present' 1
$script:network.Stored = ''
Assert-DnsTransfer '$true' 'verified' 2
Write-Output '5 simulated DNS checks passed.'
