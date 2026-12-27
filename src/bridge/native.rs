//! Network adapter provider queries run in a bounded copy of WinSwitch.
//! The caller can stop a pending DHCP renewal without blocking reconnects.
use super::{mi::Client, *};
use crate::access::event::Event;
use std::net::IpAddr;
use windows_sys::Win32::NetworkManagement::IpHelper::*;

pub(crate) fn call(
    action: &str,
    ids: &[&str],
    seconds: u64,
    stop: Option<&Event>,
) -> Result<String> {
    let exe = std::env::current_exe()?;
    let mut args = vec!["--network-helper", action];
    args.extend_from_slice(ids);
    let output = access::capture_until(
        exe.to_str().context("Invalid executable path")?,
        &args,
        seconds,
        stop,
    )?;
    ensure!(
        output.status.success(),
        "Native {action} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub(crate) fn execute(args: &[String]) -> Result<()> {
    let (action, ids) = args.split_first().context("Missing operation")?;
    ensure!(
        !ids.is_empty() && ids.iter().all(|id| guid(id).is_ok_and(|v| v == *id)),
        "Invalid adapter identity"
    );
    if let ("restore-lease", [id]) = (action.as_str(), ids) {
        if crate::controller::recovery::renewal_target(id)? {
            renew_uplink(id)?;
        }
        return Ok(());
    }
    let mut c = Client::open()?;
    match (action.as_str(), ids) {
        ("snapshot", _) => println!("{}", snapshot(&mut c, ids)?),
        ("diagnose", [id]) => println!("{}", diagnose(&mut c, id)?),
        ("prepare" | "renew" | "acquire", [id]) => {
            ensure!(access::admin(), "Administrator rights required");
            let s = crate::controller::journal()?.context("No session")?.session;
            ensure!(
                s.bridge.as_ref() == Some(id)
                    && !s.profile.members().contains(id)
                    && check_active(&Windows.inventory()?, &s),
                "Bridge ownership or membership changed"
            );
            let index = verify_virtual(&mut c, id)?;
            let bound = bindings(&mut c)?;
            let components = bound.get(id).context("No bridge bindings")?;
            ensure!(
                ["ms_bridge", "ms_tcpip"]
                    .iter()
                    .all(|k| components.iter().any(|b| b == k)),
                "Bridge or IPv4 binding missing"
            );
            let h = host::read(&s)?;
            ensure!(
                h.ipv4.dhcp_enabled && h.link && h.uplink_connected && !h.ipv4.conflict,
                "Bridge DHCP or link unavailable"
            );
            if action == "prepare" {
                ensure!(
                    s.baseline
                        .as_ref()
                        .is_some_and(|v| v.interface_guid == s.profile.uplink
                            && v.dhcp_enabled
                            && v.had_valid_ipv4
                            && v.had_default_route),
                    "Missing working DHCP baseline"
                );
                if prepare(&mut c, id, index)? {
                    println!("changed");
                }
            } else if action == "renew" || h.ipv4.state != host::HostIpv4State::Ready {
                ensure!(h.can_renew(), "DHCP not ready");
                renew(id, index)?;
            }
        }
        _ => anyhow::bail!("Invalid network helper operation"),
    }
    Ok(())
}

#[derive(Serialize)]
struct Interface {
    family: &'static str,
    dhcp: &'static str,
    metric: String,
}
#[derive(Serialize)]
struct Snapshot<'a> {
    guid: &'a str,
    dns: Vec<IpAddr>,
    bindings: Vec<String>,
    interfaces: Vec<Interface>,
}

fn bindings(c: &mut Client) -> Result<BTreeMap<String, Vec<String>>> {
    let mut result = BTreeMap::<String, Vec<String>>::new();
    let query = "SELECT InstanceID, ComponentID, Enabled FROM MSFT_NetAdapterBindingSettingData WHERE Enabled=True";
    for row in c.query(query)? {
        let instance = row.text("InstanceID")?;
        let Some((adapter, component)) = instance.split_once("::") else {
            continue;
        };
        let Ok(id) = guid(adapter) else { continue };
        let name = row.text("ComponentID")?;
        ensure!(
            name.eq_ignore_ascii_case(component) && row.number("Enabled")? == 1,
            "Invalid binding identity"
        );
        result.entry(id).or_default().push(name);
    }
    for list in result.values_mut() {
        list.sort_by_cached_key(|s| s.to_ascii_lowercase());
    }
    Ok(result)
}
fn snapshot(c: &mut Client, ids: &[String]) -> Result<String> {
    let devices = devices::enumerate()?;
    let mut bound = bindings(c)?;
    let mut routes = BTreeSet::new();
    for r in c.persistent_routes()? {
        routes.insert(r.number("InterfaceIndex")?);
    }
    let mut rows = Vec::new();
    for id in ids {
        let mut matched = devices.iter().filter(|a| &a.guid == id && a.enabled);
        let index = matched
            .next()
            .context("Selected Ethernet adapter is missing or disabled")?
            .index;
        ensure!(
            matched.next().is_none() && host::interface(id)?.InterfaceIndex == index,
            "Physical adapter changed"
        );
        ensure!(!routes.contains(&index), "Persistent routes on {id}");
        let bindings = bound.remove(id).context("Missing Ethernet bindings")?;
        ensure!(
            !bindings
                .iter()
                .any(|v| matches!(v.as_str(), "vms_pp" | "ms_bridge")),
            "Existing bridge or virtual switch on {id}"
        );
        let mut interfaces = BTreeMap::new();
        let query = format!(
            "SELECT AddressFamily,Dhcp,AutomaticMetric,InterfaceMetric FROM MSFT_NetIPInterface WHERE InterfaceIndex={index}"
        );
        for r in c.query(&query)? {
            let af = r.number("AddressFamily")?;
            let family = match af {
                2 => "IPv4",
                23 => "IPv6",
                _ => anyhow::bail!("Unknown address family"),
            };
            let dhcp = match r.number("Dhcp")? {
                1 => "Enabled",
                0 => "Disabled",
                _ => anyhow::bail!("Unknown DHCP state"),
            };
            let metric = if r.number("AutomaticMetric")? == 1 {
                "automatic".into()
            } else {
                r.number("InterfaceMetric")?.to_string()
            };
            ensure!(
                interfaces
                    .insert(
                        af,
                        Interface {
                            family,
                            dhcp,
                            metric
                        }
                    )
                    .is_none(),
                "Ambiguous interface"
            );
        }
        ensure!(
            interfaces.get(&2).is_some_and(|v| v.dhcp == "Enabled"),
            "Select DHCP Ethernet adapters only ({id})"
        );
        for r in c.query(&format!(
            "SELECT PrefixOrigin FROM MSFT_NetIPAddress WHERE InterfaceIndex={index}"
        ))? {
            ensure!(r.number("PrefixOrigin")? != 1, "Manual address on {id}");
        }
        ensure!(
            host::interface(id)?.InterfaceIndex == index,
            "Adapter index changed"
        );
        rows.push(Snapshot {
            guid: id,
            dns: dns::manual(id)?,
            bindings,
            interfaces: interfaces.into_values().collect(),
        });
    }
    Ok(serde_json::to_string(&rows)?)
}
fn verify_virtual(c: &mut Client, id: &str) -> Result<u32> {
    let nic = host::interface(id)?;
    let row = c.one(&format!(
        "SELECT * FROM MSFT_NetAdapter WHERE DeviceID='{id}'"
    ))?;
    ensure!(
        nic.InterfaceAndOperStatusFlags._bitfield & 1 == 0
            && row.number("HardwareInterface")? == 0
            && row.number("InterfaceIndex")? == nic.InterfaceIndex
            && guid(&row.text("InterfaceGuid")?)? == id,
        "Virtual adapter identity changed"
    );
    Ok(nic.InterfaceIndex)
}
fn offload(c: &mut Client, id: &str) -> Result<(u32, u32)> {
    let row = c.one(&format!(
        "SELECT * FROM MSFT_NetAdapterChecksumOffloadSettingData WHERE InstanceID='{id}'"
    ))?;
    ensure!(
        guid(&row.text("InstanceID")?)? == id,
        "Checksum adapter changed"
    );
    Ok((row.number("IpIPv4Enabled")?, row.number("UdpIPv4Enabled")?))
}

fn safe_address(ip: std::net::Ipv4Addr, origin: u32, state: u32) -> bool {
    ip.is_link_local() && origin != 1 && matches!(state, 1 | 4)
}
fn prepare(c: &mut Client, id: &str, index: u32) -> Result<bool> {
    if offload(c, id)? != (3, 3) {
        return Ok(false);
    }
    let query = format!(
        "SELECT IPAddress,AddressState,PrefixOrigin FROM MSFT_NetIPAddress WHERE InterfaceIndex={index} AND AddressFamily=2"
    );
    for r in c.query(&query)? {
        if !safe_address(
            r.text("IPAddress")?.parse()?,
            r.number("PrefixOrigin")?,
            r.number("AddressState")?,
        ) {
            return Ok(false);
        }
    }
    ensure!(verify_virtual(c, id)? == index, "Bridge changed");
    c.stage_checksums(id)?;
    c.restart_virtual(id, index)?;
    Ok(true)
}
fn renewal_interface(id: &str, index: u32) -> Result<IP_ADAPTER_INDEX_MAP> {
    let mut bytes = 0;
    unsafe {
        let rc = GetInterfaceInfo(std::ptr::null_mut(), &mut bytes);
        ensure!(
            rc == windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
                && bytes as usize >= size_of::<IP_INTERFACE_INFO>(),
            "GetInterfaceInfo size failed ({rc})"
        );
        let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
        let info = buf.as_mut_ptr().cast::<IP_INTERFACE_INFO>();
        let rc = GetInterfaceInfo(info, &mut bytes);
        ensure!(rc == 0, "GetInterfaceInfo failed ({rc})");
        let count = usize::try_from((*info).NumAdapters)?;
        ensure!(
            count
                <= (buf.len() * 4 - std::mem::offset_of!(IP_INTERFACE_INFO, Adapter))
                    / size_of::<IP_ADAPTER_INDEX_MAP>(),
            "Invalid interface table"
        );
        let rows = std::slice::from_raw_parts(
            (&raw const (*info).Adapter).cast::<IP_ADAPTER_INDEX_MAP>(),
            count,
        );
        let row = rows
            .iter()
            .find(|r| r.Index == index)
            .context("Missing DHCP interface")?;
        let name = String::from_utf16(row.Name.split(|&v| v == 0).next().unwrap_or_default())?;
        ensure!(
            name.to_ascii_lowercase().ends_with(id) && host::interface(id)?.InterfaceIndex == index,
            "DHCP adapter changed"
        );
        Ok(*row)
    }
}
fn renew_uplink(id: &str) -> Result<()> {
    ensure!(access::admin(), "Administrator rights required");
    let nic = host::interface(id)?;
    ensure!(
        nic.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
        "Not a physical adapter"
    );
    renew(id, nic.InterfaceIndex)
}
fn renew(id: &str, index: u32) -> Result<()> {
    let adapter = renewal_interface(id, index)?;
    let rc = unsafe { IpRenewAddress(&adapter) };
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc as i32)).context("IpRenewAddress");
    }
    Ok(())
}
fn direction(value: u32) -> &'static str {
    match value {
        0 => "Disabled",
        1 => "TxEnabled",
        2 => "RxEnabled",
        3 => "RxTxEnabled",
        _ => "Unknown",
    }
}
fn diagnose(c: &mut Client, id: &str) -> Result<serde_json::Value> {
    use serde_json::json;
    let index = verify_virtual(c, id)?;
    let bound = bindings(c)?.remove(id).context("No active bindings")?;
    let (ip, udp) = offload(c, id).unwrap_or((4, 4));
    let mut addresses = Vec::new();
    let query = format!(
        "SELECT IPAddress,AddressState,SkipAsSource FROM MSFT_NetIPAddress WHERE InterfaceIndex={index} AND AddressFamily=2"
    );
    for r in c.query(&query)? {
        let state = match r.number("AddressState")? {
            0 => "Invalid",
            1 => "Tentative",
            2 => "Duplicate",
            3 => "Deprecated",
            4 => "Preferred",
            _ => "Unknown",
        };
        addresses.push(json!({"address":r.text("IPAddress")?,"state":state,"skip_as_source":r.number("SkipAsSource")?!=0}));
    }
    let nic = host::interface(id)?;
    let mac = nic
        .PhysicalAddress
        .iter()
        .take(nic.PhysicalAddressLength as usize)
        .map(|b| format!("{b:02X}"))
        .collect::<String>();
    let events = super::events::recent(&mac);
    let running = super::events::service_running()?;
    Ok(
        json!({"client_running":running,"ipv4_bound":bound.iter().any(|b|b=="ms_tcpip"),
        "renewal_interface_matched":renewal_interface(id,index).is_ok(),
        "ipv4_checksum_offload":direction(ip),"udp_ipv4_checksum_offload":direction(udp),
        "active_bindings":bound,"addresses":addresses,"event_log_readable":events.is_ok(),
        "recent_errors_for_mac":events.unwrap_or_default()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_automatic_link_local_addresses_allow_preparation() {
        let local = "169.254.1.1".parse().unwrap();
        for state in 0..=4 {
            assert_eq!(safe_address(local, 2, state), matches!(state, 1 | 4));
            assert!(!safe_address(local, 1, state));
            assert!(!safe_address("192.0.2.3".parse().unwrap(), 3, state));
        }
    }
    #[test]
    fn offload_directions() {
        assert_eq!(
            [0, 1, 2, 3].map(direction),
            ["Disabled", "TxEnabled", "RxEnabled", "RxTxEnabled"]
        );
    }
}
