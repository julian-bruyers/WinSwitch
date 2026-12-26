use crate::{
    access::{event::Event, wide},
    bridge::{Backend, Windows},
    controller::{self, Mode},
    devices::{self, Profile, notifications::Subscription},
    settings,
};
use anyhow::{Context, Result};
use std::ptr::null_mut;
use std::sync::{
    OnceLock,
    atomic::{AtomicPtr, Ordering},
};
use windows_sys::Win32::System::Services::*;

pub const NAME: &str = "WinSwitch";
pub const SESSION_NAME: &str = "WinSwitch-session";
static SESSION_PROFILE: OnceLock<Profile> = OnceLock::new();
static STOP: OnceLock<Event> = OnceLock::new();
static STATUS: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(null_mut());

fn service_name() -> &'static str {
    if SESSION_PROFILE.get().is_some() {
        SESSION_NAME
    } else {
        NAME
    }
}

pub fn dispatch(session: Option<Profile>) -> Result<()> {
    if let Some(profile) = session {
        profile.validate()?;
        SESSION_PROFILE
            .set(profile)
            .map_err(|_| anyhow::anyhow!("Session already configured"))?;
    }
    STOP.set(Event::new()?)
        .map_err(|_| anyhow::anyhow!("Service dispatcher already started"))?;
    let mut name = wide(service_name());
    let list = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    if unsafe { StartServiceCtrlDispatcherW(list.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn report(state: u32, code: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_PRESHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: code,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            90000
        } else {
            0
        },
        ..Default::default()
    };
    unsafe {
        SetServiceStatus(STATUS.load(Ordering::Acquire), &status);
    }
}
unsafe extern "system" fn control(
    code: u32,
    _: u32,
    _: *mut std::ffi::c_void,
    _: *mut std::ffi::c_void,
) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN | SERVICE_CONTROL_PRESHUTDOWN => {
            report(SERVICE_STOP_PENDING, 0);
            if let Some(stop) = STOP.get() {
                stop.set();
            }
        }
        SERVICE_CONTROL_INTERROGATE => {}
        _ => return 120,
    }
    0
}

unsafe extern "system" fn main(_: u32, _: *mut *mut u16) {
    let h = unsafe {
        RegisterServiceCtrlHandlerExW(wide(service_name()).as_ptr(), Some(control), null_mut())
    };
    if h.is_null() {
        return;
    }
    STATUS.store(h, Ordering::Release);
    report(SERVICE_RUNNING, 0);
    let result = run();
    if let Err(e) = &result {
        controller::record_error(e)
    }
    report(SERVICE_STOPPED, if result.is_err() { 31 } else { 0 });
}
fn run() -> Result<()> {
    if let Some(profile) = SESSION_PROFILE.get() {
        let stop = STOP.get().context("Missing stop event")?;
        return controller::run(profile.clone(), Mode::Background, 0, stop);
    }
    let p: Profile = settings::load(settings::SERVICE)?.context("Service profile missing")?;
    p.validate()?;
    // A saved, active bridge can reconnect individual ports as they appear.
    // Initial setup still needs all devices to take a complete baseline.
    let saved = controller::journal()?;
    let resume = saved.as_ref().is_some_and(|j| {
        j.mode == Mode::Autostart
            && j.session.profile == p
            && j.session.bridge.is_some()
            && j.session.pending.is_none()
            && j.session.members == p.members()
    });
    let stop = STOP.get().context("Missing stop event")?;
    let changes = Subscription::register()?;
    let mut last_warning = None;
    while !stop.signalled() {
        let mut retry = None;
        if resume || !devices::waiting_for_hardware(&p) {
            // PnP can announce a NIC before the bridge driver accepts it.
            if saved.is_none()
                && let Err(e) = Windows.inventory().and_then(|i| i.ready(&p))
            {
                let warning = format!("{e:#}");
                if last_warning.as_ref() != Some(&warning) {
                    controller::record_error(&e);
                    last_warning = Some(warning);
                }
                retry = Some(std::time::Duration::from_secs(10));
            } else if !stop.signalled() {
                drop(changes);
                return controller::run(p, Mode::Autostart, 0, stop);
            }
        }
        if !changes.inbox.wait(stop, retry, &p, None)? {
            break;
        }
    }
    Ok(())
}
