//! Send a single scoped RFC 4861 Router Solicitation. The OS processes replies.
use super::*;
use crate::access::event::Event;
use std::{
    io,
    net::Ipv6Addr,
    os::windows::io::{FromRawSocket, OwnedSocket},
};
use windows_sys::Win32::{NetworkManagement::IpHelper::*, Networking::WinSock::*};

struct Winsock;
impl Drop for Winsock {
    fn drop(&mut self) {
        unsafe {
            WSACleanup();
        }
    }
}
fn success(result: i32) -> Result<()> {
    if result == SOCKET_ERROR {
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }).into());
    }
    Ok(())
}
fn endpoint(ip: Ipv6Addr, index: u32) -> SOCKADDR_IN6 {
    let mut a = SOCKADDR_IN6 {
        sin6_family: AF_INET6,
        ..Default::default()
    };
    a.sin6_addr.u.Byte = ip.octets();
    a.Anonymous.sin6_scope_id = index;
    a
}
fn message(mac: &[u8]) -> [u8; 16] {
    let mut rs = [0u8; 16];
    rs[0] = 133;
    // Source link-layer address option, in units of 8 bytes.
    rs[8] = 1;
    rs[9] = 1;
    rs[10..].copy_from_slice(mac);
    rs
}

pub(super) fn solicit(s: &Session, stop: &Event) -> Result<()> {
    ensure!(access::admin(), "Router discovery requires the controller");
    let id = s.bridge.as_deref().context("No bridge")?;
    ensure!(
        !s.profile.members().contains(id) && check_active(&Windows.inventory()?, s),
        "Bridge changed"
    );
    let h = host::read(s)?;
    if !h.link || !h.uplink_connected || h.ipv6.default_route || stop.signalled() {
        return Ok(());
    }
    let source = h.ipv6.link_local.context("No IPv6 link-local address")?;
    let nic = host::interface(id)?;
    ensure!(
        nic.InterfaceAndOperStatusFlags._bitfield & 1 == 0 && nic.PhysicalAddressLength == 6,
        "Expected virtual Ethernet bridge"
    );
    let mut config = MIB_IPINTERFACE_ROW {
        Family: AF_INET6,
        InterfaceLuid: nic.InterfaceLuid,
        ..Default::default()
    };
    let code = unsafe { GetIpInterfaceEntry(&mut config) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32).into());
    }
    if config.RouterDiscoveryBehavior != RouterDiscoveryEnabled
        || config.AdvertisingEnabled
        || config.DisableDefaultRoutes
    {
        return Ok(());
    }
    let local = endpoint(source, nic.InterfaceIndex);
    let router = endpoint("ff02::2".parse()?, nic.InterfaceIndex);
    let rs = message(&nic.PhysicalAddress[..6]);
    let len = size_of::<SOCKADDR_IN6>() as i32;
    // Winsock supplies the IPv6 header and ICMPv6 checksum. No receive
    // socket or persistent network settings are needed.
    unsafe {
        let code = WSAStartup(0x0202, &mut WSADATA::default());
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code).into());
        }
        let _winsock = Winsock;
        let sock = socket(AF_INET6 as i32, SOCK_RAW, IPPROTO_ICMPV6);
        if sock == INVALID_SOCKET {
            return Err(io::Error::from_raw_os_error(WSAGetLastError()).into());
        }
        let _guard = OwnedSocket::from_raw_socket(sock as _);
        success(bind(sock, (&raw const local).cast(), len))?;
        for (key, value) in [
            (IPV6_MULTICAST_IF, nic.InterfaceIndex),
            (IPV6_MULTICAST_HOPS, 255),
        ] {
            success(setsockopt(
                sock,
                IPPROTO_IPV6,
                key,
                (&raw const value).cast(),
                size_of::<u32>() as i32,
            ))?;
        }
        ensure!(!stop.signalled(), "Stopping");
        success(sendto(
            sock,
            rs.as_ptr(),
            rs.len() as i32,
            0,
            (&raw const router).cast(),
            len,
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_router_request() {
        let m = message(&[2, 0, 0, 1, 2, 3]);
        assert_eq!(m, [133, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 0, 0, 1, 2, 3]);
        let target = endpoint("ff02::2".parse().unwrap(), 42);
        assert_eq!(unsafe { target.Anonymous.sin6_scope_id }, 42);
    }
}
