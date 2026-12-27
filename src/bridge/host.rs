//! Observations only. Never replay a lease or mix live addresses into the settings fingerprint.
use super::*;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{IpHelper::*, Ndis::*},
        Networking::WinSock::*,
    },
    core::GUID,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostBaseline {
    #[serde(default)]
    pub had_ipv6: bool,
    pub interface_guid: String,
    pub mac: String,
    pub dns: Vec<IpAddr>,
    pub dhcp_enabled: bool,
    pub had_valid_ipv4: bool,
    pub had_default_route: bool,
    pub ipv4_address: Option<Ipv4Addr>,
    pub prefix_length: Option<u8>,
    pub gateway: Option<Ipv4Addr>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum HostIpv4State {
    Initializing,
    WaitingForLink,
    WaitingForDhcp,
    LinkLocalOnly,
    MissingDefaultRoute,
    DhcpDisabled,
    AddressConflict,
    Ready,
    #[default]
    Unavailable,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ipv4 {
    pub dhcp_lease: bool,
    pub address: Option<Ipv4Addr>,
    pub prefix_length: Option<u8>,
    pub state: HostIpv4State,
    pub default_gateway: Option<Ipv4Addr>,
    pub default_route: bool,
    pub dhcp_enabled: bool,
    pub conflict: bool,
    pub expected: bool,
    pub route_expected: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ipv6 {
    pub available: bool,
    pub default_route: bool,
    pub discovery_attempts: u8,
    pub last_error: Option<String>,
    #[serde(skip)]
    pub link_local: Option<Ipv6Addr>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Recovery {
    pub attempts: u8,
    pub in_progress: bool,
    pub last_error: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Host {
    /// Windows' per-interface connectivity hint. Unknown is not proof of failure.
    #[serde(default)]
    pub internet: Option<bool>,
    pub ipv4: Ipv4,
    pub ipv6: Ipv6,
    pub recovery: Recovery,
    pub mac: String,
    pub link: bool,
    pub uplink_connected: bool,
}
impl Host {
    pub fn cidr(&self) -> String {
        self.ipv4
            .address
            .zip(self.ipv4.prefix_length)
            .map_or_else(|| "Missing".into(), |(a, p)| format!("{a}/{p}"))
    }
    pub fn gateway(&self) -> String {
        self.ipv4
            .default_gateway
            .map_or_else(|| "Missing".into(), |ip| ip.to_string())
    }
    pub(crate) fn expect(&mut self, expected: bool, route: bool) {
        self.ipv4.expected |= expected;
        self.ipv4.route_expected |= route;
        if self.ipv4.state == HostIpv4State::Ready
            && self.ipv4.route_expected
            && !self.ipv4.default_route
        {
            self.ipv4.state = HostIpv4State::MissingDefaultRoute;
        }
    }
    pub fn degraded(&self) -> bool {
        self.internet == Some(false) && self.ipv4.route_expected
            || self.ipv4.state != HostIpv4State::Ready
                && (self.ipv4.expected
                    || self.ipv4.conflict
                    || !self.link
                    || !self.uplink_connected)
    }
    pub fn can_renew(&self) -> bool {
        self.link
            && self.uplink_connected
            && self.ipv4.dhcp_enabled
            && !self.ipv4.conflict
            && self.ipv4.state != HostIpv4State::Initializing
    }
}

fn usable(ip: Ipv4Addr) -> bool {
    !ip.is_link_local()
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && ip.octets()[0] != 0
}
fn classify(ip: &Ipv4, linked: bool, tentative: bool) -> HostIpv4State {
    use HostIpv4State::*;
    if !linked {
        WaitingForLink
    } else if ip.conflict {
        AddressConflict
    } else if ip.address.is_some_and(usable) {
        if ip.route_expected && !ip.default_route {
            MissingDefaultRoute
        } else {
            Ready
        }
    } else if !ip.dhcp_enabled {
        DhcpDisabled
    } else if tentative {
        Initializing
    } else if ip.address.is_some_and(|a| a.is_link_local()) {
        LinkLocalOnly
    } else {
        WaitingForDhcp
    }
}

fn check(code: u32) -> Result<()> {
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32).into());
    }
    Ok(())
}
pub(super) fn interface(id: &str) -> Result<MIB_IF_ROW2> {
    let hex = guid(id)?.replace(['{', '}', '-'], "");
    let guid = GUID::from_u128(u128::from_str_radix(&hex, 16)?);
    let mut row = MIB_IF_ROW2::default();
    unsafe {
        check(ConvertInterfaceGuidToLuid(&guid, &mut row.InterfaceLuid))?;
        check(GetIfEntry2(&mut row))?;
    }
    Ok(row)
}
fn up(row: &MIB_IF_ROW2) -> bool {
    row.OperStatus == IfOperStatusUp && row.MediaConnectState != MediaConnectStateDisconnected
}

fn internet(index: u32) -> Option<bool> {
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    if unsafe { GetNetworkConnectivityHintForInterface(index, &mut hint) } != 0 {
        return None;
    }
    let level = hint.ConnectivityLevel;
    if level == NetworkConnectivityLevelHintInternetAccess {
        Some(true)
    } else if level == NetworkConnectivityLevelHintNone
        || level == NetworkConnectivityLevelHintLocalAccess
    {
        Some(false)
    } else {
        None
    }
}

pub(super) fn adapter(luid: u64) -> Result<(bool, Vec<IpAddr>)> {
    let mut size = 16384;
    for _ in 0..3 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let mut ptr = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // All list nodes and socket addresses borrow this aligned Windows buffer.
        unsafe {
            let rc = GetAdaptersAddresses(
                AF_UNSPEC as u32,
                GAA_FLAG_INCLUDE_ALL_INTERFACES,
                null(),
                ptr,
                &mut size,
            );
            if rc == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            check(rc)?;
            while let Some(a) = ptr.as_ref() {
                if a.Luid.Value == luid {
                    let mut list = Vec::new();
                    let mut server = a.FirstDnsServerAddress;
                    while let Some(d) = server.as_ref() {
                        let sa = d.Address.lpSockaddr;
                        if !sa.is_null() {
                            match (*sa).sa_family {
                                AF_INET => list.push(IpAddr::V4(Ipv4Addr::from(
                                    (*sa.cast::<SOCKADDR_IN>())
                                        .sin_addr
                                        .S_un
                                        .S_addr
                                        .to_ne_bytes(),
                                ))),
                                AF_INET6 => list.push(IpAddr::V6(Ipv6Addr::from(
                                    (*sa.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte,
                                ))),
                                _ => (),
                            }
                        }
                        server = d.Next;
                    }
                    return Ok((a.Anonymous2.Flags & IP_ADAPTER_DHCP_ENABLED != 0, list));
                }
                ptr = a.Next;
            }
        }
    }
    anyhow::bail!("Interface unavailable in Windows IP configuration")
}

fn gateway(rows: &[MIB_IPFORWARD_ROW2], luid: u64) -> Option<Ipv4Addr> {
    rows.iter()
        .filter(|r| unsafe {
            r.InterfaceLuid.Value == luid
                && r.DestinationPrefix.PrefixLength == 0
                && r.DestinationPrefix.Prefix.si_family == AF_INET
                && r.NextHop.si_family == AF_INET
                && !r.Loopback
                && r.ValidLifetime != 0
        })
        .filter_map(|r| {
            let ip = Ipv4Addr::from(unsafe { r.NextHop.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes());
            usable(ip).then_some((r.Metric, ip))
        })
        .min()
        .map(|(_, ip)| ip)
}
fn v6_route(rows: &[MIB_IPFORWARD_ROW2], luid: u64) -> bool {
    rows.iter().any(|r| unsafe {
        r.InterfaceLuid.Value == luid
            && r.DestinationPrefix.PrefixLength == 0
            && r.DestinationPrefix.Prefix.si_family == AF_INET6
            && r.NextHop.si_family == AF_INET6
            && !r.Loopback
            && r.ValidLifetime != 0
            && !Ipv6Addr::from(r.NextHop.Ipv6.sin6_addr.u.Byte).is_unspecified()
    })
}
fn addresses(h: &mut Host, rows: &[MIB_UNICASTIPADDRESS_ROW], luid: u64) -> bool {
    let mut tentative = false;
    for row in rows {
        if unsafe { row.InterfaceLuid.Value } != luid {
            continue;
        }
        let family = unsafe { row.Address.si_family };
        if family == AF_INET {
            h.ipv4.conflict |= row.DadState == IpDadStateDuplicate;
            tentative |= row.DadState == IpDadStateTentative;
        }
        if row.DadState != IpDadStatePreferred
            || row.SkipAsSource
            || row.ValidLifetime == 0
            || row.PreferredLifetime == 0
        {
            continue;
        }
        if family == AF_INET {
            let ip = Ipv4Addr::from(unsafe { row.Address.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes());
            if (usable(ip) || ip.is_link_local()) && !h.ipv4.address.is_some_and(usable) {
                h.ipv4.address = Some(ip);
                h.ipv4.dhcp_lease = usable(ip) && row.PrefixOrigin == IpPrefixOriginDhcp;
                h.ipv4.prefix_length = Some(row.OnLinkPrefixLength);
            }
        } else if family == AF_INET6 {
            let ip = Ipv6Addr::from(unsafe { row.Address.Ipv6.sin6_addr.u.Byte });
            if ip.is_unicast_link_local() {
                h.ipv6.link_local = Some(ip);
            }
            h.ipv6.available |= h.link
                && !ip.is_unicast_link_local()
                && !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast();
        }
    }
    tentative
}
fn observe(
    id: &str,
    uplink: Option<&str>,
    base: Option<&HostBaseline>,
) -> Result<(Host, Vec<IpAddr>)> {
    let nic = interface(id)?;
    let luid = unsafe { nic.InterfaceLuid.Value };
    let (dhcp, dns) = adapter(luid)?;
    let mut h = Host {
        internet: internet(nic.InterfaceIndex),
        link: up(&nic),
        uplink_connected: uplink.is_none_or(|id| interface(id).is_ok_and(|r| up(&r))),
        mac: nic.PhysicalAddress[..nic.PhysicalAddressLength as usize]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join("-"),
        ..Default::default()
    };
    let tentative;
    // Each API allocates a variable length table. Consume and free before the next fallible call.
    unsafe {
        let mut a = null_mut();
        check(GetUnicastIpAddressTable(AF_UNSPEC, &mut a))?;
        tentative = addresses(
            &mut h,
            std::slice::from_raw_parts((&raw const (*a).Table).cast(), (*a).NumEntries as usize),
            luid,
        );
        FreeMibTable(a.cast());
        let mut r = null_mut();
        check(GetIpForwardTable2(AF_UNSPEC, &mut r))?;
        let routes =
            std::slice::from_raw_parts((&raw const (*r).Table).cast(), (*r).NumEntries as usize);
        h.ipv4.default_gateway = gateway(routes, luid);
        h.ipv6.default_route = h.link && v6_route(routes, luid);
        FreeMibTable(r.cast());
    }
    h.ipv4.default_route = h.link && h.ipv4.default_gateway.is_some();
    h.ipv4.dhcp_enabled = dhcp;
    // Old journals have no evidence of an IPv6-only network. Report problems but
    // leave renewal to the operator until the first usable lease is observed.
    h.ipv4.expected = base.is_none_or(|b| b.had_valid_ipv4 || b.had_default_route);
    h.ipv4.route_expected = base.is_none_or(|b| b.had_default_route);
    h.ipv4.state = classify(&h.ipv4, h.link && h.uplink_connected, tentative);
    Ok((h, dns))
}
pub(crate) fn physical(id: &str) -> Result<Host> {
    let nic = interface(id)?;
    ensure!(
        nic.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
        "Expected physical uplink"
    );
    Ok(observe(id, None, None)?.0)
}

pub(super) fn baseline(id: &str) -> Result<HostBaseline> {
    let (h, dns) = observe(id, None, None)?;
    Ok(HostBaseline {
        had_ipv6: h.ipv6.available && h.ipv6.default_route,
        interface_guid: id.to_owned(),
        mac: h.mac,
        dns,
        dhcp_enabled: h.ipv4.dhcp_enabled,
        had_valid_ipv4: h.link && h.ipv4.address.is_some_and(usable) && !h.ipv4.conflict,
        had_default_route: h.ipv4.default_route,
        ipv4_address: h.ipv4.address,
        prefix_length: h.ipv4.prefix_length,
        gateway: h.ipv4.default_gateway,
    })
}
pub fn read(s: &Session) -> Result<Host> {
    Ok(observe(
        s.bridge.as_deref().context("Waiting for bridge")?,
        Some(&s.profile.uplink),
        s.baseline.as_ref(),
    )?
    .0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "read-only check requiring a saved local Ethernet selection"]
    fn read_physical_uplink_hint() -> Result<()> {
        let p = crate::settings::load::<Profile>(crate::settings::LAST)?.context("No selection")?;
        p.validate()?;
        let h = physical(&p.uplink)?;
        println!(
            "Ethernet link {}, IPv4 {:?}, IPv6 route {}, Windows Internet {:?}",
            h.link, h.ipv4.state, h.ipv6.default_route, h.internet
        );
        Ok(())
    }

    #[test]
    fn only_a_live_ipv6_route_on_the_bridge_counts() {
        let mut r = MIB_IPFORWARD_ROW2 {
            ValidLifetime: 30,
            ..Default::default()
        };
        r.InterfaceLuid.Value = 7;
        r.DestinationPrefix.Prefix.si_family = AF_INET6;
        r.NextHop.si_family = AF_INET6;
        r.NextHop.Ipv6.sin6_addr.u.Byte = "fe80::1".parse::<Ipv6Addr>().unwrap().octets();
        assert!(v6_route(&[r], 7));
        assert!(!v6_route(&[r], 9));
        r.DestinationPrefix.PrefixLength = 64;
        assert!(!v6_route(&[r], 7));
        r.DestinationPrefix.PrefixLength = 0;
        r.ValidLifetime = 0;
        assert!(!v6_route(&[r], 7));
    }

    #[test]
    fn address_and_gateway_are_independent() {
        let mut ip = Ipv4 {
            dhcp_enabled: true,
            expected: true,
            route_expected: true,
            ..Default::default()
        };
        assert_eq!(classify(&ip, true, false), HostIpv4State::WaitingForDhcp);
        for a in ["127.0.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255"] {
            assert!(!usable(a.parse().unwrap()));
        }
        ip.address = Some("169.254.1.1".parse().unwrap());
        assert_eq!(classify(&ip, true, false), HostIpv4State::LinkLocalOnly);
        ip.address = Some("192.0.2.2".parse().unwrap());
        assert_eq!(
            classify(&ip, true, false),
            HostIpv4State::MissingDefaultRoute
        );
        ip.default_route = true;
        assert_eq!(classify(&ip, true, false), HostIpv4State::Ready);
        ip.conflict = true;
        assert_eq!(classify(&ip, true, false), HostIpv4State::AddressConflict);
        assert_eq!(classify(&ip, false, false), HostIpv4State::WaitingForLink);
    }
    #[test]
    fn wlan_vpn_and_expired_defaults_do_not_count() {
        let mut r = MIB_IPFORWARD_ROW2 {
            ValidLifetime: 30,
            ..Default::default()
        };
        r.DestinationPrefix.Prefix.si_family = AF_INET;
        r.NextHop.si_family = AF_INET;
        r.NextHop.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([192, 0, 2, 1]);
        let mut rows = [r; 3];
        for (i, r) in rows.iter_mut().enumerate() {
            r.InterfaceLuid.Value = i as u64 + 1;
        }
        rows[2].ValidLifetime = 0;
        assert_eq!(gateway(&rows, 3), None);
        rows[2].ValidLifetime = 30;
        assert_eq!(gateway(&rows, 3), Some(Ipv4Addr::new(192, 0, 2, 1)));
    }
    #[test]
    fn require_completed_dad_and_usable_source() {
        let mut h = Host::default();
        let mut r = MIB_UNICASTIPADDRESS_ROW {
            DadState: IpDadStateTentative,
            ValidLifetime: 60,
            PreferredLifetime: 30,
            ..Default::default()
        };
        r.Address.si_family = AF_INET;
        r.Address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([192, 0, 2, 11]);
        assert!(addresses(&mut h, &[r], 0));
        assert!(h.ipv4.address.is_none());
        r.DadState = IpDadStatePreferred;
        r.SkipAsSource = true;
        addresses(&mut h, &[r], 0);
        assert!(h.ipv4.address.is_none());
        r.SkipAsSource = false;
        addresses(&mut h, &[r], 0);
        assert_eq!(h.ipv4.address, Some(Ipv4Addr::new(192, 0, 2, 11)));
        r.DadState = IpDadStateDuplicate;
        addresses(&mut h, &[r], 0);
        assert!(h.ipv4.conflict);
    }
}
