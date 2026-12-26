use super::Adapter;
use crate::access::wide;
use anyhow::Result;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::System::Registry::*;

fn utf16(value: &[u16]) -> String {
    String::from_utf16_lossy(value.split(|x| *x == 0).next().unwrap_or_default())
}

/// A default route is a hint, never permission to join an interface.
pub fn suggest_uplink(adapters: &[Adapter]) -> Option<String> {
    let mut table = std::ptr::null_mut();
    if unsafe { GetIpForwardTable2(0, &mut table) } != 0 {
        return None;
    }
    // Both IPv4 and IPv6 may name the same default interface.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table).cast::<MIB_IPFORWARD_ROW2>(),
            (*table).NumEntries as usize,
        )
    };
    let mut choices = adapters.iter().filter(|d| {
        d.enabled
            && d.connected
            && rows
                .iter()
                .any(|r| r.InterfaceIndex == d.index && r.DestinationPrefix.PrefixLength == 0)
    });
    let best = choices
        .next()
        .filter(|_| choices.next().is_none())
        .map(|d| d.guid.clone());
    unsafe { FreeMibTable(table.cast()) };
    best
}

fn bus(id: &str) -> String {
    let key = wide(&format!(
        r"SYSTEM\CurrentControlSet\Control\Network\{{4D36E972-E325-11CE-BFC1-08002BE10318}}\{id}\Connection"
    ));
    let mut buffer = [0u16; 512];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // The value contains the PnP enumerator, e.g. USB or PCI.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            wide("PnpInstanceID").as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 {
        return "Unknown".into();
    }
    match utf16(&buffer).split('\\').next().unwrap_or_default() {
        "PCI" => "PCIe",
        "USB" => "USB",
        _ => "Other",
    }
    .into()
}

pub(super) fn format_guid(g: windows_sys::core::GUID) -> String {
    let d = u64::from_be_bytes(g.data4);
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:04x}-{:012x}}}",
        g.data1,
        g.data2,
        g.data3,
        d >> 48,
        d & 0xffff_ffff_ffff
    )
}

pub fn enumerate() -> Result<Vec<Adapter>> {
    let mut table = std::ptr::null_mut();
    let rc = unsafe { GetIfTable2(&mut table) };
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc as i32).into());
    }
    // GetIfTable2 returns a variable length table; copy before FreeMibTable.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        )
    };
    let mut result = Vec::new();
    for row in rows {
        let flags = row.InterfaceAndOperStatusFlags._bitfield;
        // HardwareInterface, !FilterInterface, !EndPointInterface, Ethernet.
        if flags & 0x83 != 1
            || row.Type != MIB_IF_TYPE_ETHERNET
            || row.OperStatus == 6
            || !matches!(row.PhysicalMediumType, 0 | 14)
        {
            continue;
        }
        let guid = format_guid(row.InterfaceGuid);
        let bus = bus(&guid);
        let description = utf16(&row.Description);
        let lower = description.to_ascii_lowercase();
        if [
            "bluetooth",
            "virtual",
            "miniport",
            "hyper-v",
            "vpn",
            "vmware",
        ]
        .iter()
        .any(|key| lower.contains(key))
        {
            continue;
        }
        let speed = |s| if s == u64::MAX { 0 } else { s };
        result.push(Adapter {
            guid,
            bus,
            index: row.InterfaceIndex,
            name: utf16(&row.Alias),
            description,
            connected: row.MediaConnectState == 1,
            enabled: row.AdminStatus == 1,
            rx_speed: speed(row.ReceiveLinkSpeed),
            tx_speed: speed(row.TransmitLinkSpeed),
            received: row.InOctets,
            sent: row.OutOctets,
        });
    }
    unsafe { FreeMibTable(table.cast()) };
    result.sort_by_key(|a| a.index);
    Ok(result)
}
