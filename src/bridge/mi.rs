//! Synchronous local Windows Management Infrastructure calls. The SDK
//! exposes these as inline functions in mi.h. windows-sys represents the
//! MI_CALL slots as isize, so keep their typed declarations in one place.
use crate::access::wide;
use anyhow::{Context, Result, ensure};
use std::{
    cell::UnsafeCell,
    marker::PhantomData,
    ptr::{null, null_mut},
};
use windows_sys::{Win32::System::Wmi::*, core::w};

type Text = *const u16;
type Row = *mut MI_Instance;
type ResultRow = *const MI_Instance;
type Operation = *mut MI_Operation;
type Options = *mut MI_OperationOptions;
type App = *mut MI_Application;
type Session = *mut MI_Session;
type Callbacks = *mut MI_OperationCallbacks;
const NS: Text = w!("root/StandardCimv2");

// All callers hold an initialized SDK object and use the exact slot
// signature from MI version 1. No user-provided function pointers.
macro_rules! method {
    ($obj:expr, $name:ident, ($($arg:ty),*) -> $ret:ty) => {{
        let slot = (*($obj).ft).$name;
        assert_ne!(slot, 0);
        std::mem::transmute::<isize,unsafe extern "system" fn($($arg),*) -> $ret>(slot)
    }};
}
fn check(rc: MI_Result) -> Result<()> {
    ensure!(rc == MI_RESULT_OK, "Windows MI error {rc}");
    Ok(())
}
pub(super) struct Client {
    app: MI_Application,
    // MI requires a mutable session handle even for synchronous queries.
    // Owned results borrow the client and may be passed to a later call.
    session: UnsafeCell<MI_Session>,
}
impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            if !(*self.session.get()).ft.is_null() {
                method!(*self.session.get(),Close,(Session,*mut std::ffi::c_void,Option<unsafe extern "system" fn(*mut std::ffi::c_void)>)->MI_Result)(
                    self.session.get(),
                    null_mut(),
                    None,
                );
            }
            if !self.app.ft.is_null() {
                method!(self.app,Close,(App)->MI_Result)(&mut self.app);
            }
        }
    }
}
struct Settings(MI_OperationOptions);
impl Drop for Settings {
    fn drop(&mut self) {
        if !self.0.ft.is_null() {
            unsafe { method!(self.0,Delete,(Options)->())(&mut self.0) }
        }
    }
}
struct Results(MI_Operation);
impl Drop for Results {
    fn drop(&mut self) {
        if !self.0.ft.is_null() {
            unsafe {
                method!(self.0,Close,(Operation)->MI_Result)(&mut self.0);
            }
        }
    }
}
pub(super) struct Instance<'a>(Row, PhantomData<&'a Client>);
impl Drop for Instance<'_> {
    fn drop(&mut self) {
        unsafe {
            method!(*self.0,Delete,(Row)->MI_Result)(self.0);
        }
    }
}
impl Instance<'_> {
    fn field(&self, name: &str) -> Result<(MI_Type, MI_Value)> {
        let mut v = MI_Value::default();
        let (mut t, mut flags) = (0, 0);
        unsafe {
            check(method!(*self.0,GetElement,(ResultRow,Text,*mut MI_Value,*mut MI_Type,*mut u32,*mut u32)->MI_Result)(self.0,wide(name).as_ptr(),&mut v,&mut t,&mut flags,null_mut())).with_context(||format!("Read {name}"))?;
        }
        ensure!(flags & MI_FLAG_NULL == 0, "Missing {name}");
        Ok((t, v))
    }
    pub fn number(&self, name: &str) -> Result<u32> {
        let (t, v) = self.field(name)?;
        unsafe {
            Ok(match t {
                MI_UINT32 => v.uint32,
                MI_UINT16 => v.uint16.into(),
                MI_UINT8 => v.uint8.into(),
                MI_BOOLEAN => v.boolean.into(),
                _ => anyhow::bail!("Unexpected {name} type {t}"),
            })
        }
    }
    pub fn text(&self, name: &str) -> Result<String> {
        let (t, v) = self.field(name)?;
        ensure!(t == MI_STRING, "Expected text for {name}");
        unsafe {
            let p = v.string;
            ensure!(!p.is_null(), "Empty {name}");
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            Ok(String::from_utf16(std::slice::from_raw_parts(p, n))?)
        }
    }
    fn add(&self, name: &str, v: MI_Value, t: MI_Type, flags: u32) -> Result<()> {
        unsafe {
            check(
                method!(*self.0,AddElement,(Row,Text,*const MI_Value,MI_Type,u32)->MI_Result)(
                    self.0,
                    wide(name).as_ptr(),
                    &v,
                    t,
                    flags,
                ),
            )
        }
    }
}

impl Results {
    fn collect<'a>(&mut self, _client: &'a Client) -> Result<Vec<Instance<'a>>> {
        ensure!(!self.0.ft.is_null(), "MI operation unavailable");
        let mut rows = Vec::new();
        let mut more = 1;
        while more != 0 {
            let mut p = null();
            let mut rc = 0;
            unsafe {
                check(
                    method!(self.0,GetInstance,(Operation,*mut ResultRow,*mut u8,*mut MI_Result,*mut Text,*mut ResultRow)->MI_Result)(
                        &mut self.0,
                        &mut p,
                        &mut more,
                        &mut rc,
                        null_mut(),
                        null_mut(),
                    ),
                )?;
                check(rc)?;
                if !p.is_null() {
                    // A borrowed result expires at the next GetInstance.
                    let mut owned = null_mut();
                    check(method!(*p,Clone,(ResultRow,*mut Row)->MI_Result)(
                        p, &mut owned,
                    ))?;
                    rows.push(Instance(owned, PhantomData));
                }
            }
        }
        Ok(rows)
    }
}
impl Client {
    pub fn open() -> Result<Box<Self>> {
        let mut c = Box::new(Self {
            app: Default::default(),
            session: Default::default(),
        });
        unsafe {
            check(MI_Application_InitializeV1(
                0,
                w!("WinSwitch"),
                null_mut(),
                &mut c.app,
            ))?;
            check(
                method!(c.app,NewSession,(App,Text,Text,*mut MI_DestinationOptions,*mut MI_SessionCallbacks,*mut Row,Session)->MI_Result)(
                    &mut c.app,
                    null(),
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    c.session.get(),
                ),
            )?;
        }
        Ok(c)
    }
    fn options(&mut self, key: Text, t: MI_Type, value: MI_Value) -> Result<Settings> {
        let mut cfg = Settings(Default::default());
        unsafe {
            check(
                method!(self.app,NewOperationOptions,(App,u8,Options)->MI_Result)(
                    &mut self.app,
                    0,
                    &mut cfg.0,
                ),
            )?;
            check(
                method!(cfg.0,SetCustomOption,(Options,Text,MI_Type,*const MI_Value,u8,u32)->MI_Result)(
                    &mut cfg.0, key, t, &value, 1, 0,
                ),
            )?;
        }
        Ok(cfg)
    }
    pub fn query(&self, wql: &str) -> Result<Vec<Instance<'_>>> {
        self.run_query(wql, null_mut())
    }
    pub fn persistent_routes(&mut self) -> Result<Vec<Instance<'_>>> {
        let mut cfg = self.options(
            w!("PolicyStore"),
            MI_STRING,
            MI_Value {
                string: w!("PersistentStore").cast_mut(),
            },
        )?;
        self.run_query("SELECT InterfaceIndex FROM MSFT_NetRoute", &mut cfg.0)
    }
    fn run_query(&self, wql: &str, opts: Options) -> Result<Vec<Instance<'_>>> {
        let mut op = Results(Default::default());
        let query = wide(wql);
        unsafe {
            method!(*self.session.get(),QueryInstances,(Session,u32,Options,Text,Text,Text,Callbacks,Operation)->())(
                self.session.get(),
                0,
                opts,
                NS,
                w!("WQL"),
                query.as_ptr(),
                null_mut(),
                &mut op.0,
            );
        }
        op.collect(self).with_context(|| format!("Query {wql}"))
    }
    pub fn one(&self, wql: &str) -> Result<Instance<'_>> {
        let mut rows = self.query(wql)?;
        ensure!(
            rows.len() == 1,
            "Expected one result for {wql}, found {}",
            rows.len()
        );
        Ok(rows.remove(0))
    }
    pub fn stage_checksums(&mut self, id: &str) -> Result<()> {
        let mut opts = self.options(w!("NoRestart"), MI_BOOLEAN, MI_Value { boolean: 1 })?;
        let mut p = null_mut();
        let class = w!("MSFT_NetAdapterChecksumOffloadSettingData");
        unsafe {
            check(
                method!(self.app,NewInstance,(App,Text,*const MI_ClassDecl,*mut Row)->MI_Result)(
                    &mut self.app,
                    class,
                    null(),
                    &mut p,
                ),
            )?;
        }
        // Sparse update. No TCP, IPv6 or physical adapter properties.
        let row = Instance(p, PhantomData);
        row.add(
            "InstanceID",
            MI_Value {
                string: wide(id).as_mut_ptr(),
            },
            MI_STRING,
            MI_FLAG_KEY,
        )?;
        for name in ["IpIPv4Enabled", "UdpIPv4Enabled"] {
            row.add(name, MI_Value { uint32: 0 }, MI_UINT32, 0)?;
        }
        let mut op = Results(Default::default());
        unsafe {
            method!(*self.session.get(),ModifyInstance,(Session,u32,Options,Text,ResultRow,Callbacks,Operation)->())(
                self.session.get(),
                0,
                &mut opts.0,
                NS,
                row.0,
                null_mut(),
                &mut op.0,
            );
        }
        op.collect(self).context("Stage virtual checksums")?;
        Ok(())
    }
    pub fn restart_virtual(&mut self, id: &str, index: u32) -> Result<()> {
        let session = self.session.get();
        let row = self.one(&format!(
            "SELECT * FROM MSFT_NetAdapter WHERE DeviceID='{id}'"
        ))?;
        ensure!(
            row.number("HardwareInterface")? == 0
                && row.number("InterfaceIndex")? == index
                && row.text("InterfaceGuid")?.eq_ignore_ascii_case(id),
            "Adapter changed before rebind"
        );
        let mut op = Results(Default::default());
        unsafe {
            method!(*session,Invoke,(Session,u32,Options,Text,Text,Text,ResultRow,ResultRow,Callbacks,Operation)->())(
                session,
                0,
                null_mut(),
                NS,
                w!("MSFT_NetAdapter"),
                w!("Restart"),
                row.0,
                null(),
                null_mut(),
                &mut op.0,
            );
        }
        for r in op.collect(self).context("Restart virtual adapter")? {
            if let Ok(rc) = r.number("ReturnValue") {
                ensure!(rc == 0, "Restart failed ({rc})");
            }
        }
        Ok(())
    }
}
