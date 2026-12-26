$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$id=[guid]'__GUID__'
$n=@(Get-NetAdapter -IncludeHidden | Where-Object { [guid]$_.InterfaceGuid -eq $id })
if ($n.Count -ne 1 -or $n[0].HardwareInterface) { throw 'Virtual bridge unavailable' }
$a=$n[0]
$components=@(Get-NetAdapterBinding -InterfaceDescription $a.InterfaceDescription -AllBindings |
    Where-Object { $_.Enabled -and $_.Name -eq $a.Name } | Select-Object -ExpandProperty ComponentID)
$mac=$a.MacAddress.Replace('-','')
$offload=Get-NetAdapterChecksumOffload -Name ([WildcardPattern]::Escape($a.Name)) -ErrorAction SilentlyContinue
$log='Microsoft-Windows-Dhcp-Client/Admin'
$events=@()
$readable=$true
try {
    $null=Get-WinEvent -ListLog $log
    $events=@(Get-WinEvent -FilterHashtable @{LogName=$log; Level=2,3} -MaxEvents 150 -ErrorAction SilentlyContinue |
        Where-Object { $mac -and $_.ToXml().Contains($mac) } | Select-Object -First 5 |
        ForEach-Object {
            $code=$null
            if ($_.Id -eq 1001) { $code='0x{0:X}' -f $_.Properties[-1].Value }
            [ordered]@{time=$_.TimeCreated.ToString('o');id=$_.Id;error=$code}
        })
} catch { $readable=$false }
$addresses=@(Get-NetIPAddress -InterfaceIndex $a.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    ForEach-Object { [ordered]@{address=$_.IPAddress;state=$_.AddressState.ToString();skip_as_source=$_.SkipAsSource} })
[ordered]@{
    client_running=((Get-Service Dhcp).Status -eq 'Running')
    ipv4_bound=($components -contains 'ms_tcpip')
    ipv4_checksum_offload=[string]$offload.IpIPv4Enabled
    udp_ipv4_checksum_offload=[string]$offload.UdpIPv4Enabled
    active_bindings=$components
    addresses=$addresses
    event_log_readable=$readable
    recent_errors_for_mac=$events
} | ConvertTo-Json -Depth 5 -Compress
