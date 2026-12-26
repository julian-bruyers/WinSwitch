$ErrorActionPreference = 'Stop'
$id = [guid]'__GUID__'
$nic = @(Get-NetAdapter -IncludeHidden | Where-Object { [guid]$_.InterfaceGuid -eq $id })
if ($nic.Count -ne 1 -or $nic[0].HardwareInterface -ne $false) { throw 'Virtual bridge identity changed' }
$bindings = @(Get-NetAdapterBinding -InterfaceDescription $nic[0].InterfaceDescription -AllBindings |
    Where-Object { $_.Enabled -and $_.Name -eq $nic[0].Name } | Select-Object -ExpandProperty ComponentID)
if ($bindings -notcontains 'ms_tcpip' -or $bindings -notcontains 'ms_bridge') { throw 'Bridge or IPv4 binding missing' }
$c = @(Get-CimInstance Win32_NetworkAdapterConfiguration | Where-Object { $_.SettingID -eq $id.ToString('B') })
if ($c.Count -ne 1 -or $c[0].InterfaceIndex -ne $nic[0].ifIndex -or !$c[0].DHCPEnabled) {
    throw 'DHCP disabled or bridge configuration changed'
}
if (__PREPARE__) {
    # A new Windows bridge can lose outbound DHCPv4 when checksum tasks
    # are delegated to the multiplexor. Leave working leases, manual
    # settings, TCP, IPv6 and every physical adapter alone.
    $current = @(Get-NetIPAddress -InterfaceIndex $nic[0].ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue)
    foreach ($ip in $current) {
        # Windows can begin link-local address detection between the
        # controller's snapshot and this check. Never interrupt a pending
        # routable lease, a manually configured address or a conflict.
        if ($ip.IPAddress -notlike '169.254.*' -or $ip.PrefixOrigin -eq 'Manual' -or
            $ip.AddressState -notin 'Preferred','Tentative') { return }
    }
    $offload = @(Get-NetAdapterChecksumOffload -Name ([WildcardPattern]::Escape($nic[0].Name)))
    if ($offload.Count -ne 1 -or $offload[0].InterfaceDescription -ne $nic[0].InterfaceDescription) {
        throw 'Bridge checksum setting identity changed'
    }
    if ($offload[0].IpIPv4Enabled -eq 'RxTxEnabled' -and $offload[0].UdpIPv4Enabled -eq 'RxTxEnabled') {
        Set-NetAdapterChecksumOffload -InputObject $offload[0] -IpIPv4Enabled Disabled -UdpIPv4Enabled Disabled -NoRestart -Confirm:$false
        Restart-NetAdapter -InputObject $nic[0] -Confirm:$false
        'changed'
    }
    return
}
$result = Invoke-CimMethod -InputObject $c[0] -MethodName RenewDHCPLease -OperationTimeoutSec 135
if ($result.ReturnValue -ne 0) { throw "RenewDHCPLease failed ($($result.ReturnValue))" }
