//! What a malware analysis VM says its hardware is (`docs/lab-profile.md`).
//!
//! The host writes it as the fw_cfg file `opt/sharpnessvm/identity`, one `key=value` per line, and the firmware puts it
//! in the SMBIOS and ACPI tables. Without the file the machine says it is a SharpnessVM.
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE: &str = "opt/sharpnessvm/identity";
/// fw_cfg selector that takes the host's channel to the firmware away until the next reset.
pub const SEAL: u16 = 0xFFFF;

macro_rules! identity {
    ($($(#[$doc:meta])* $field:ident),* $(,)?) => {
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub struct Identity { $($(#[$doc])* pub $field: String,)* }

        impl Identity {
            /// Name and value of every field.
            pub fn fields(&self) -> Vec<(&'static str, &str)> {
                alloc::vec![$((stringify!($field), self.$field.as_str())),*]
            }

            fn field(&mut self, key: &str) -> Option<&mut String> {
                match key {
                    $(stringify!($field) => Some(&mut self.$field),)*
                    _ => None,
                }
            }
        }
    };
}

identity! {
    firmware_vendor,
    firmware_version,
    /// `MM/DD/YYYY`.
    firmware_date,
    maker,
    product,
    family,
    sku,
    serial,
    /// 32 hexadecimal digits, in the order of the SMBIOS table.
    uuid,
    board,
    board_version,
    board_serial,
    chassis_serial,
    memory_maker,
    memory_part,
    /// Up to 6, 8 and 4 characters: the ids in the header of every ACPI table.
    acpi_oem,
    acpi_table,
    acpi_creator,
}

impl Identity {
    pub fn check(&self) -> Result<(), &'static str> {
        for (name, value) in self.fields() {
            let limit = match name {
                "acpi_oem" => 6,
                "acpi_table" => 8,
                "acpi_creator" => 4,
                _ => 60,
            };
            // An empty string would shift the numbers of the ones after it in an SMBIOS structure.
            if value.is_empty() || value.len() > limit || !value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
                return Err(name);
            }
        }
        self.uuid_bytes().map(|_| ()).ok_or("uuid")
    }

    pub fn encode(&self) -> String {
        self.fields().iter().flat_map(|(k, v)| [k, "=", v, "\n"]).collect()
    }

    /// The error is the name of the field that is wrong or missing.
    pub fn decode(text: &str) -> Result<Self, &'static str> {
        let mut id = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            if let Some(field) = id.field(key) {
                *field = value.into();
            }
        }
        id.check().map(|_| id)
    }

    pub fn uuid_bytes(&self) -> Option<[u8; 16]> {
        let mut out = [0; 16];
        if self.uuid.len() != 32 || !self.uuid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&self.uuid[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(out)
    }
}

/// `s` as an id of exactly `N` bytes, padded with spaces.
pub fn padded<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [b' '; N];
    out.iter_mut().zip(s.bytes()).for_each(|(o, b)| *o = b);
    out
}

#[cfg(test)]
pub(crate) fn sample() -> Identity {
    let mut id = Identity::default();
    let names: Vec<_> = id.fields().iter().map(|f| f.0).collect();
    for name in names {
        *id.field(name).unwrap() = name[..name.len().min(4)].into();
    }
    id.uuid = "00112233445566778899aabbccddeeff".into();
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_and_comes_back() {
        let id = sample();
        assert_eq!(Identity::decode(&id.encode()), Ok(id.clone()));
        assert_eq!(id.uuid_bytes().unwrap()[..3], [0, 0x11, 0x22]);
        assert_eq!(Identity::decode("maker=x\n"), Err("firmware_vendor"));
        for (bad, name) in [("a\nb", "maker"), ("", "maker"), ("ñ", "maker"), ("TOOLONG", "acpi_oem"), ("xyz", "uuid")] {
            let mut id = sample();
            *id.field(name).unwrap() = bad.into();
            assert_eq!(id.check(), Err(name), "{bad:?}");
        }
        assert_eq!(&padded::<6>("AB"), b"AB    ");
    }
}
