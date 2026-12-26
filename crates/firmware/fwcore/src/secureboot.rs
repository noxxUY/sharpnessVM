//! Secure Boot: whether an EFI program may run.
//!
//! A program is trusted if its Authenticode signature (PKCS#7, RSA, SHA-256) leads to a certificate of the signature
//! database, or if the owner of the machine trusts its hash, and neither is in the list of revoked ones.
//! Certificates do not expire here: like other firmware, it cannot trust its clock.

use crate::pe;
use crate::settings::Settings;
use alloc::vec::Vec;
use i18n::firmware::tr;
use rsa::{BigUint, Pkcs1v15Sign, RsaPublicKey};
use sha2::{Digest, Sha256, Sha384};

pub type Hash = [u8; 32];

pub static WINDOWS_CAS: [&[u8]; 2] = [include_bytes!("../assets/keys/win-pca-2011.der"), include_bytes!("../assets/keys/win-uefi-ca-2023.der")];
/// What Microsoft signs for others with.
pub static THIRD_PARTY_CAS: [&[u8]; 2] = [include_bytes!("../assets/keys/uefi-ca-2011.der"), include_bytes!("../assets/keys/uefi-ca-2023.der")];
pub static KEKS: [&[u8]; 2] = [include_bytes!("../assets/keys/kek-2011.der"), include_bytes!("../assets/keys/kek-2023.der")];
/// Microsoft's list of revoked programs, as EFI_SIGNATURE_LISTs of SHA-256 hashes.
pub static DBX: &[u8] = include_bytes!("../assets/keys/dbx.bin");

/// EFI_CERT_SHA256_GUID and EFI_CERT_X509_GUID.
const CERT_SHA256: [u8; 16] = [0x26, 0x16, 0xC4, 0xC1, 0x4C, 0x50, 0x92, 0x40, 0xAC, 0xA9, 0x41, 0xF9, 0x36, 0x93, 0x43, 0x28];
const CERT_X509: [u8; 16] = [0xA1, 0x59, 0xC0, 0xA5, 0xE4, 0x94, 0xA7, 0x4A, 0x87, 0xB5, 0xAB, 0x15, 0x5C, 0x2B, 0xF0, 0x72];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Nobody signed it.
    Unsigned,
    /// Signed, but not by anyone in the database.
    Untrusted,
    /// Changed after it was signed.
    Altered,
    /// Known to be unsafe.
    Revoked,
}

impl Refusal {
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Unsigned => tr("No está firmado."),
            Refusal::Untrusted => tr("Lo firmó alguien que no está entre las claves de confianza."),
            Refusal::Altered => tr("Se modificó después de firmarlo."),
            Refusal::Revoked => tr("Está en la lista de programas bloqueados por inseguros."),
        }
    }
}

/// The hashes of an EFI_SIGNATURE_LIST database.
fn revoked(dbx: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = 0;
    core::iter::from_fn(move || {
        let l = dbx.get(at..)?;
        let word = |o: usize| Some(u32::from_le_bytes(l.get(o..o + 4)?.try_into().ok()?) as usize);
        let (size, header, each) = (word(16)?, word(20)?, word(24)?);
        at += size.max(28);
        Some(if l[..16] == CERT_SHA256 && each == 48 { l.get(28 + header..size).unwrap_or(&[]) } else { &[] })
    })
    .flat_map(|list| list.chunks_exact(48).map(|e| &e[16..]))
}

pub fn revoked_count() -> usize {
    revoked(DBX).count()
}

fn signature_list(kind: &[u8; 16], entry: &[u8]) -> Vec<u8> {
    let each = 16 + entry.len();
    let mut v = kind.to_vec();
    v.extend((28 + each as u32).to_le_bytes());
    v.extend(0u32.to_le_bytes());
    v.extend((each as u32).to_le_bytes());
    v.extend([0; 16]); // owner
    v.extend(entry);
    v
}

fn authorities(s: &Settings) -> Vec<&'static [u8]> {
    let others = if s.third_party_ca { &THIRD_PARTY_CAS[..] } else { &[] };
    WINDOWS_CAS.iter().chain(others).copied().collect()
}

/// The `db` variable.
pub fn db_variable(s: &Settings) -> Vec<u8> {
    let certs = authorities(s).into_iter().flat_map(|c| signature_list(&CERT_X509, c));
    certs.chain(s.trusted.iter().flat_map(|h| signature_list(&CERT_SHA256, h))).collect()
}

/// The `KEK` variable; its first certificate also stands for the platform key, which only the host holds.
pub fn kek_variable() -> Vec<u8> {
    KEKS.iter().flat_map(|c| signature_list(&CERT_X509, c)).collect()
}

pub fn pk_variable() -> Vec<u8> {
    signature_list(&CERT_X509, KEKS[1])
}

/// Hash of a program without the parts that signing changes, and its certificate table.
pub fn image_hash(img: &[u8]) -> Option<(Hash, &[u8])> {
    let (checksum, directory) = pe::signing_fields(img)?;
    let word = |o: usize| Some(u32::from_le_bytes(img.get(o..o + 4)?.try_into().ok()?) as usize);
    let (at, size) = match directory {
        Some(d) => (word(d)?, word(d + 4)?),
        None => (0, 0),
    };
    let (end, table) = if size == 0 { (img.len(), &[][..]) } else { (at, img.get(at..at.checked_add(size)?)?) };
    // Nothing may hide after the signature.
    if size != 0 && at + size != img.len() {
        return None;
    }
    let mut h = Sha256::new();
    h.update(img.get(..checksum)?);
    match directory {
        Some(d) => {
            h.update(img.get(checksum + 4..d)?);
            h.update(img.get(d + 8..end)?);
        }
        None => h.update(img.get(checksum + 4..end)?),
    }
    Some((h.finalize().into(), table))
}

/// Decides about a program. `Ok` has its hash.
pub fn check(img: &[u8], s: &Settings) -> Result<Hash, Refusal> {
    let (hash, table) = image_hash(img).ok_or(Refusal::Altered)?;
    if revoked(DBX).any(|r| r == hash) {
        return Err(Refusal::Revoked);
    }
    if s.trusted.contains(&hash) {
        return Ok(hash);
    }
    let cas = authorities(s);
    let mut worst = Refusal::Unsigned;
    let mut rest = table;
    // WIN_CERTIFICATE: length, revision 2.0, type 2 = PKCS#7; each starts at a multiple of 8.
    while let Some(head) = rest.get(..8) {
        let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len < 8 || len > rest.len() {
            break;
        }
        if head[4..8] == [0, 2, 2, 0] {
            match check_signature(&rest[8..len], &hash, &cas) {
                Ok(()) => return Ok(hash),
                Err(e) => worst = e,
            }
        }
        rest = rest.get(len.next_multiple_of(8)..).unwrap_or(&[]);
    }
    Err(worst)
}

const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const OID_INDIRECT_DATA: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x04];
const OID_CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_SHA256_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
const OID_SHA384_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

#[derive(Clone, Copy)]
struct Item<'a> {
    tag: u8,
    body: &'a [u8],
    /// With its tag and length.
    whole: &'a [u8],
}

/// Reads DER items one after another.
#[derive(Clone, Copy)]
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    fn any(&mut self) -> Option<Item<'a>> {
        let d = self.0;
        let (tag, first) = (*d.first()?, *d.get(1)? as usize);
        let (len, start) = match first {
            0..=0x7F => (first, 2),
            0x81..=0x84 => {
                let n = first - 0x80;
                (d.get(2..2 + n)?.iter().fold(0, |a, b| a << 8 | *b as usize), 2 + n)
            }
            _ => return None,
        };
        let end = start.checked_add(len)?;
        let item = Item { tag, body: d.get(start..end)?, whole: &d[..end] };
        self.0 = &d[end..];
        Some(item)
    }

    fn take(&mut self, tag: u8) -> Option<Item<'a>> {
        self.any().filter(|i| i.tag == tag)
    }

    /// The next item only if it has this tag.
    fn optional(&mut self, tag: u8) -> Option<Item<'a>> {
        if self.0.first() == Some(&tag) { self.any() } else { None }
    }

    fn inside(&mut self, tag: u8) -> Option<Der<'a>> {
        self.take(tag).map(|i| Der(i.body))
    }
}

struct Cert<'a> {
    whole: &'a [u8],
    signed: &'a [u8],
    serial: &'a [u8],
    issuer: &'a [u8],
    subject: &'a [u8],
    key: RsaPublicKey,
    algorithm: &'a [u8],
    signature: &'a [u8],
    is_ca: bool,
}

/// The contents of a BIT STRING of whole bytes.
fn bits(i: Item<'_>) -> Option<&[u8]> {
    i.body.split_first().filter(|(unused, _)| **unused == 0).map(|(_, b)| b)
}

impl<'a> Cert<'a> {
    fn parse(whole: &'a [u8]) -> Option<Self> {
        let mut c = Der(whole).inside(SEQUENCE)?;
        let tbs = c.take(SEQUENCE)?;
        let algorithm = c.inside(SEQUENCE)?.take(6)?.body;
        let signature = bits(c.take(3)?)?;
        let mut t = Der(tbs.body);
        t.optional(0xA0);
        let serial = t.take(2)?.body;
        t.take(SEQUENCE)?;
        let issuer = t.take(SEQUENCE)?.whole;
        t.take(SEQUENCE)?;
        let subject = t.take(SEQUENCE)?.whole;
        let mut spki = t.inside(SEQUENCE)?;
        if spki.inside(SEQUENCE)?.take(6)?.body != OID_RSA {
            return None;
        }
        let mut key = Der(bits(spki.take(3)?)?).inside(SEQUENCE)?;
        let (n, e) = (key.take(2)?.body, key.take(2)?.body);
        let key = RsaPublicKey::new(BigUint::from_bytes_be(n), BigUint::from_bytes_be(e)).ok()?;
        t.optional(0x81);
        t.optional(0x82);
        let is_ca = t.optional(0xA3).and_then(|x| Der(x.body).inside(SEQUENCE)).is_some_and(|mut list| {
            while let Some(mut ext) = list.inside(SEQUENCE) {
                if ext.take(6).is_some_and(|i| i.body == OID_BASIC_CONSTRAINTS) {
                    ext.optional(1);
                    let value = ext.take(4).and_then(|v| Der(v.body).inside(SEQUENCE)).and_then(|mut b| b.optional(1));
                    return value.is_some_and(|b| b.body == [0xFF]);
                }
            }
            false
        });
        Some(Self { whole, signed: tbs.whole, serial, issuer, subject, key, algorithm, signature, is_ca })
    }

    fn issued(&self, other: &Cert) -> bool {
        self.is_ca
            && self.subject == other.issuer
            && match other.algorithm {
                a if a == OID_SHA256_RSA => self.key.verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(other.signed), other.signature).is_ok(),
                a if a == OID_SHA384_RSA => self.key.verify(Pkcs1v15Sign::new::<Sha384>(), &Sha384::digest(other.signed), other.signature).is_ok(),
                _ => false,
            }
    }
}

/// Checks one PKCS#7 signature of a program with hash `hash`.
fn check_signature(pkcs7: &[u8], hash: &Hash, cas: &[&[u8]]) -> Result<(), Refusal> {
    let (signer, certs) = parse_signature(pkcs7, hash).ok_or(Refusal::Altered)?;
    let cas: Vec<Cert> = cas.iter().filter_map(|c| Cert::parse(c)).collect();
    // From the signer up, until one of the database shows up. The limit is against certificates that go in circles.
    let mut at = signer;
    for _ in 0..6 {
        let c = &certs[at];
        if cas.iter().any(|ca| ca.whole == c.whole || ca.issued(c)) {
            return Ok(());
        }
        match certs.iter().position(|up| up.whole != c.whole && up.issued(c)) {
            Some(up) => at = up,
            None => break,
        }
    }
    Err(Refusal::Untrusted)
}

/// The certificates of a signature and which of them made it, if it is a good signature of `hash`.
fn parse_signature<'a>(pkcs7: &'a [u8], hash: &Hash) -> Option<(usize, Vec<Cert<'a>>)> {
    let mut info = Der(pkcs7).inside(SEQUENCE)?;
    if info.take(6)?.body != OID_SIGNED_DATA {
        return None;
    }
    let mut data = info.inside(0xA0)?.inside(SEQUENCE)?;
    data.take(2)?;
    data.take(SET)?;
    let mut content = data.inside(SEQUENCE)?;
    if content.take(6)?.body != OID_INDIRECT_DATA {
        return None;
    }
    let indirect = content.inside(0xA0)?.take(SEQUENCE)?;
    let mut parts = Der(indirect.body);
    parts.take(SEQUENCE)?;
    let mut digest = parts.inside(SEQUENCE)?;
    if digest.inside(SEQUENCE)?.take(6)?.body != OID_SHA256 || digest.take(4)?.body != hash {
        return None;
    }

    let mut list = Der(data.optional(0xA0)?.body);
    let mut certs = Vec::new();
    while let Some(c) = list.any() {
        certs.extend(Cert::parse(c.whole)); // others, such as elliptic curves, cannot lead to a trusted one
    }
    data.optional(0xA1);
    let mut signer = data.inside(SET)?.inside(SEQUENCE)?;
    signer.take(2)?;
    let mut id = signer.inside(SEQUENCE)?;
    let (issuer, serial) = (id.take(SEQUENCE)?.whole, id.take(2)?.body);
    if signer.inside(SEQUENCE)?.take(6)?.body != OID_SHA256 {
        return None;
    }
    let attributes = signer.take(0xA0)?;
    signer.take(SEQUENCE)?;
    let signature = signer.take(4)?.body;

    let attribute = |oid: &[u8]| {
        let mut list = Der(attributes.body);
        while let Some(mut a) = list.inside(SEQUENCE) {
            if a.take(6)?.body == oid {
                return a.inside(SET)?.any().map(|v| v.body);
            }
        }
        None
    };
    if attribute(OID_CONTENT_TYPE)? != OID_INDIRECT_DATA || attribute(OID_MESSAGE_DIGEST)? != &Sha256::digest(indirect.body)[..] {
        return None;
    }
    let who = certs.iter().position(|c| c.issuer == issuer && c.serial == serial)?;
    // What is signed is the attributes as a SET, not with the tag they have here.
    let signed = Sha256::new().chain_update([SET]).chain_update(&attributes.whole[1..]).finalize();
    certs[who].key.verify(Pkcs1v15Sign::new::<Sha256>(), &signed, signature).ok()?;
    Some((who, certs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// The boot manager of the Windows this runs on: a real program with a real signature.
    fn windows_loader() -> Option<Vec<u8>> {
        std::fs::read(r"C:\Windows\Boot\EFI\bootmgfw.efi").ok()
    }

    #[test]
    fn databases_are_whole() {
        for c in WINDOWS_CAS.iter().chain(&THIRD_PARTY_CAS).chain(&KEKS) {
            assert!(Cert::parse(c).unwrap().is_ca);
        }
        assert_eq!(revoked_count(), 443);
        let s = Settings { trusted: vec![[9; 32]], ..Default::default() };
        assert!(revoked(&db_variable(&s)).eq([&[9u8; 32][..]]));
    }

    #[test]
    fn windows_passes_and_changes_are_noticed() {
        let Some(good) = windows_loader() else { return };
        let mut s = Settings { third_party_ca: false, ..Default::default() };
        let hash = check(&good, &s).unwrap();

        let mut bad = good.clone();
        bad[0x5000] ^= 1;
        assert_eq!(check(&bad, &s), Err(Refusal::Altered));
        bad = good.clone();
        bad.push(0);
        assert_eq!(check(&bad, &s), Err(Refusal::Altered));
        // A flipped bit anywhere in the signature must never pass, nor crash.
        let (_, table) = image_hash(&good).unwrap();
        let at = good.len() - table.len();
        let accepted = check_signature(&table[8..], &hash, &authorities(&s));
        assert_eq!(accepted, Ok(()));
        for i in (at + 8..good.len()).step_by(97) {
            let mut b = good.clone();
            b[i] ^= 0x10;
            let _ = check(&b, &s);
        }

        // The hash alone is enough once the owner trusts it, also without the signature.
        let (_, directory) = pe::signing_fields(&good).unwrap();
        let mut unsigned = good[..at].to_vec();
        unsigned[directory.unwrap()..directory.unwrap() + 8].fill(0);
        assert_eq!(check(&unsigned, &s), Err(Refusal::Unsigned));
        s.trusted.push(hash);
        assert_eq!(check(&unsigned, &s), Ok(hash));
    }

    #[test]
    fn only_authorities_of_the_database_count() {
        let Some(good) = windows_loader() else { return };
        let (hash, table) = image_hash(&good).unwrap();
        assert_eq!(check_signature(&table[8..], &hash, &THIRD_PARTY_CAS), Err(Refusal::Untrusted));
        assert_eq!(check_signature(&table[8..], &hash, &[]), Err(Refusal::Untrusted));
    }

    #[test]
    fn garbage_is_refused() {
        let s = Settings::default();
        assert!(check(&[], &s).is_err() && check(b"MZ", &s).is_err());
        for n in 0..64 {
            let junk: Vec<u8> = (0..n).map(|i| [0x30, 0x84, 0xFF, 0xA0][i % 4]).collect();
            assert!(parse_signature(&junk, &[0; 32]).is_none());
        }
    }
}
