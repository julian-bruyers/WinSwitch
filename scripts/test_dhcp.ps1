# Exercise the exact elevated script with mocked cmdlets. No real network calls.
$ErrorActionPreference='Stop'
$source=Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\resources\windows\renew.ps1')
$guid='{00000000-0000-0000-0000-000000000003}'
$source=$source.Replace('__GUID__',$guid)
$nic=[pscustomobject]@{InterfaceGuid=$guid;HardwareInterface=$false;ifIndex=42;Name='Bridge';InterfaceDescription='Multiplexor'}
$config=[pscustomobject]@{SettingID=$guid;InterfaceIndex=42;DHCPEnabled=$true}
$address=[pscustomobject]@{IPAddress='169.254.1.1';AddressState='Preferred';PrefixOrigin='WellKnown'}
$offload=[pscustomobject]@{InterfaceDescription='Multiplexor';IpIPv4Enabled='RxTxEnabled';UdpIPv4Enabled='RxTxEnabled'}
$script:changes=0
$script:renewals=0
function Get-NetAdapter { $script:nic }
function Get-NetAdapterBinding {
    foreach ($component in 'ms_tcpip','ms_bridge') {
        [pscustomobject]@{Name='Bridge';Enabled=$true;ComponentID=$component}
    }
}
function Get-CimInstance { $script:config }
function Get-NetIPAddress { $script:address }
function Get-NetAdapterChecksumOffload { $script:offload }
function Set-NetAdapterChecksumOffload {
    param($InputObject,$IpIPv4Enabled,$UdpIPv4Enabled,[switch]$Confirm,[switch]$NoRestart)
    if (!$NoRestart) { throw 'Checksum settings must be staged together' }
    if ($InputObject -ne $script:offload -or $IpIPv4Enabled -ne 'Disabled' -or
        $UdpIPv4Enabled -ne 'Disabled' -or $args.Count) { throw 'Unexpected checksum change' }
    $script:changes++
}
$script:restarts=0
function Restart-NetAdapter {
    param($InputObject,[switch]$Confirm)
    if ($InputObject -ne $script:nic -or $InputObject.HardwareInterface) { throw 'Unexpected restart' }
    $script:restarts++
}
function Invoke-CimMethod {
    param($InputObject,$MethodName,$OperationTimeoutSec)
    if ($InputObject -ne $script:config -or $MethodName -ne 'RenewDHCPLease' -or !$OperationTimeoutSec) {
        throw 'Unexpected DHCP method'
    }
    $script:renewals++
    [pscustomobject]@{ReturnValue=0}
}
function Test-BridgeCall([string]$prepare,[string]$expected) {
    $body=[scriptblock]::Create($source.Replace('__PREPARE__',$prepare))
    try { $actual=& $body } catch { $actual=$_.Exception.Message }
    if ("$actual" -ne $expected) { throw "Expected [$expected], got [$actual]" }
}
Test-BridgeCall '$true' 'changed'
Test-BridgeCall '$false' ''
$address.AddressState='Tentative'
Test-BridgeCall '$true' 'changed'
$address.PrefixOrigin='Manual'
Test-BridgeCall '$true' ''
$address.PrefixOrigin='WellKnown'
$address.AddressState='Duplicate'
Test-BridgeCall '$true' ''
$address.AddressState='Preferred'
$offload.UdpIPv4Enabled='RxEnabled'
Test-BridgeCall '$true' ''
$offload.UdpIPv4Enabled='RxTxEnabled'
$address.IPAddress='192.0.2.1'
Test-BridgeCall '$true' ''
$address.AddressState='Tentative'
Test-BridgeCall '$true' ''
$config.DHCPEnabled=$false
Test-BridgeCall '$false' 'DHCP disabled or bridge configuration changed'
$config.DHCPEnabled=$true
$config.InterfaceIndex=43
Test-BridgeCall '$true' 'DHCP disabled or bridge configuration changed'
$nic.HardwareInterface=$true
Test-BridgeCall '$false' 'Virtual bridge identity changed'
if ($script:changes -ne 2 -or $script:renewals -ne 1 -or $script:restarts -ne 2) { throw 'Unexpected writes' }
'11 simulated DHCP checks passed.'

# Load only the pure parser. Never start a real capture in the test job.
$trace=Join-Path $PSScriptRoot 'trace_dhcp.ps1'
$errors=$null
$ast=[System.Management.Automation.Language.Parser]::ParseFile($trace,[ref]$null,[ref]$errors)
if ($errors) { throw $errors[0] }
$parser=$ast.Find({param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Get-Handshake'},$false)
. ([scriptblock]::Create($parser.Extent.Text))
$file=[IO.Path]::GetTempFileName()
try {
    # Minimal enhanced packet blocks with DHCP options after a padding byte.
    $stream=[Collections.Generic.List[byte]]::new()
    foreach ($type in 1,2,3,5,3,6) {
        $block=[byte[]]::new(280)
        $block[0]=6
        [BitConverter]::GetBytes([int]280).CopyTo($block,4)
        [BitConverter]::GetBytes([int]245).CopyTo($block,20)
        [BitConverter]::GetBytes([int]245).CopyTo($block,24)
        $block[32]=[byte]($stream.Count -ge 1120)
        ([byte[]](2,3,4,5,6,7)).CopyTo($block,56)
        ([byte[]](99,130,83,99,0,53,1,$type,255)).CopyTo($block,264)
        [BitConverter]::GetBytes([int]280).CopyTo($block,276)
        $stream.AddRange($block)
    }
    [IO.File]::WriteAllBytes($file,$stream.ToArray())
    $all=@(Get-Handshake $file '02-03-04-05-06-07' 'Bridge')
    if (($all.Message -join ',') -ne 'Discover,Offer,Request,Ack,Request,Nak' -or
        $all[0].Transaction -eq $all[4].Transaction) { throw 'Incorrect DHCP transaction decoding' }
    if (@(Get-Handshake $file '02-03-04-05-06-08' 'Bridge').Count) { throw 'Wrong MAC included' }
} finally { Remove-Item -LiteralPath $file }
'DHCP handshake, direct request and MAC filtering passed.'
