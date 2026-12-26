# Explicit, elevated, one-shot capture. Keep only the host DHCP message types.
param([string]$WinSwitch = "$PSScriptRoot\..\dist\WinSwitch.exe")
$ErrorActionPreference = 'Stop'
$pkt = "$env:SystemRoot\System32\pktmon.exe"
function Invoke-PacketMonitor {
    $lines = & $pkt @args
    if ($LASTEXITCODE) { throw ($lines -join ' ') }
    return $lines
}
function Get-Handshake($file, $mac, $side) {
    $bytes = [IO.File]::ReadAllBytes($file)
    # PktMon emits little-endian pcapng enhanced packet blocks.
    for ($i=0; $i+12 -le $bytes.Length; $i+=$length) {
        $length=[BitConverter]::ToUInt32($bytes,$i+4)
        if ($length -lt 12 -or $i+$length -gt $bytes.Length) { throw 'Invalid pcapng block' }
        if ([BitConverter]::ToUInt32($bytes,$i) -ne 6 -or $length -lt 32) { continue }
        $end=$i+28+[BitConverter]::ToUInt32($bytes,$i+20)
        if ($end -gt $i+$length-4) { throw 'Truncated packet' }
        for ($k=$i+28+236; $k+4 -lt $end; $k++) {
            if ([BitConverter]::ToUInt32($bytes,$k) -ne 0x63538263) { continue }
            if ([BitConverter]::ToString($bytes,$k-208,6) -ne $mac) { continue }
            $xid=[BitConverter]::ToString($bytes,$k-232,4)
            for ($n=$k+4; $n+1 -lt $end;) {
                $code=$bytes[$n++]
                if ($code -eq 255) { break }
                if (!$code) { continue }
                $size=$bytes[$n++]
                if ($n+$size -gt $end) { break }
                if ($code -eq 53 -and $size -eq 1) {
                    $type=@('Unknown','Discover','Offer','Request','Decline','Ack','Nak','Release','Inform')[$bytes[$n]]
                    [pscustomobject]@{Side=$side;Transaction=$xid;Message=$type}
                    break
                }
                $n+=$size
            }
            break
        }
    }
}
$s = & $WinSwitch status --json | ConvertFrom-Json
if ($s.state -ne 'managed' -or !$s.bridge -or !$s.bridge_active) { throw 'No verified managed bridge' }
if ($s.host.recovery.in_progress) { throw 'Wait for the current DHCP request to finish.' }
$nic = @(Get-NetAdapter -IncludeHidden | Where-Object { $_.InterfaceGuid -eq $s.bridge })
if ($nic.Count -ne 1 -or $nic[0].HardwareInterface) { throw 'Ambiguous bridge' }
$components = Invoke-PacketMonitor list
function Find-Component($guid) {
    $a = @(Get-NetAdapter -IncludeHidden | Where-Object { $_.InterfaceGuid -eq $guid })
    if ($a.Count -ne 1) { throw 'Adapter identity changed' }
    $pattern='^\s*(\d+)\s+'+[regex]::Escape($a[0].MacAddress)+'\s+'+[regex]::Escape($a[0].InterfaceDescription)+'\s*$'
    $found = @(foreach ($line in $components) { if ($line -match $pattern) { $Matches[1] } })
    if ($found.Count -ne 1) { throw "Ambiguous PktMon ID for $guid" }
    return [int]$found[0]
}
$hostId=Find-Component $s.bridge
$uplinkId=Find-Component $s.profile.uplink
if ($hostId -eq $uplinkId) { throw 'Indistinguishable components' }
if ((Invoke-PacketMonitor status | Out-String).Trim() -ne 'Packet Monitor is not running.' -or
    (Invoke-PacketMonitor filter list | Out-String).Trim() -notmatch '^Packet Filters:\s+None$') {
    throw 'PktMon busy, existing filters or unsupported language. No capture started.'
}
$token='WS'+[guid]::NewGuid().ToString('N').Substring(0,10)
$etl=Join-Path $env:TEMP "$token.etl"
$pcap=Join-Path $env:TEMP "$token.pcapng"
try {
    Invoke-PacketMonitor filter add $token -d IPv4 -t UDP -p 67 68 | Out-Null
    try {
        $filters=Invoke-PacketMonitor filter list | Out-String
        if (!$filters.Contains($token)) { throw 'Missing DHCP filter' }
        Invoke-PacketMonitor start --capture --comp $hostId $uplinkId --pkt-size 0 --file-name $etl --file-size 8 | Out-Null
        try {
            & $WinSwitch renew
            if ($LASTEXITCODE) { throw 'Renew not queued' }
            Start-Sleep -Seconds 30
        } finally { Invoke-PacketMonitor stop | Out-Null }
    } finally {
        if ((Invoke-PacketMonitor filter list | Out-String) -eq $filters -and $filters.Contains($token)) {
            Invoke-PacketMonitor filter remove | Out-Null
        } else { Write-Warning "Filter list changed. Check $token manually." }
    }
    $events = @(foreach ($side in 'Bridge','Uplink') {
        $id=if ($side -eq 'Bridge') { $hostId } else { $uplinkId }
        Invoke-PacketMonitor etl2pcap $etl --component-id $id --out $pcap | Out-Null
        Get-Handshake $pcap $nic[0].MacAddress $side
        Remove-Item -LiteralPath $pcap
    })
    $events | Group-Object Transaction,Side,Message | Select-Object Name,Count
    if (!$events.Count) { Write-Warning 'No host DHCP packets observed. Check the client service and IPv4 binding.' }
    foreach ($group in ($events | Group-Object Transaction)) {
        $local=@($group.Group | Where-Object Side -eq Bridge | Select-Object -ExpandProperty Message)
        $wire=@($group.Group | Where-Object Side -eq Uplink | Select-Object -ExpandProperty Message)
        $hint=if ($local -contains 'Ack') {
            'ACK at bridge. Check the resulting address, conflicts and route.'
        } elseif ($wire -contains 'Nak' -or $local -contains 'Nak') {
            'NAK observed. Check the lease on the DHCP server.'
        } elseif ($wire -contains 'Ack' -or ($wire -contains 'Offer' -and $local -notcontains 'Offer' -and $local -notcontains 'Request')) {
            'Response at uplink only. Check the return path and filters.'
        } elseif ($wire -contains 'Request' -or $wire -contains 'Discover') {
            'Request at uplink without a confirmed ACK. Check server and network path.'
        } elseif ($local -contains 'Request' -or $local -contains 'Discover') {
            'Request at bridge only. Check forwarding and drivers.'
        } else { 'Incomplete exchange.' }
        Write-Information "$($group.Name)  $hint" -InformationAction Continue
    }
} finally {
    foreach ($path in $etl,$pcap) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
    }
}
