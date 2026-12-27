//! Keep only adapter-specific observations. Never persist event XML.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, ERROR_TIMEOUT},
        System::{EventLog::*, Services::*},
    },
    core::w,
};

struct Event(EVT_HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            EvtClose(self.0);
        }
    }
}

/// Pull only future Windows network connectivity changes on this thread.
pub(crate) struct Connectivity {
    subscription: Event,
}
impl Connectivity {
    pub(crate) fn subscribe(ready: &crate::access::event::Event) -> Result<Self> {
        let handle = unsafe {
            EvtSubscribe(
                0,
                ready.handle(),
                w!("Microsoft-Windows-NCSI/Operational"),
                w!(
                    "*[System[Provider[@Name='Microsoft-Windows-NCSI'] and EventID=4042 and Version=0]]"
                ),
                0,
                std::ptr::null(),
                None,
                EvtSubscribeToFutureEvents,
            )
        };
        if handle == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self {
            subscription: Event(handle),
        })
    }

    pub(crate) fn drain(&self, id: &str) -> Result<Option<bool>> {
        let mut latest = None;
        let mut buf = [0u16; 4096];
        loop {
            let mut handle = 0;
            let mut count = 0;
            if unsafe { EvtNext(self.subscription.0, 1, &mut handle, 0, 0, &mut count) } == 0 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(n) if n == ERROR_NO_MORE_ITEMS as i32 || n == ERROR_TIMEOUT as i32)
                {
                    return Ok(latest);
                }
                return Err(err.into());
            }
            let event = Event(handle);
            let mut size = 0;
            if unsafe {
                EvtRender(
                    0,
                    event.0,
                    EvtRenderEventXml,
                    size_of_val(&buf) as u32,
                    buf.as_mut_ptr().cast(),
                    &mut size,
                    &mut count,
                )
            } != 0
                && let Some(loss) =
                    gateway_loss(&String::from_utf16_lossy(&buf[..size as usize / 2]), id)
            {
                latest = Some(loss);
            }
        }
    }
}

// NCSI 4042 v0 on Windows 11. Only consider a transition from Internet
// to None caused by SuspectArpProbeFailed. Either family recovering cancels it.
fn gateway_loss(xml: &str, id: &str) -> Option<bool> {
    let data = |key: &str| xml.split_once(key)?.1.split_once('<').map(|x| x.0);
    if !data("Name='InterfaceGuid'>")?.eq_ignore_ascii_case(id) {
        return None;
    }
    match data("Name='Capability'>")? {
        "2" => Some(false),
        "0" if data("Name='CapabilityChangeReason'>")? == "12"
            && data("Name='PreviousCapability'>")? == "2" =>
        {
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn service_running() -> Result<bool> {
    unsafe {
        let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        ensure!(!manager.is_null(), "Cannot open service manager");
        let service = OpenServiceW(manager, w!("Dhcp"), SERVICE_QUERY_STATUS);
        CloseServiceHandle(manager);
        ensure!(!service.is_null(), "DHCP service unavailable");
        let mut status = SERVICE_STATUS::default();
        let ok = QueryServiceStatus(service, &mut status);
        CloseServiceHandle(service);
        ensure!(ok != 0, "Cannot query DHCP service");
        Ok(status.dwCurrentState == SERVICE_RUNNING)
    }
}
fn parse(xml: &str, mac: &str) -> Option<Value> {
    let value = |key: &str| xml.split_once(key)?.1.split_once('<').map(|x| x.0);
    if mac.is_empty() || !value("Name='HWAddress'>")?.eq_ignore_ascii_case(mac) {
        return None;
    }
    let id = value("<EventID>")?.parse::<u32>().ok()?;
    let time = xml.split_once("SystemTime='")?.1.split_once('\'')?.0;
    let error = value("Name='StatusCode'>")
        .and_then(|s| s.parse::<u32>().ok())
        .map(|n| format!("0x{n:X}"));
    Some(json!({"time":time,"id":id,"error":error}))
}
pub(super) fn recent(mac: &str) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    unsafe {
        let log = Event(EvtQuery(
            0,
            w!("Microsoft-Windows-Dhcp-Client/Admin"),
            w!("*[System[(Level=2 or Level=3)]]"),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        ));
        ensure!(log.0 != 0, "DHCP event log unavailable");
        let mut buf = vec![0u16; 32768];
        for _ in 0..150 {
            let mut handle = 0;
            let mut count = 0;
            if EvtNext(log.0, 1, &mut handle, 1000, 0, &mut count) == 0 {
                ensure!(
                    std::io::Error::last_os_error().raw_os_error()
                        == Some(ERROR_NO_MORE_ITEMS as i32),
                    "Event read failed"
                );
                break;
            }
            let event = Event(handle);
            let mut size = 0;
            ensure!(
                EvtRender(
                    0,
                    event.0,
                    EvtRenderEventXml,
                    (buf.len() * 2) as u32,
                    buf.as_mut_ptr().cast(),
                    &mut size,
                    &mut count
                ) != 0,
                "Event render failed"
            );
            if let Some(item) = parse(&String::from_utf16_lossy(&buf[..size as usize / 2]), mac) {
                items.push(item);
                if items.len() == 5 {
                    break;
                }
            }
        }
    }
    Ok(items)
}
#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires read access to the Windows NCSI operational log"]
    fn subscribe_to_local_connectivity_events() -> anyhow::Result<()> {
        let ready = crate::access::event::Event::new()?;
        let stream = super::Connectivity::subscribe(&ready)?;
        assert_eq!(stream.drain("unrelated")?, None);
        Ok(())
    }

    #[test]
    fn ncsi_loss_is_adapter_and_reason_specific() {
        let xml = "<Data Name='InterfaceGuid'>{ABC}</Data><Data Name='Capability'>0</Data><Data Name='CapabilityChangeReason'>12</Data><Data Name='PreviousCapability'>2</Data>";
        assert_eq!(super::gateway_loss(xml, "{abc}"), Some(true));
        assert_eq!(super::gateway_loss(xml, "{other}"), None);
        assert_eq!(
            super::gateway_loss(&xml.replace(">12<", ">1<"), "{abc}"),
            None
        );
        assert_eq!(
            super::gateway_loss(&xml.replace(">2<", ">1<"), "{abc}"),
            None
        );
        assert_eq!(
            super::gateway_loss(&xml.replace(">0<", ">2<"), "{abc}"),
            Some(false)
        );
    }
    #[test]
    fn only_errors_for_this_mac() {
        let xml = "<EventID>1001</EventID><TimeCreated SystemTime='test'/><Data Name='HWAddress'>0102</Data><Data Name='StatusCode'>121</Data>";
        assert!(super::parse(xml, "ABCD").is_none());
        assert_eq!(super::parse(xml, "0102").unwrap()["error"], "0x79");
    }
}
