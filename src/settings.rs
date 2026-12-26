//! Machine state is independent of the portable executable's location.
use crate::access::wide;
use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::ptr::null_mut;
use windows_sys::Win32::System::Registry::*;

const KEY: &str = r"SOFTWARE\WinSwitch";
pub const SESSION: &str = "SessionV1";
pub const SERVICE: &str = "AutostartV1";
pub const LAST: &str = "LastSelectionV1";

fn check(rc: u32) -> Result<()> {
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc as i32).into());
    }
    Ok(())
}
pub fn load<T: DeserializeOwned>(name: &str) -> Result<Option<T>> {
    let mut size = 0;
    let key = wide(KEY);
    let name = wide(name);
    let read = |data, size| unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            data,
            size,
        )
    };
    let rc = read(null_mut(), &mut size);
    if rc == 2 {
        return Ok(None);
    }
    check(rc)?;
    ensure!(size <= 2_097_152, "Machine state exceeds 2 MiB");
    let mut buf = vec![0u8; size as usize];
    check(read(buf.as_mut_ptr().cast(), &mut size))?;
    let text = std::str::from_utf8(&buf[..size as usize])?;
    Ok(Some(toml::from_str(text).context(
        "Unreadable WinSwitch state. Do not overwrite or reset the network.",
    )?))
}
pub fn save(name: &str, value: &impl Serialize) -> Result<()> {
    let text = toml::to_string(value)?;
    ensure!(text.len() <= 2_097_152, "Machine state exceeds 2 MiB");
    check(unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            wide(name).as_ptr(),
            REG_BINARY,
            text.as_ptr().cast(),
            text.len() as u32,
        )
    })?;
    flush()
}
pub fn clear(name: &str) -> Result<()> {
    let rc =
        unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr(), wide(name).as_ptr()) };
    if rc == 2 {
        return Ok(());
    }
    check(rc)?;
    flush()
}
fn flush() -> Result<()> {
    let mut key = null_mut();
    // Flush only at operation boundaries, never on a packet or UI tick.
    unsafe {
        check(RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ))?;
        let rc = RegFlushKey(key);
        RegCloseKey(key);
        check(rc)
    }
}
pub fn installed_path() -> Result<std::path::PathBuf> {
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath},
    };
    let mut p = null_mut();
    let rc = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut p) };
    ensure!(rc == 0, "Program Files not available");
    let path = unsafe {
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16(std::slice::from_raw_parts(p, len));
        CoTaskMemFree(p.cast());
        s?
    };
    Ok(std::path::Path::new(&path)
        .join("WinSwitch")
        .join("WinSwitch.exe"))
}
