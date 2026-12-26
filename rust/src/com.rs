//! Small, STA-only automation bindings. Each unknown owns one AddRef. Never move one across apartments.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::common::*;
use windows_sys::{
    Win32::System::{
        Com::*,
        Ole::{OleInitialize, OleUninitialize},
        Variant::VariantClear,
    },
    core::GUID,
};
pub type Ptr = *mut std::ffi::c_void;
pub const DISP: GUID = GUID::from_u128(0x0002040000000000c000000000000046);
pub const UNKNOWN: GUID = GUID::from_u128(0x0000000000000000c000000000000046);
pub const EMPTY: GUID = GUID::from_u128(0);
pub fn hr(n: i32) -> Result<()> {
    if n < 0 {
        bail!("COM 0x{:08X}", n)
    }
    Ok(())
}
pub struct Apartment;
impl Apartment {
    pub fn new() -> Result<Self> {
        hr(unsafe { OleInitialize(null()) })?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}
pub unsafe fn slot<T: Copy>(obj: Ptr, n: usize) -> T {
    let p = *(obj as *const *const Ptr);
    std::mem::transmute_copy(&*p.add(n))
}
pub struct Obj(pub Ptr);
impl Drop for Obj {
    fn drop(&mut self) {
        unsafe {
            slot::<unsafe extern "system" fn(Ptr) -> u32>(self.0, 2)(self.0);
        }
    }
}
#[repr(C)]
pub struct Var {
    pub tag: u16,
    pub pad: [u16; 3],
    pub val: usize,
    pub extra: usize,
}
impl Default for Var {
    fn default() -> Self {
        unsafe { zeroed() }
    }
}
impl Drop for Var {
    fn drop(&mut self) {
        unsafe {
            VariantClear((self as *mut Self).cast());
        }
    }
}
impl From<i32> for Var {
    fn from(x: i32) -> Self {
        Self::v(3, x as usize)
    }
}
impl From<bool> for Var {
    fn from(x: bool) -> Self {
        Self::v(11, if x { 65535 } else { 0 })
    }
}
impl From<u32> for Var {
    fn from(x: u32) -> Self {
        Self::v(19, x as usize)
    }
}
impl From<&str> for Var {
    fn from(x: &str) -> Self {
        Self::v(8, unsafe { SysAllocString(w(x).as_ptr()) } as usize)
    }
}
impl Var {
    fn v(tag: u16, val: usize) -> Self {
        Self {
            tag,
            pad: [0; 3],
            val,
            extra: 0,
        }
    }
    pub fn obj(mut self) -> Result<Obj> {
        ensure!(
            matches!(self.tag, 9 | 13) && self.val != 0,
            "Missing COM object"
        );
        let p = Obj(self.val as Ptr);
        self.tag = 0;
        Ok(p)
    }
    pub fn dispatch(o: &Obj) -> Self {
        unsafe {
            slot::<unsafe extern "system" fn(Ptr) -> u32>(o.0, 1)(o.0);
        };
        Self::v(9, o.0 as _)
    }
    pub fn int(&self) -> i32 {
        match self.tag {
            2 | 11 => self.val as i16 as i32,
            _ => self.val as i32,
        }
    }
    pub fn text(&self) -> String {
        if self.tag != 8 || self.val == 0 {
            return String::new();
        }
        unsafe {
            let p = self.val as *const u16;
            un(std::slice::from_raw_parts(p, SysStringLen(p) as usize))
        }
    }
}
impl Obj {
    pub fn query(&self, id: GUID) -> Result<Obj> {
        unsafe {
            let mut out = null_mut();
            hr(slot::<
                unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> i32,
            >(self.0, 0)(self.0, &id, &mut out))?;
            ensure!(!out.is_null());
            Ok(Obj(out))
        }
    }
    pub fn create(name: &str) -> Result<Obj> {
        unsafe {
            let mut id = EMPTY;
            hr(CLSIDFromProgID(w(name).as_ptr(), &mut id))?;
            let mut p = null_mut();
            hr(CoCreateInstance(
                &id,
                null_mut(),
                CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
                &DISP,
                &mut p,
            ))?;
            ensure!(!p.is_null());
            Ok(Self(p))
        }
    }
    pub fn invoke(&self, key: &str, mode: u16, args: &mut [Var]) -> Result<Var> {
        unsafe {
            let mut id = 0;
            let name = w(key);
            let get: unsafe extern "system" fn(
                Ptr,
                *const GUID,
                *const *const u16,
                u32,
                u32,
                *mut i32,
            ) -> i32 = slot(self.0, 5);
            hr(get(self.0, &EMPTY, &name.as_ptr(), 1, 127, &mut id))
                .with_context(|| format!("IDispatch {key}"))?;
            let mut put = -3;
            args.reverse();
            let dp = DISPPARAMS {
                rgvarg: if args.is_empty() {
                    null_mut()
                } else {
                    args.as_mut_ptr().cast()
                },
                rgdispidNamedArgs: if mode == 4 { &mut put } else { null_mut() },
                cArgs: args.len() as _,
                cNamedArgs: (mode == 4) as _,
            };
            let mut out = Var::default();
            let call: unsafe extern "system" fn(
                Ptr,
                i32,
                *const GUID,
                u32,
                u16,
                *const DISPPARAMS,
                *mut Var,
                Ptr,
                *mut u32,
            ) -> i32 = slot(self.0, 6);
            hr(call(
                self.0,
                id,
                &EMPTY,
                127,
                mode,
                &dp,
                &mut out,
                null_mut(),
                null_mut(),
            ))
            .with_context(|| format!("COM {key}"))?;
            Ok(out)
        }
    }
    pub fn get(&self, k: &str) -> Result<Var> {
        self.invoke(k, 2, &mut [])
    }
    pub fn obj(&self, k: &str) -> Result<Obj> {
        self.get(k)?.obj()
    }
    pub fn set(&self, k: &str, v: impl Into<Var>) -> Result<()> {
        self.invoke(k, 4, &mut [v.into()])?;
        Ok(())
    }
    pub fn call(&self, k: &str, a: &mut [Var]) -> Result<Var> {
        self.invoke(k, 1, a)
    }
    pub fn extended(&self, k: &str, v: impl Into<Var>) -> Result<()> {
        let key = Var::from(k);
        let mut val = v.into();
        unsafe {
            hr(slot::<
                unsafe extern "system" fn(Ptr, *const u16, *mut Var) -> i32,
            >(self.0, 3)(self.0, key.val as _, &mut val))
            .with_context(|| k.to_owned())
        }
    }
}
