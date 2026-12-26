//! Read-only WMI queries, only made when the user asks for the information.

use std::collections::HashMap;

use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::System::Variant::*;
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, PCWSTR};

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
const TIMEOUT_MS: i32 = 15_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Number(i64),
    Text(String),
    Texts(Vec<String>),
}

pub type Row = HashMap<&'static str, Value>;

/// Rows with the requested columns. A column without a value is missing from its row.
pub fn query(namespace: &str, class: &str, columns: &[&'static str]) -> Result<Vec<Row>, String> {
    let _com = ComApartment::new(COINIT_MULTITHREADED);
    // SAFETY: COM is initialized on this thread, and every argument outlives its call.
    unsafe { query_with_com(namespace, class, columns) }.map_err(|e| e.message())
}

unsafe fn query_with_com(namespace: &str, class: &str, columns: &[&'static str]) -> windows::core::Result<Vec<Row>> {
    let none = BSTR::new();
    // SAFETY: see the caller.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let services = locator.ConnectServer(&BSTR::from(namespace), &none, &none, &none, 0x80, &none, None)?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        let text = format!("SELECT {} FROM {class}", columns.join(", "));
        let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
        let found = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(text), flags, None)?;
        let mut rows = Vec::new();
        loop {
            let (mut object, mut count) = ([None], 0);
            found.Next(TIMEOUT_MS, &mut object, &mut count).ok()?;
            let [Some(object)] = object else { return Ok(rows) };
            let mut row = Row::new();
            for column in columns {
                let (name, mut value) = (BSTR::from(*column), VARIANT::default());
                object.Get(&name, 0, &mut value, None, None)?;
                if let Some(value) = read(&value) {
                    row.insert(column, value);
                }
            }
            rows.push(row);
        }
    }
}

/// # Safety
/// `value` must be a variant that was filled by WMI.
unsafe fn read(value: &VARIANT) -> Option<Value> {
    // SAFETY: `vt` tells which field of the union is valid.
    unsafe {
        let inner = &value.Anonymous.Anonymous;
        let data = &inner.Anonymous;
        Some(match inner.vt {
            VT_BOOL => Value::Bool(data.boolVal.as_bool()),
            VT_UI1 => Value::Number(data.bVal.into()),
            VT_I2 => Value::Number(data.iVal.into()),
            VT_I4 => Value::Number(data.lVal.into()),
            VT_BSTR => Value::Text(String::from_utf16_lossy(&data.bstrVal)),
            kind if kind.0 == VT_ARRAY.0 | VT_BSTR.0 => Value::Texts(texts(data.parray)?),
            _ => return None,
        })
    }
}

/// # Safety
/// `array` must be a valid array of strings with one dimension.
unsafe fn texts(array: *const SAFEARRAY) -> Option<Vec<String>> {
    // SAFETY: the bounds come from the array itself, and each element is copied into an owned BSTR.
    unsafe {
        let (first, last) = (SafeArrayGetLBound(array, 1).ok()?, SafeArrayGetUBound(array, 1).ok()?);
        (first..=last)
            .map(|index| {
                let mut text = BSTR::new();
                SafeArrayGetElement(array, &index, (&raw mut text).cast()).ok()?;
                Some(String::from_utf16_lossy(&text))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_texts_and_lists() {
        let rows =
            query(r"root\cimv2", "Win32_OperatingSystem", &["Caption", "BuildNumber", "Primary", "MUILanguages"])
                .unwrap();
        assert!(matches!(&rows[0]["Caption"], Value::Text(t) if t.contains("Windows")));
        assert_eq!(rows[0]["Primary"], Value::Bool(true));
        assert!(matches!(&rows[0]["MUILanguages"], Value::Texts(t) if !t.is_empty()));
        assert!(query(r"root\cimv2", "Win32_DoesNotExist", &["Caption"]).is_err());
    }
}
