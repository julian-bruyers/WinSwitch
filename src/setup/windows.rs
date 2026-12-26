use crate::{
    access::{self, wide},
    controller::{self, Mode},
    devices::Profile,
    service::{NAME, SESSION_NAME},
    settings,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Services::*;

struct Handle(SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
impl Handle {
    fn new(raw: SC_HANDLE) -> Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error().into())
        } else {
            Ok(Handle(raw))
        }
    }
    fn manager() -> Result<Self> {
        ensure!(access::admin(), "Administrator rights required");
        Self::new(unsafe {
            OpenSCManagerW(
                null(),
                null(),
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
            )
        })
    }
    fn open(&self) -> Result<Self> {
        Self::new(unsafe { OpenServiceW(self.0, wide(NAME).as_ptr(), SERVICE_ALL_ACCESS) })
    }
    fn state(&self) -> Result<u32> {
        let mut status = SERVICE_STATUS::default();
        checked(unsafe { QueryServiceStatus(self.0, &mut status) })?;
        Ok(status.dwCurrentState)
    }
    fn verify(&self, path: &str) -> Result<()> {
        let mut buffer = [0usize; 2048];
        let ptr = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let mut bytes = 0;
        checked(unsafe {
            QueryServiceConfigW(
                self.0,
                ptr,
                std::mem::size_of_val(&buffer) as u32,
                &mut bytes,
            )
        })?;
        // QueryServiceConfigW stores the quoted binary path in this buffer.
        let mut iter = wide(path).into_iter().enumerate();
        ensure!(
            iter.all(|(i, c)| unsafe { *(*ptr).lpBinaryPathName.add(i) == c }),
            "Different service path. Refusing to modify."
        );
        Ok(())
    }
}
fn checked(rc: i32) -> Result<()> {
    if rc == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
fn binary() -> Result<(std::path::PathBuf, String)> {
    let path = settings::installed_path()?;
    let command = format!("\"{}\" --service", path.display());
    Ok((path, command))
}
fn check_copy(path: &std::path::Path) -> Result<()> {
    for p in [path.parent().unwrap(), path] {
        ensure!(
            fs::symlink_metadata(p)?.file_attributes() & 0x400 == 0,
            "Unexpected link in service path"
        );
    }
    ensure!(
        fs::read(path)? == fs::read(std::env::current_exe()?)?,
        "Installed copy differs. Use its own version to remove it."
    );
    Ok(())
}

/// Stage a protected copy for a single boot. Never run a user-writable
/// portable path as LocalSystem or register it for automatic startup.
pub fn install_session(profile: &Profile) -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    profile.validate()?;
    let manager = Handle::manager()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = settings::installed_path()?
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!(
            "WinSwitch-session-{}-{stamp}.exe",
            std::process::id()
        ));
    let mut source = fs::File::open(std::env::current_exe()?)?;
    let mut copy = fs::File::create_new(&path)?;
    let prepared = (|| -> Result<()> {
        io::copy(&mut source, &mut copy)?;
        copy.sync_all()?;
        drop(copy);
        check_copy(&path)?;
        checked(unsafe {
            MoveFileExW(
                wide(path.to_str().context("Invalid program path")?).as_ptr(),
                null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
        })?;
        Ok(())
    })();
    if let Err(e) = prepared {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    let command = format!(
        "\"{}\" --worker 0 background {} {}",
        path.display(),
        profile.uplink,
        profile.ports.iter().cloned().collect::<Vec<_>>().join(" ")
    );
    let service = Handle::new(unsafe {
        CreateServiceW(
            manager.0,
            wide(SESSION_NAME).as_ptr(),
            wide("WinSwitch - This Session").as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            wide(&command).as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
        )
    })?;
    let started = checked(unsafe { StartServiceW(service.0, 0, null()) });
    // SCM finishes deletion after the service stops and all handles close.
    checked(unsafe { DeleteService(service.0) })?;
    started?;
    wait_for_start(&service, profile, Mode::Background)
}

pub fn install(profile: &Profile) -> Result<()> {
    profile.validate()?;
    let manager = Handle::manager()?;
    let (path, command) = binary()?;
    let service = if let Some(previous) = settings::load::<Profile>(settings::SERVICE)? {
        ensure!(
            &previous == profile,
            "Run WinSwitch uninstall to remove the previous autostart profile"
        );
        check_copy(&path)?;
        let service = manager.open()?;
        service.verify(&command)?;
        ensure!(
            service.state()? == SERVICE_STOPPED,
            "Service already active. Check the adapter status."
        );
        service
    } else {
        let folder = path.parent().unwrap();
        fs::create_dir(folder).context("Service directory already exists or is inaccessible")?;
        let result = (|| -> Result<Handle> {
            fs::copy(std::env::current_exe()?, &path)?;
            check_copy(&path)?;
            Handle::new(unsafe {
                CreateServiceW(
                    manager.0,
                    wide(NAME).as_ptr(),
                    wide("WinSwitch Ethernet Switch").as_ptr(),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    wide(&command).as_ptr(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    null(),
                )
            })
        })();
        let service = match result {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_dir(folder);
                return Err(e);
            }
        };
        if let Err(e) = settings::save(settings::SERVICE, profile) {
            if unsafe { DeleteService(service.0) } != 0 {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_dir(folder);
            }
            return Err(e);
        }
        service
    };
    checked(unsafe { StartServiceW(service.0, 0, null()) })?;
    wait_for_start(&service, profile, Mode::Autostart)
}

fn wait_for_start(service: &Handle, profile: &Profile, mode: Mode) -> Result<()> {
    let start = Instant::now();
    loop {
        if service.state()? == SERVICE_STOPPED {
            anyhow::bail!(
                "Service stopped: {}. Check WinSwitch status.",
                controller::last_error().unwrap_or_else(|| "check Event Viewer".into())
            )
        }
        if let Some(j) = controller::journal()?
            && j.mode == mode
            && j.session.profile == *profile
            && j.session.pending.is_none()
            && j.session.members == profile.members()
            && controller::confirmed(&j)
        {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(120),
            "Bridge not confirmed yet. Inspect WinSwitch status."
        );
        thread::sleep(Duration::from_millis(300));
    }
}

pub fn uninstall() -> Result<()> {
    let _profile: Profile =
        settings::load(settings::SERVICE)?.context("No installed WinSwitch service")?;
    let manager = Handle::manager()?;
    let service = manager.open()?;
    let (path, command) = binary()?;
    service.verify(&command)?;
    check_copy(&path)?;
    ensure!(
        std::env::current_exe()?.canonicalize()? != path.canonicalize()?,
        "Use the portable copy to remove autostart"
    );
    checked(unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            SERVICE_DISABLED,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    })?;
    let state = service.state()?;
    if !matches!(state, SERVICE_STOPPED | SERVICE_STOP_PENDING) {
        checked(unsafe {
            ControlService(
                service.0,
                SERVICE_CONTROL_STOP,
                &mut SERVICE_STATUS::default(),
            )
        })?;
    }
    let start = Instant::now();
    while service.state()? != SERVICE_STOPPED {
        ensure!(
            start.elapsed() < Duration::from_secs(90),
            "Service is still stopping"
        );
        thread::sleep(Duration::from_millis(250))
    }
    ensure!(
        controller::journal()?.is_none(),
        "Recovery required. Autostart disabled, service retained."
    );
    checked(unsafe { DeleteService(service.0) })?;
    drop(service);
    settings::clear(settings::SERVICE)?;
    fs::remove_file(&path)?;
    let _ = fs::remove_dir(path.parent().unwrap());
    Ok(())
}
