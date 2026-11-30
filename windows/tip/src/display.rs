//! Composition display attributes as TSF system-native attributes (docs/spec/windows-tip.md §3.10, §4.4; WIN-W8 §1.5):
//! 1. `DISPLAY_ATTR_COMPOSING` (`IDS.display_attr`): dashed underline (`TF_LS_DASH`, `TF_ATTR_INPUT`) on the whole composition.
//! 2. `DISPLAY_ATTR_ACTIVE` (`IDS.display_attr_active`): solid underline + system selection highlight (`TF_LS_SOLID`,
//!    `TF_ATTR_TARGET_CONVERTED`, `COLOR_HIGHLIGHT` / `COLOR_HIGHLIGHTTEXT`) on the active word/span or open English run.
use crate::guard;
use crate::guids::{DISPLAY_ATTR_ACTIVE, DISPLAY_ATTR_COMPOSING};
use std::cell::Cell;
use windows::core::BSTR;
use windows::Win32::Foundation::{SysAllocStringLen, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE};
use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, SYS_COLOR_INDEX};
use windows::Win32::UI::TextServices::{
    IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl, ITfDisplayAttributeInfo, ITfDisplayAttributeInfo_Impl, TF_ATTR_INPUT, TF_ATTR_TARGET_CONVERTED, TF_CT_NONE, TF_CT_SYSCOLOR,
    TF_DA_COLOR, TF_DA_COLOR_0, TF_DISPLAYATTRIBUTE, TF_LS_DASH, TF_LS_SOLID,
};
use windows_core::{implement, Error, Result, GUID};

const ATTR_COUNT: u32 = 2;

fn none_color() -> TF_DA_COLOR {
    TF_DA_COLOR { r#type: TF_CT_NONE, ..Default::default() }
}

fn sys_color(index: SYS_COLOR_INDEX) -> TF_DA_COLOR {
    TF_DA_COLOR { r#type: TF_CT_SYSCOLOR, Anonymous: TF_DA_COLOR_0 { nIndex: index.0 } }
}

fn alloc_bstr_str(s: &str) -> Result<BSTR> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.is_empty() {
        return Ok(BSTR::new());
    }
    if u32::try_from(units.len()).is_err() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    // SAFETY: `units` is a valid non-empty UTF-16 slice whose length fits in `u32`.
    let b = unsafe { SysAllocStringLen(Some(&units)) };
    if b.is_empty() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    Ok(b)
}

fn composing_attribute() -> TF_DISPLAYATTRIBUTE {
    TF_DISPLAYATTRIBUTE { crText: none_color(), crBk: none_color(), lsStyle: TF_LS_DASH, fBoldLine: false.into(), crLine: none_color(), bAttr: TF_ATTR_INPUT }
}

fn active_attribute() -> TF_DISPLAYATTRIBUTE {
    TF_DISPLAYATTRIBUTE {
        crText: sys_color(COLOR_HIGHLIGHTTEXT),
        crBk: sys_color(COLOR_HIGHLIGHT),
        lsStyle: TF_LS_SOLID,
        fBoldLine: false.into(),
        crLine: none_color(),
        bAttr: TF_ATTR_TARGET_CONVERTED,
    }
}

#[implement(ITfDisplayAttributeInfo)]
pub struct DisplayInfo {
    active: bool,
}

impl DisplayInfo {
    pub fn composing() -> Self {
        Self { active: false }
    }

    pub fn active() -> Self {
        Self { active: true }
    }
}

impl ITfDisplayAttributeInfo_Impl for DisplayInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        guard::com(|| Ok(if self.active { DISPLAY_ATTR_ACTIVE } else { DISPLAY_ATTR_COMPOSING }))
    }
    fn GetDescription(&self) -> Result<BSTR> {
        guard::com(|| alloc_bstr_str(if self.active { "shanjie active span" } else { "shanjie composition" }))
    }
    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        guard::com(|| {
            if pda.is_null() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            // SAFETY: checked non-null; the caller passes room for one structure.
            unsafe { *pda = if self.active { active_attribute() } else { composing_attribute() } };
            Ok(())
        })
    }
    fn SetAttributeInfo(&self, _pda: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        guard::com(|| Err(Error::from_hresult(E_NOTIMPL)))
    }
    fn Reset(&self) -> Result<()> {
        guard::com(|| Ok(()))
    }
}

/// Enumerates the two attributes (`DISPLAY_ATTR_COMPOSING`, `DISPLAY_ATTR_ACTIVE`).
#[implement(IEnumTfDisplayAttributeInfo)]
pub struct DisplayEnum {
    pos: Cell<u32>,
}

impl DisplayEnum {
    pub fn new() -> Self {
        Self { pos: Cell::new(0) }
    }
}

impl IEnumTfDisplayAttributeInfo_Impl for DisplayEnum_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        guard::com(|| {
            let e = DisplayEnum { pos: Cell::new(self.pos.get()) };
            Ok(e.into())
        })
    }
    fn Next(&self, ulcount: u32, rginfo: *mut Option<ITfDisplayAttributeInfo>, pcfetched: *mut u32) -> Result<()> {
        guard::com(|| {
            if ulcount == 0 {
                if !pcfetched.is_null() {
                    // SAFETY: checked non-null.
                    unsafe { *pcfetched = 0 };
                }
                return Ok(());
            }
            if rginfo.is_null() {
                if !pcfetched.is_null() {
                    // SAFETY: checked non-null.
                    unsafe { *pcfetched = 0 };
                }
                return Err(Error::from_hresult(E_POINTER));
            }
            let mut pos = self.pos.get();
            let mut fetched = 0u32;
            while fetched < ulcount && pos < ATTR_COUNT {
                let item: ITfDisplayAttributeInfo = if pos == 0 { DisplayInfo::composing().into() } else { DisplayInfo::active().into() };
                // SAFETY: caller passed room for at least `ulcount` slots (`fetched < ulcount` and `< ATTR_COUNT == 2`);
                // we write element-by-element without ever constructing a slice of length `ulcount`.
                unsafe { rginfo.add(fetched as usize).write(Some(item)) };
                pos += 1;
                fetched += 1;
            }
            self.pos.set(pos);
            if !pcfetched.is_null() {
                // SAFETY: checked non-null.
                unsafe { *pcfetched = fetched };
            }
            // The enumerator protocol answers S_FALSE when fewer than asked came back; `Result` has no other way to say a success code.
            if fetched == ulcount {
                Ok(())
            } else {
                Err(Error::from_hresult(S_FALSE))
            }
        })
    }
    fn Reset(&self) -> Result<()> {
        guard::com(|| {
            self.pos.set(0);
            Ok(())
        })
    }
    fn Skip(&self, ulcount: u32) -> Result<()> {
        guard::com(|| {
            let p = self.pos.get().saturating_add(ulcount);
            self.pos.set(p.min(ATTR_COUNT));
            if p <= ATTR_COUNT {
                Ok(())
            } else {
                Err(Error::from_hresult(S_FALSE))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::S_OK;
    use windows_core::Interface;

    /// W8-03 / §3.1: `DisplayEnum::Next` validates null pointers, writes at most 2 items even for `ulcount = u32::MAX`,
    /// and returns both `DISPLAY_ATTR_COMPOSING` and `DISPLAY_ATTR_ACTIVE` with their documented styles.
    #[test]
    fn display_enum_next_null_and_bounds_safe() {
        let e: IEnumTfDisplayAttributeInfo = DisplayEnum::new().into();
        // SAFETY: exercising raw COM vtable with null/extreme arguments against our own COM object.
        unsafe {
            let vtbl = Interface::vtable(&e);
            let raw = Interface::as_raw(&e);

            assert_eq!((vtbl.Next)(raw, u32::MAX, std::ptr::null_mut(), std::ptr::null_mut()), E_POINTER);

            let mut fetched = 99u32;
            assert_eq!((vtbl.Next)(raw, 1, std::ptr::null_mut(), &mut fetched), E_POINTER);
            assert_eq!(fetched, 0);

            assert_eq!((vtbl.Next)(raw, 0, std::ptr::null_mut(), &mut fetched), S_OK);
            assert_eq!(fetched, 0);

            // Request u32::MAX into a 2-slot buffer: MUST write at most 2 items and return S_FALSE.
            let mut buf: [Option<ITfDisplayAttributeInfo>; 2] = [None, None];
            let hr = (vtbl.Next)(raw, u32::MAX, buf.as_mut_ptr().cast(), &mut fetched);
            assert_eq!(hr, S_FALSE);
            assert_eq!(fetched, 2);

            let info0 = buf[0].as_ref().expect("composing attribute");
            let info1 = buf[1].as_ref().expect("active attribute");
            assert_eq!(info0.GetGUID().unwrap(), DISPLAY_ATTR_COMPOSING);
            assert_eq!(info1.GetGUID().unwrap(), DISPLAY_ATTR_ACTIVE);

            let mut da0 = TF_DISPLAYATTRIBUTE::default();
            let mut da1 = TF_DISPLAYATTRIBUTE::default();
            info0.GetAttributeInfo(&mut da0).unwrap();
            info1.GetAttributeInfo(&mut da1).unwrap();
            assert_eq!(da0.lsStyle, TF_LS_DASH);
            assert_eq!(da0.bAttr, TF_ATTR_INPUT);
            assert_eq!(da1.lsStyle, TF_LS_SOLID);
            assert_eq!(da1.bAttr, TF_ATTR_TARGET_CONVERTED);
            assert_eq!(da1.crBk.r#type, TF_CT_SYSCOLOR);
            assert_eq!(da1.crText.r#type, TF_CT_SYSCOLOR);
            assert_eq!(info0.GetAttributeInfo(std::ptr::null_mut()).unwrap_err().code(), E_INVALIDARG);

            // After reaching end, Next returns S_FALSE with fetched == 0.
            let mut buf2: [Option<ITfDisplayAttributeInfo>; 1] = [None];
            let hr2 = (vtbl.Next)(raw, 1, buf2.as_mut_ptr().cast(), &mut fetched);
            assert_eq!(hr2, S_FALSE);
            assert_eq!(fetched, 0);
            assert!(buf2[0].is_none());
        }
    }
}
