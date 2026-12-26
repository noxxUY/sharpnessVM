//! Reading the registry.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW};
use windows::core::{HSTRING, PWSTR};

use crate::decode::value_text;
use crate::proto::{MAX_TEXT, clip};

/// More of either in a key is not read.
const MAX_ENTRIES: u32 = 20_000;
const MAX_VALUE: usize = 64 * 1024;

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened by `open` and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// `Ok(None)` if there is no such key.
    pub fn open(parent: HKEY, path: &str) -> Result<Option<Self>, String> {
        let mut key = HKEY::default();
        // SAFETY: the path and the place for the key outlive the call.
        match unsafe { RegOpenKeyExW(parent, &HSTRING::from(path), None, KEY_READ, &mut key) } {
            ERROR_SUCCESS => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            e => Err(format!("{path}: error {}", e.0)),
        }
    }

    pub fn sub(&self, path: &str) -> Result<Option<Self>, String> {
        Self::open(self.0, path)
    }

    pub fn keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..MAX_ENTRIES {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `len` is the size of the buffer, in characters.
            if unsafe { RegEnumKeyExW(self.0, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }

    /// Names and values, as text.
    pub fn values(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut data = vec![0u8; MAX_VALUE];
        let mut name = vec![0u16; 16_384];
        for i in 0..MAX_ENTRIES {
            let (mut name_len, mut len, mut kind) = (name.len() as u32, data.len() as u32, 0u32);
            // SAFETY: both lengths are those of their buffers.
            let r = unsafe {
                RegEnumValueW(self.0, i, Some(PWSTR(name.as_mut_ptr())), &mut name_len, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut len))
            };
            let value = match r {
                ERROR_SUCCESS => value_text(REG_VALUE_TYPE(kind).0, len as usize, &data[..len as usize]),
                // Too big: it exists, and its size is what can be told.
                windows::Win32::Foundation::ERROR_MORE_DATA => format!("({len} bytes)"),
                _ => break,
            };
            let name_len = (name_len as usize).min(name.len());
            out.push((clip(String::from_utf16_lossy(&name[..name_len]), MAX_TEXT), clip(value, MAX_TEXT)));
        }
        out
    }
}

/// The value now, given the name of its key as the events tell it. `None` if it is not there any more.
pub fn current(key: &str, name: &str) -> Option<String> {
    let (root, path) = key.split_once('\\')?;
    let root = match root {
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKU" => HKEY_USERS,
        _ => return None,
    };
    let values = Key::open(root, path).ok()??.values();
    values.into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
}
