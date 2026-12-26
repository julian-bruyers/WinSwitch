//! Windows callbacks only signal a bounded batch. NIC queries and netsh run
//! on the consumer thread, never inside a system notification callback.
use super::{Profile, windows::format_guid};
use crate::access::event::{Event, wait};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    io,
    ptr::{null_mut, without_provenance_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*,
    Foundation::HANDLE,
    NetworkManagement::{
        IpHelper::*,
        Ndis::{GUID_DEVINTERFACE_NET, NET_LUID_LH},
    },
    Networking::WinSock::AF_UNSPEC,
    System::Power::*,
    UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
    },
};

const SETTLE: Duration = Duration::from_millis(300);
const MAX_INTERFACES: usize = 32;

#[derive(Default)]
struct Batch {
    all: bool,
    interfaces: Vec<u64>,
}

impl Batch {
    fn add(&mut self, luid: Option<u64>) {
        match luid {
            Some(id) if !self.all && self.interfaces.contains(&id) => {}
            Some(id) if !self.all && self.interfaces.len() < MAX_INTERFACES => {
                self.interfaces.push(id)
            }
            _ => self.all = true,
        }
    }

    fn relevant(&self, profile: &Profile, bridge: Option<&str>) -> bool {
        self.all
            || self.interfaces.iter().any(|&value| {
                let mut guid = windows_sys::core::GUID::default();
                let luid = NET_LUID_LH { Value: value };
                if unsafe { ConvertInterfaceLuidToGuid(&luid, &mut guid) } != 0 {
                    // The device may already have disappeared.
                    return true;
                }
                let id = format_guid(guid);
                id == profile.uplink || profile.ports.contains(&id) || Some(id.as_str()) == bridge
            })
    }
}

pub(crate) struct Inbox {
    ready: Event,
    pending: Mutex<Batch>,
}

impl Inbox {
    pub fn recheck(&self) {
        self.signal(None);
    }

    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            ready: Event::new()?,
            pending: Mutex::default(),
        })
    }

    fn signal(&self, luid: Option<u64>) {
        let mut batch = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        batch.add(luid);
        self.ready.set();
    }

    fn take(&self) -> Batch {
        let mut batch = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.ready.reset();
        std::mem::take(&mut *batch)
    }

    /// No timeout on a healthy switch. A failed operation may request a retry.
    pub fn wait(
        &self,
        stop: &Event,
        retry: Option<Duration>,
        profile: &Profile,
        bridge: Option<&str>,
    ) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            let remaining = retry.map(|delay| delay.saturating_sub(start.elapsed()));
            match wait(&[stop.handle(), self.ready.handle()], remaining)? {
                Some(0) => return Ok(false),
                None => return Ok(true),
                _ => {
                    // Bound the delay even when a driver sends a burst of changes.
                    if wait(&[stop.handle()], Some(SETTLE))?.is_some() {
                        return Ok(false);
                    }
                    if self.take().relevant(profile, bridge)
                        || retry.is_some_and(|t| start.elapsed() >= t)
                    {
                        return Ok(true);
                    }
                }
            }
        }
    }
}

// Opaque integer cookies avoid dereferencing caller memory in a late callback.
// Never hold this lock while registering or cancelling a Windows subscription.
static NEXT: AtomicUsize = AtomicUsize::new(1);
static LISTENERS: Mutex<BTreeMap<usize, Arc<Inbox>>> = Mutex::new(BTreeMap::new());

fn notify(context: *const c_void, luid: Option<u64>) {
    let inbox = LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&context.addr())
        .cloned();
    if let Some(inbox) = inbox {
        inbox.signal(luid);
    }
}

unsafe extern "system" fn ip_change(
    context: *const c_void,
    row: *const MIB_IPINTERFACE_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    let luid = if kind == MibParameterNotification && !row.is_null() {
        // The row is owned by Windows and valid only during this callback.
        Some(unsafe { (*row).InterfaceLuid.Value }).filter(|&value| value != 0)
    } else {
        None
    };
    notify(context, luid);
}

unsafe extern "system" fn address_change(
    context: *const c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    notify(
        context,
        unsafe { row.as_ref().map(|r| r.InterfaceLuid.Value) }.filter(|v| *v != 0),
    );
}
unsafe extern "system" fn route_change(
    context: *const c_void,
    row: *const MIB_IPFORWARD_ROW2,
    _: MIB_NOTIFICATION_TYPE,
) {
    notify(
        context,
        unsafe { row.as_ref().map(|r| r.InterfaceLuid.Value) }.filter(|v| *v != 0),
    );
}

unsafe extern "system" fn pnp_change(
    _: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    if matches!(
        action,
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL | CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
    ) {
        notify(context, None);
    }
    0
}

unsafe extern "system" fn power_change(context: *const c_void, kind: u32, _: *const c_void) -> u32 {
    if matches!(kind, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
        notify(context, None);
    }
    0
}

pub(crate) struct Subscription {
    pub inbox: Arc<Inbox>,
    key: usize,
    ip: HANDLE,
    address: HANDLE,
    route: HANDLE,
    pnp: HCMNOTIFICATION,
    power: HANDLE,
    power_params: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
}

impl Subscription {
    pub fn register() -> Result<Self> {
        Self::register_inner(false)
    }

    fn register_inner(initial: bool) -> Result<Self> {
        let mut sub = Self {
            inbox: Arc::new(Inbox::new()?),
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            ip: null_mut(),
            address: null_mut(),
            route: null_mut(),
            pnp: null_mut(),
            power: null_mut(),
            power_params: Box::default(),
        };
        LISTENERS.lock().unwrap().insert(sub.key, sub.inbox.clone());
        let context = without_provenance_mut(sub.key);
        let rc = unsafe {
            NotifyIpInterfaceChange(AF_UNSPEC, Some(ip_change), context, initial, &mut sub.ip)
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32)).context("NotifyIpInterfaceChange");
        }
        let rc = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_change),
                context,
                false,
                &mut sub.address,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32))
                .context("NotifyUnicastIpAddressChange");
        }
        let rc = unsafe {
            NotifyRouteChange2(
                AF_UNSPEC,
                Some(route_change),
                context,
                false,
                &mut sub.route,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32)).context("NotifyRouteChange2");
        }
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface.ClassGuid = GUID_DEVINTERFACE_NET;
        let rc =
            unsafe { CM_Register_Notification(&filter, context, Some(pnp_change), &mut sub.pnp) };
        ensure!(
            rc == CR_SUCCESS,
            "CM_Register_Notification failed (CONFIGRET {rc})"
        );
        *sub.power_params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_change),
            Context: context,
        };
        let rc = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&raw mut *sub.power_params).cast(),
                &mut sub.power,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32))
                .context("PowerRegisterSuspendResumeNotification");
        }
        Ok(sub)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        LISTENERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
        unsafe {
            if !self.power.is_null() {
                PowerUnregisterSuspendResumeNotification(self.power as HPOWERNOTIFY);
            }
            if !self.pnp.is_null() {
                CM_Unregister_Notification(self.pnp);
            }
            for handle in [self.route, self.address, self.ip] {
                if !handle.is_null() {
                    CancelMibChangeNotify2(handle);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_registers_delivers_initial_ip_notice_and_unregisters() -> Result<()> {
        let sub = Subscription::register_inner(true)?;
        let key = sub.key;
        assert_eq!(
            wait(&[sub.inbox.ready.handle()], Some(Duration::from_secs(5)))?,
            Some(0)
        );
        drop(sub);
        assert!(!LISTENERS.lock().unwrap().contains_key(&key));
        // A late invocation must be harmless and must not reach a new subscriber.
        notify(without_provenance_mut(key), None);
        Ok(())
    }

    #[test]
    fn repeated_events_coalesce_and_stop_takes_priority() -> Result<()> {
        let inbox = Inbox::new()?;
        let stop = Event::new()?;
        for _ in 0..100 {
            inbox.signal(Some(7));
        }
        assert_eq!(inbox.take().interfaces, vec![7]);
        assert!(!inbox.ready.signalled());
        inbox.signal(None);
        assert!(inbox.wait(&stop, None, &Profile::default(), None)?);
        assert!(!inbox.ready.signalled());
        inbox.signal(None);
        stop.set();
        assert!(!inbox.wait(&stop, None, &Profile::default(), None)?);
        Ok(())
    }

    #[test]
    fn healthy_wait_only_ends_on_signal() -> Result<()> {
        let inbox = Inbox::new()?;
        let stop = Arc::new(Event::new()?);
        let trigger = stop.clone();
        let worker =
            std::thread::spawn(move || inbox.wait(&trigger, None, &Profile::default(), None));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!worker.is_finished());
        stop.set();
        assert!(!worker.join().unwrap()?);
        Ok(())
    }

    #[test]
    fn driver_retry_and_overflow() -> Result<()> {
        let inbox = Inbox::new()?;
        let stop = Event::new()?;
        assert!(inbox.wait(
            &stop,
            Some(Duration::from_millis(10)),
            &Profile::default(),
            None
        )?);
        for id in 1..=100 {
            inbox.signal(Some(id));
        }
        let batch = inbox.take();
        assert!(batch.all && batch.interfaces.len() <= MAX_INTERFACES);
        Ok(())
    }
}
