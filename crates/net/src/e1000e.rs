//! Intel 82574L Gigabit Ethernet controller (`8086:10D3`), the NIC Windows (`e1i`) and Linux (`e1000e`)
//! drive without extra drivers.
//!
//! [`Core`] is the whole device model: registers, NVM, PHY, descriptor rings and interrupt causes.
//! vCPU threads only touch registers; descriptor rings are worked by the thread that owns the backend
//! (see [`crate::attach_e1000e`]), a bounded batch per lock hold. A register write that gives that thread
//! something to do makes [`Core::write`] return true.
//!
//! Interrupts are MSI-X (5 vectors, `IVAR`/`EITR`) or MSI (`ITR`). INTx is not wired on this machine.
//! Everything the guest supplies (ring addresses, indexes, lengths, offload offsets) is untrusted.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use devices::bus::{from_u64, to_u64};
use devices::irq::InterruptSink;
use devices::mem::{GuestMemoryAccess, GuestMemoryExt};
use devices::pci::{BarSpec, PciFunction, PciIds};
use mio::Waker;

use crate::frames::{self, PROTO_TCP, PROTO_UDP};

const BAR_REGS: u8 = 0;
const BAR_FLASH: u8 = 1;
const BAR_MSIX: u8 = 3;
const REGS_SIZE: u64 = 0x2_0000;
const MSIX_SIZE: u64 = 0x4000;
const MSIX_PBA: u64 = 0x2000;
const VECTORS: usize = 5;

// ---- registers (byte offsets in BAR0)
const CTRL: u32 = 0x0000;
const CTRL_DUP: u32 = 0x0004;
const STATUS: u32 = 0x0008;
const EECD: u32 = 0x0010;
const EERD: u32 = 0x0014;
const CTRL_EXT: u32 = 0x0018;
const MDIC: u32 = 0x0020;
const VET: u32 = 0x0038;
const ICR: u32 = 0x00C0;
const ITR: u32 = 0x00C4;
const ICS: u32 = 0x00C8;
const IMS: u32 = 0x00D0;
const IMC: u32 = 0x00D8;
const EIAC: u32 = 0x00DC;
const IAM: u32 = 0x00E0;
const IVAR: u32 = 0x00E4;
const EITR: u32 = 0x00E8;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const TIPG: u32 = 0x0410;
const LEDCTL: u32 = 0x0E00;
const EXTCNF_CTRL: u32 = 0x0F00;
const PBA: u32 = 0x1000;
const PBS: u32 = 0x1008;
const EEMNGCTL: u32 = 0x1010;
const EEWR: u32 = 0x102C;
const PSRCTL: u32 = 0x2170;
const RDBAL: u32 = 0x2800;
const RDT: u32 = 0x2818;
const RXDCTL: u32 = 0x2828;
const TDBAL: u32 = 0x3800;
const TDT: u32 = 0x3818;
const TARC0: u32 = 0x3840;
const TARC1: u32 = 0x3940;
const QUEUE_STRIDE: u32 = 0x100;
const STATS: u32 = 0x4000;
const STATS_END: u32 = 0x4128;
const RNBC: u32 = 0x40A0;
const GPRC: u32 = 0x4074;
const BPRC: u32 = 0x4078;
const MPRC: u32 = 0x407C;
const GPTC: u32 = 0x4080;
const GORCL: u32 = 0x4088;
const GOTCL: u32 = 0x4090;
const TORL: u32 = 0x40C0;
const TOTL: u32 = 0x40C8;
const TPR: u32 = 0x40D0;
const TPT: u32 = 0x40D4;
const TSCTC: u32 = 0x40F8;
const RXCSUM: u32 = 0x5000;
const RFCTL: u32 = 0x5008;
const MTA: u32 = 0x5200;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;
const VFTA: u32 = 0x5600;
const MANC: u32 = 0x5820;
const FACTPS: u32 = 0x5B30;
const SWSM: u32 = 0x5B50;
const SYSTIML: u32 = 0xB600;
const SYSTIMH: u32 = 0xB604;
const TIMINCA: u32 = 0xB608;

const CTRL_FD: u32 = 1;
const CTRL_GIO_MASTER_DISABLE: u32 = 1 << 2;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_SPD_1000: u32 = 2 << 8;
const CTRL_RST: u32 = 1 << 26;
const CTRL_PHY_RST: u32 = 1 << 31;
const STATUS_FD: u32 = 1;
const STATUS_LU: u32 = 1 << 1;
const STATUS_SPEED_1000: u32 = 2 << 6;
const STATUS_ASDV_1000: u32 = 2 << 8;
const STATUS_PHYRA: u32 = 1 << 10;
const STATUS_GIO_MASTER_ENABLE: u32 = 1 << 19;
const EECD_REQ: u32 = 1 << 6;
const EECD_GNT: u32 = 1 << 7;
const EECD_PRES: u32 = 1 << 8;
const EECD_AUTO_RD: u32 = 1 << 9;
const EECD_SIZE_EX: u32 = 0xF << 11;
const EERW_START: u32 = 1;
const EERW_DONE: u32 = 2;
const CTRL_EXT_ASDCHK: u32 = 1 << 12;
const CTRL_EXT_EE_RST: u32 = 1 << 13;
const CTRL_EXT_IAME: u32 = 1 << 27;
const CTRL_EXT_PBA_CLR: u32 = 1 << 31;
const MDIC_OP_WRITE: u32 = 1 << 26;
const MDIC_OP_READ: u32 = 2 << 26;
const MDIC_READY: u32 = 1 << 28;
const MDIC_INT_EN: u32 = 1 << 29;
const MDIC_ERROR: u32 = 1 << 30;
const SWSM_SMBI: u32 = 1;
const RAH_AV: u32 = 1 << 31;
const IVAR_VALID: u32 = 8;
const IVAR_TX_EVERY_WB: u32 = 1 << 31;

const RCTL_EN: u32 = 1 << 1;
const RCTL_UPE: u32 = 1 << 3;
const RCTL_MPE: u32 = 1 << 4;
const RCTL_LPE: u32 = 1 << 5;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_BSEX: u32 = 1 << 25;
const RCTL_SECRC: u32 = 1 << 26;
const RCTL_DTYP_MASK: u32 = 3 << 10;
const RCTL_DTYP_PS: u32 = 1 << 10;
const RFCTL_EXTEN: u32 = 1 << 15;
const RXCSUM_IPOFLD: u32 = 1 << 8;
const RXCSUM_TUOFLD: u32 = 1 << 9;
const TCTL_EN: u32 = 1 << 1;

// ---- interrupt causes
const ICR_TXDW: u32 = 1;
const ICR_TXQE: u32 = 1 << 1;
const ICR_LSC: u32 = 1 << 2;
const ICR_RXDMT0: u32 = 1 << 4;
const ICR_RXT0: u32 = 1 << 7;
const ICR_MDAC: u32 = 1 << 9;
const ICR_RXQ0: u32 = 1 << 20;
const ICR_TXQ0: u32 = 1 << 22;
const ICR_OTHER: u32 = 1 << 24;
const ICR_ASSERTED: u32 = 1 << 31;
/// LSC, RXO, MDAC, SRPD, ACK, MNG: the causes reported through the "other" MSI-X vector.
const ICR_OTHER_CAUSES: u32 = ICR_LSC | 1 << 6 | ICR_MDAC | 1 << 16 | 1 << 17 | 1 << 18;
const IMS_VALID: u32 = ICR_TXDW | ICR_TXQE | ICR_RXDMT0 | ICR_RXT0 | 1 << 15 | ICR_OTHER_CAUSES | 0x1F << 20;

// ---- transmit descriptors
const TXD_EOP: u32 = 1 << 24;
const TXD_IC: u32 = 1 << 26;
const TXD_TSE: u32 = 1 << 26;
const TXD_RS: u32 = 1 << 27;
const TXD_DEXT: u32 = 1 << 29;
const TXD_VLE: u32 = 1 << 30;
const TXD_DTYP: u32 = 0xF << 20;
const TXD_DTYP_DATA: u32 = 1 << 20;
const TUCMD_TCP: u32 = 1 << 24;
const TUCMD_IPV4: u32 = 1 << 25;
const POPTS_IXSM: u8 = 1;
const POPTS_TXSM: u8 = 2;

// ---- receive descriptor status (same bits in legacy and extended layouts)
const RXD_DD: u32 = 1;
const RXD_EOP: u32 = 1 << 1;
const RXD_IXSM: u32 = 1 << 2;
const RXD_UDPCS: u32 = 1 << 4;
const RXD_TCPCS: u32 = 1 << 5;
const RXD_IPCS: u32 = 1 << 6;
/// "Receive data error" in the extended and the legacy layout.
const RXD_EXT_RXE: u32 = 1 << 31;
const RXD_LEGACY_RXE: u32 = 0x80 << 8;

/// Work done per [`Core::transmit`] call, which bounds how long a vCPU can wait for the device lock.
const TX_BATCH_DESCS: usize = 256;
const TX_BATCH_BYTES: usize = 512 * 1024;
const TX_BATCH_FRAMES: usize = 1024;
/// Largest packet (before segmentation) accumulated from data descriptors.
const MAX_TX_PACKET: usize = 256 * 1024;
const MAX_TSO_SEGMENTS: usize = 4096;
/// How long the PHY takes to bring the link up after a (re)negotiation.
const AUTONEG_TIME: Duration = Duration::from_millis(100);

/// NVM words 0x03..0x3F: board configuration of an 82574L (words 0–2 are the MAC address, 0x3F the checksum).
const NVM_CONFIG: [u16; 60] = [
    0x0420, 0xF746, 0x2010, 0xFFFF, 0xFFFF, // 0x03
    0x0000, 0x0000, 0x026B, 0x10D3, 0x8086, 0x10D3, 0x0000, 0x8058, // 0x08
    0x0000, 0x2001, 0x7E7C, 0xFFFF, 0x1000, 0x00C8, 0x0000, 0x2704, // 0x10
    0x6CC9, 0x3150, 0x070E, 0x460B, 0x2D84, 0x0100, 0xF000, 0x0706, // 0x18
    0x6000, 0x0080, 0x0F04, 0x7FFF, 0x4F01, 0xC600, 0x0000, 0x20FF, // 0x20
    0x0028, 0x0003, 0x0000, 0x0000, 0x0000, 0x0003, 0x0000, 0xFFFF, // 0x28
    0x0100, 0xC000, 0x121C, 0xC007, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, // 0x30
    0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0x0000, 0x0120, 0xFFFF, // 0x38
];
const NVM_SUM: u16 = 0xBABA;

fn nvm_image(mac: [u8; 6]) -> [u16; 64] {
    let mut w = [0u16; 64];
    for i in 0..3 {
        w[i] = u16::from_le_bytes([mac[2 * i], mac[2 * i + 1]]);
    }
    w[3..63].copy_from_slice(&NVM_CONFIG);
    w[63] = NVM_SUM.wrapping_sub(w[..63].iter().fold(0u16, |a, b| a.wrapping_add(*b)));
    w
}

// ------------------------------------------------------------------- PHY (BM, id 0x01410CB1)

const PHY_BMCR: usize = 0;
const PHY_BMSR: usize = 1;
const PHY_PAGE: usize = 22;
const PHY_COPPER_STATUS: usize = 17;
const BMCR_RESET: u16 = 1 << 15;
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_POWER_DOWN: u16 = 1 << 11;
const BMCR_RESTART: u16 = 1 << 9;
const BMSR_LINK: u16 = 1 << 2 | 1 << 5;
const COPPER_STATUS_LINK: u16 = 1 << 10 | 1 << 11;

struct Phy {
    /// Registers 0–15 and 22 are common to all pages (kept in page 0).
    pages: [[u16; 32]; 8],
}

impl Phy {
    fn new() -> Self {
        let mut pages = [[0u16; 32]; 8];
        let p = &mut pages[0];
        p[PHY_BMCR] = 0x1140;
        p[PHY_BMSR] = 0x7949 | BMSR_LINK;
        p[2] = 0x0141;
        p[3] = 0x0CB1;
        p[4] = 0x0DE1; // advertise 10/100 full/half, pause
        p[5] = 0x45E1; // partner: the same
        p[6] = 0x0005;
        p[7] = 0x2001;
        p[9] = 0x0F00;
        p[10] = 0x3C00; // partner 1000BASE-T, receivers OK
        p[15] = 0x3000;
        p[16] = 0x3360;
        p[PHY_COPPER_STATUS] = 0xA008 | COPPER_STATUS_LINK; // 1000 Mb/s, full duplex
        pages[2][16] = 0x0088;
        pages[2][21] = 0x1046;
        pages[3][18] = 0x4005;
        Self { pages }
    }

    fn cell(&mut self, reg: usize) -> Option<&mut u16> {
        let page = if reg < 16 || reg == PHY_PAGE { 0 } else { self.pages[0][PHY_PAGE] as usize };
        self.pages.get_mut(page)?.get_mut(reg)
    }

    fn set_link(&mut self, up: bool) {
        let set = |v: &mut u16, bits: u16| *v = if up { *v | bits } else { *v & !bits };
        set(&mut self.pages[0][PHY_BMSR], BMSR_LINK);
        set(&mut self.pages[0][PHY_COPPER_STATUS], COPPER_STATUS_LINK);
    }
}

// ------------------------------------------------------------------- PCI capabilities

const CAP_MSIX: usize = 0xA0;
const CAP_PM: usize = 0xC8;
const CAP_MSI: usize = 0xD0;
const CAP_PCIE: usize = 0xE0;

struct PciCaps {
    /// Config space 0x40..0x100.
    bytes: [u8; 0xC0],
    writable: [u8; 0xC0],
}

impl PciCaps {
    fn new() -> Self {
        let mut c = Self { bytes: [0; 0xC0], writable: [0; 0xC0] };
        // Power management: version 2, device-specific initialization; D-state and PME enable are writable.
        c.put(CAP_PM, &[0x01, CAP_MSI as u8, 0x22, 0x00, 0x08, 0x00]);
        c.allow(CAP_PM + 4, &[0x03, 0x01]);
        // MSI: one vector, 64-bit address, no per-vector mask.
        c.put(CAP_MSI, &[0x05, CAP_PCIE as u8, 0x80, 0x00]);
        c.allow(CAP_MSI + 2, &[0x01]);
        c.allow(CAP_MSI + 4, &[0xFC, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        // PCI Express v1, root complex integrated endpoint (there are no root ports on this machine),
        // role-based error reporting.
        c.put(CAP_PCIE, &[0x10, CAP_MSIX as u8, 0x91, 0x00, 0x00, 0x80, 0x00, 0x00, 0x10, 0x28]);
        c.allow(CAP_PCIE + 8, &[0xFF, 0x7F]);
        c.put(CAP_MSIX, &[0x11, 0x00, VECTORS as u8 - 1, 0x00, BAR_MSIX, 0, 0, 0]);
        c.put(CAP_MSIX + 8, &(MSIX_PBA as u32 | BAR_MSIX as u32).to_le_bytes());
        c.allow(CAP_MSIX + 3, &[0xC0]);
        c
    }

    fn put(&mut self, at: usize, b: &[u8]) {
        self.bytes[at - 0x40..at - 0x40 + b.len()].copy_from_slice(b);
    }

    fn allow(&mut self, at: usize, b: &[u8]) {
        self.writable[at - 0x40..at - 0x40 + b.len()].copy_from_slice(b);
    }

    fn u32_at(&self, at: usize) -> u32 {
        let o = at - 0x40;
        u32::from_le_bytes([self.bytes[o], self.bytes[o + 1], self.bytes[o + 2], self.bytes[o + 3]])
    }

    fn msi_enabled(&self) -> bool {
        self.u32_at(CAP_MSI) >> 16 & 1 != 0
    }

    fn msi_message(&self) -> (u64, u32) {
        let addr = (self.u32_at(CAP_MSI + 8) as u64) << 32 | self.u32_at(CAP_MSI + 4) as u64;
        (addr, self.u32_at(CAP_MSI + 12) & 0xFFFF)
    }

    fn msix_enabled(&self) -> bool {
        self.u32_at(CAP_MSIX) >> 31 != 0
    }

    fn msix_masked(&self) -> bool {
        self.u32_at(CAP_MSIX) >> 30 & 1 != 0
    }
}

#[derive(Clone, Copy)]
struct MsixEntry {
    addr: u64,
    data: u32,
    masked: bool,
    pending: bool,
}

/// Interrupt rate limiter of one vector (`EITR`) or of MSI (`ITR`).
#[derive(Clone, Copy, Default)]
struct Throttle {
    interval: Duration,
    next: Option<Instant>,
    pending: bool,
}

impl Throttle {
    fn set(&mut self, reg: u32) {
        self.interval = Duration::from_nanos((reg & 0xFFFF) as u64 * 256);
    }

    /// Whether an interrupt may be sent now; if not it is remembered as pending.
    fn admit(&mut self) -> bool {
        if self.interval.is_zero() && !self.pending {
            return true;
        }
        let now = Instant::now();
        if self.next.is_some_and(|t| now < t) {
            self.pending = true;
            return false;
        }
        self.pending = false;
        self.next = Some(now + self.interval);
        true
    }
}

// ------------------------------------------------------------------- transmit state

#[derive(Clone, Copy, Default)]
struct Offload {
    ipcss: usize,
    ipcso: usize,
    ipcse: usize,
    tucss: usize,
    tucso: usize,
    tucse: usize,
    hdr_len: usize,
    mss: usize,
    tcp: bool,
    ipv4: bool,
}

impl Offload {
    fn parse(d: &[u8; 16]) -> Self {
        let cmd = u32::from_le_bytes([d[8], d[9], d[10], d[11]]);
        let word = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]) as usize;
        Self {
            ipcss: d[0] as usize,
            ipcso: d[1] as usize,
            ipcse: word(2),
            tucss: d[4] as usize,
            tucso: d[5] as usize,
            tucse: word(6),
            hdr_len: d[13] as usize,
            mss: word(14),
            tcp: cmd & TUCMD_TCP != 0,
            ipv4: cmd & TUCMD_IPV4 != 0,
        }
    }
}

#[derive(Default)]
struct TxQueue {
    offload: Offload,
    packet: Vec<u8>,
    popts: u8,
    tse: bool,
    /// The packet being collected is unusable (bad address, too long); skip to its last descriptor.
    skip: bool,
}

/// Sum of `data` as big-endian 16-bit words, folded to 16 bits.
fn sum16(data: &[u8]) -> u32 {
    // One's complement sums do not depend on byte order: add native words, swap the result.
    let mut sum = 0u64;
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        sum += u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as u64;
    }
    let mut last = [0u8; 4];
    last[..chunks.remainder().len()].copy_from_slice(chunks.remainder());
    sum += u32::from_le_bytes(last) as u64;
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    (sum as u16).swap_bytes() as u32
}

/// Checksums `frame[start..=end]` (`end` 0 = to the end) plus `extra` and stores the result at `at`.
/// The previous contents of the field are part of the sum: drivers seed it with the pseudo-header.
fn insert_checksum(frame: &mut [u8], start: usize, at: usize, end: usize, extra: u32) {
    let end = if end == 0 { frame.len() } else { (end + 1).min(frame.len()) };
    if start >= end || at + 2 > frame.len() {
        return;
    }
    let c = frames::csum_fold(sum16(&frame[start..end]) + extra);
    frame[at..at + 2].copy_from_slice(&c.to_be_bytes());
}

fn put_be16(b: &mut [u8], at: usize, v: u16) {
    if let Some(d) = b.get_mut(at..at + 2) {
        d.copy_from_slice(&v.to_be_bytes());
    }
}

fn get_be16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |d| u16::from_be_bytes([d[0], d[1]]))
}

/// TCP/UDP segmentation. Returns the number of segments, 0 if the request makes no sense.
fn segment(packet: &[u8], o: &Offload, popts: u8, merge: bool, out: &mut Vec<Vec<u8>>) -> usize {
    let hdr = o.hdr_len;
    let l4_min = if o.tcp { 20 } else { 8 };
    if o.mss == 0 || packet.len() <= hdr || o.ipcss + 20 > hdr || o.tucss + l4_min > hdr {
        return 0;
    }
    let payload = &packet[hdr..];
    // The NAT terminates TCP itself, so it can take one IPv4 "jumbo" segment instead of dozens of small ones.
    let mss = if merge && o.tcp && o.ipv4 && packet.len() - o.ipcss <= 0xFFFF { payload.len() } else { o.mss };
    let count = payload.len().div_ceil(mss);
    if count > MAX_TSO_SEGMENTS {
        return 0;
    }
    let first_id = get_be16(packet, o.ipcss + 4);
    let first_seq = u32::from_be_bytes(packet[o.tucss + 4..o.tucss + 8].try_into().unwrap());
    for (i, chunk) in payload.chunks(mss).enumerate() {
        let mut f = Vec::with_capacity(hdr + chunk.len());
        f.extend_from_slice(&packet[..hdr]);
        f.extend_from_slice(chunk);
        let (ip_len, l4_len) = (f.len() - o.ipcss, f.len() - o.tucss);
        if o.ipv4 {
            put_be16(&mut f, o.ipcss + 2, ip_len as u16);
            put_be16(&mut f, o.ipcss + 4, first_id.wrapping_add(i as u16));
        } else {
            put_be16(&mut f, o.ipcss + 4, ip_len.saturating_sub(40) as u16);
        }
        if o.tcp {
            let seq = first_seq.wrapping_add((i * mss) as u32);
            f[o.tucss + 4..o.tucss + 8].copy_from_slice(&seq.to_be_bytes());
            if i + 1 != count {
                f[o.tucss + 13] &= !0x09; // FIN and PSH only on the last segment
            }
            if i != 0 {
                f[o.tucss + 13] &= !0x80; // CWR only on the first
            }
        } else {
            put_be16(&mut f, o.tucss + 4, l4_len as u16);
        }
        // The driver's seed lacks the length, which differs per segment.
        checksums(&mut f, o, popts, l4_len as u32);
        out.push(f);
    }
    count
}

fn checksums(f: &mut [u8], o: &Offload, popts: u8, l4_extra: u32) {
    if popts & POPTS_TXSM != 0 {
        insert_checksum(f, o.tucss, o.tucso, o.tucse, l4_extra);
    }
    if popts & POPTS_IXSM != 0 {
        insert_checksum(f, o.ipcss, o.ipcso, o.ipcse, 0);
    }
}

fn append_guest(mem: &dyn GuestMemoryAccess, gpa: u64, len: usize, to: &mut Vec<u8>) -> bool {
    let Some(p) = mem.host_ptr(gpa, len) else { return false };
    to.reserve(len);
    // SAFETY: `host_ptr` covers `len` bytes and the space was just reserved.
    unsafe {
        std::ptr::copy_nonoverlapping(p, to.as_mut_ptr().add(to.len()), len);
        to.set_len(to.len() + len);
    }
    true
}

#[derive(Clone, Copy)]
struct Ring {
    base: u64,
    /// In 16-byte slots, the unit of `head` and `tail`.
    len: u32,
    head: u32,
    tail: u32,
}

/// What happened to a frame offered to [`Core::receive`].
#[derive(Debug, PartialEq, Eq)]
pub enum RxOutcome {
    Delivered,
    /// Filtered out, or the receiver is off.
    Dropped,
    /// No free descriptors: offer the frame again after the guest adds some.
    Full,
}

// ------------------------------------------------------------------- the device

pub struct Core {
    mem: Arc<dyn GuestMemoryAccess>,
    irq: Arc<dyn InterruptSink>,
    regs: Vec<u32>,
    mac: [u8; 6],
    nvm: [u16; 64],
    phy: Phy,
    caps: PciCaps,
    msix: [MsixEntry; VECTORS],
    /// One limiter per MSI-X vector, and the MSI one last.
    throttle: [Throttle; VECTORS + 1],
    link_up_at: Option<Instant>,
    tx: [TxQueue; 2],
    merge_tso: bool,
    /// Causes of the current receive batch, raised by [`Core::finish_receive`].
    rx_causes: u32,
    rx_starved: bool,
    clock_base: (Instant, u64),
    /// The worker thread has something to do.
    wake: bool,
}

impl Core {
    /// `merge_tso`: hand TCP/IPv4 segmentation requests to the backend as one frame of up to 64 KiB.
    pub fn new(mac: [u8; 6], mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>, merge_tso: bool) -> Self {
        let mut c = Self {
            mem,
            irq,
            regs: vec![0; REGS_SIZE as usize / 4],
            mac,
            nvm: nvm_image(mac),
            phy: Phy::new(),
            caps: PciCaps::new(),
            msix: [MsixEntry { addr: 0, data: 0, masked: true, pending: false }; VECTORS],
            throttle: Default::default(),
            link_up_at: None,
            tx: Default::default(),
            merge_tso,
            rx_causes: 0,
            rx_starved: false,
            clock_base: (Instant::now(), 0),
            wake: false,
        };
        c.set(PBA, 0x0014_0014);
        c.set(PBS, 0x28);
        c.reset();
        c
    }

    fn get(&self, reg: u32) -> u32 {
        self.regs[reg as usize / 4]
    }

    fn set(&mut self, reg: u32, v: u32) {
        self.regs[reg as usize / 4] = v;
    }

    /// Device reset (`CTRL.RST`). PCI config space and the MSI-X table are not affected.
    fn reset(&mut self) {
        let (pba, pbs) = (self.get(PBA), self.get(PBS));
        self.regs.fill(0);
        let mac = self.mac;
        for (reg, v) in [
            (PBA, pba),
            (PBS, pbs),
            (CTRL, CTRL_FD | CTRL_SLU | CTRL_SPD_1000 | 1 << 18 | 1 << 20),
            (STATUS, STATUS_LU | STATUS_ASDV_1000),
            (EECD, EECD_AUTO_RD | EECD_PRES),
            (EERD, EERW_DONE),
            (EEWR, EERW_DONE),
            (VET, 0x8100),
            (LEDCTL, 0x0006_8302),
            (EXTCNF_CTRL, 1 << 3),
            (EEMNGCTL, 1 << 31 | 1 << 18),
            (TIPG, 8 | 8 << 10 | 6 << 20),
            (PSRCTL, 2 | 4 << 8 | 4 << 16),
            (RXDCTL, 1 << 16),
            (RXDCTL + QUEUE_STRIDE, 1 << 16),
            (TARC0, 0x403),
            (TARC1, 0x403),
            (RXCSUM, RXCSUM_IPOFLD | RXCSUM_TUOFLD),
            (MANC, 1 << 13),
            (FACTPS, 1 << 29 | 1 << 2),
            (RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]])),
            (RAH0, RAH_AV | u16::from_le_bytes([mac[4], mac[5]]) as u32),
        ] {
            self.set(reg, v);
        }
        self.phy = Phy::new();
        self.link_up_at = None;
        self.throttle = Default::default();
        self.tx = Default::default();
        self.rx_causes = 0;
        self.rx_starved = false;
        self.clock_base = (Instant::now(), 0);
    }

    // -------------------------------------------------------------- registers

    /// Older drivers' register addresses, still decoded by this chip.
    fn canonical(offset: u32) -> u32 {
        match offset {
            CTRL_DUP => CTRL,
            0x0040..0x00C0 => offset - 0x40 + RAL0,
            0x0108 => 0x2820,
            0x0110..0x012C => offset - 0x110 + RDBAL,
            0x0200..0x0400 => offset - 0x200 + MTA,
            0x0420..0x0444 => offset - 0x420 + TDBAL,
            0x0600..0x0800 => offset - 0x600 + VFTA,
            _ => offset,
        }
    }

    /// Reads the 32-bit register at `offset` (must be below the BAR size; the low 2 bits are ignored).
    pub fn read(&mut self, offset: u32) -> u32 {
        let reg = Self::canonical(offset & (REGS_SIZE as u32 - 4));
        let v = self.get(reg);
        match reg {
            STATUS => {
                let master = if self.get(CTRL) & CTRL_GIO_MASTER_DISABLE == 0 { STATUS_GIO_MASTER_ENABLE } else { 0 };
                v | master | STATUS_FD | STATUS_SPEED_1000
            }
            ICR => self.read_icr(),
            ICS => self.get(ICR),
            IMC => 0,
            SWSM => {
                self.set(SWSM, v | SWSM_SMBI);
                v
            }
            STATS..STATS_END => {
                self.set(reg, 0);
                v
            }
            SYSTIML => {
                let t = self.systim();
                self.set(SYSTIMH, (t >> 32) as u32);
                t as u32
            }
            _ => v,
        }
    }

    /// Writes a 32-bit register. Returns true if the worker thread has something to do.
    pub fn write(&mut self, offset: u32, v: u32) -> bool {
        let reg = Self::canonical(offset & (REGS_SIZE as u32 - 4));
        match reg {
            CTRL => self.write_ctrl(v),
            STATUS => {
                if v & STATUS_PHYRA == 0 {
                    let s = self.get(STATUS);
                    self.set(STATUS, s & !STATUS_PHYRA);
                }
            }
            EECD => {
                let ro = EECD_PRES | EECD_AUTO_RD | EECD_SIZE_EX;
                let grant = if v & EECD_REQ != 0 { EECD_GNT } else { 0 };
                let old = self.get(EECD);
                self.set(EECD, old & ro | v & !(ro | EECD_GNT) | grant);
            }
            EERD => {
                let addr = v >> 2 & 0x3FFF;
                let r = match self.nvm.get(addr as usize) {
                    Some(&d) if v & EERW_START != 0 => (d as u32) << 16 | EERW_DONE,
                    _ => 0,
                };
                self.set(EERD, r | addr << 2);
            }
            EEWR => {
                // Lasts until the VM restarts.
                if let Some(w) = self.nvm.get_mut((v >> 2 & 0x3FFF) as usize) {
                    if v & EERW_START != 0 {
                        *w = (v >> 16) as u16;
                    }
                }
                self.set(EEWR, v & !EERW_START | EERW_DONE);
            }
            CTRL_EXT => self.set(CTRL_EXT, v & !(CTRL_EXT_ASDCHK | CTRL_EXT_EE_RST)),
            MDIC => self.write_mdic(v),
            ICR => {
                if self.get(ICR) & ICR_ASSERTED != 0 && self.get(CTRL_EXT) & CTRL_EXT_IAME != 0 {
                    self.mask(self.get(IAM));
                }
                // Clearing "other" clears the causes behind it (the Windows driver relies on it).
                let v = if v & ICR_OTHER != 0 { v | ICR_OTHER_CAUSES } else { v };
                let icr = self.get(ICR) & !v;
                self.set_icr(icr);
            }
            ICS => self.raise(v & !ICR_ASSERTED),
            IMS => {
                let v = v & IMS_VALID;
                if self.get(CTRL_EXT) & CTRL_EXT_PBA_CLR != 0 {
                    for vec in self.vectors_of(v) {
                        self.msix[vec].pending = false;
                    }
                }
                let before = self.get(IMS) & self.get(ICR);
                self.set(IMS, self.get(IMS) | v);
                self.signal_new(before);
            }
            IMC => self.mask(v),
            ITR => {
                self.set(ITR, v & 0xFFFF);
                self.throttle[VECTORS].set(v);
            }
            EITR..=0x00F8 => {
                self.set(reg, v & 0xFFFF);
                self.throttle[(reg - EITR) as usize / 4].set(v);
            }
            0x2808 | 0x2908 | 0x3808 | 0x3908 => self.set(reg, v & 0xF_FF80), // ring lengths
            0x2800 | 0x2900 | 0x3800 | 0x3900 => self.set(reg, v & !0xF),     // ring bases, low half
            0x2810 | 0x2910 | 0x3810 | 0x3910 => self.set(reg, v & 0xFFFF),   // heads
            RDT | 0x2918 => {
                self.set(reg, v & 0xFFFF);
                self.wake |= std::mem::take(&mut self.rx_starved);
            }
            TDT | 0x3918 => {
                self.set(reg, v & 0xFFFF);
                self.wake = true;
            }
            TCTL => {
                self.set(TCTL, v);
                self.wake |= v & TCTL_EN != 0;
            }
            RCTL => {
                self.set(RCTL, v);
                self.wake |= std::mem::take(&mut self.rx_starved);
            }
            // 16-bit registers: flow control type/address/timer, VLAN type, interrupt delays.
            0x002C | 0x0030 | VET | 0x0170 | 0x2820 | 0x3820 => self.set(reg, v & 0xFFFF),
            RAL0..0x5480 if reg & 4 != 0 => self.set(reg, v & (RAH_AV | 0x3_FFFF)),
            STATS..STATS_END => {}
            SYSTIML | SYSTIMH => {
                self.set(reg, v);
                self.clock_base = (Instant::now(), (self.get(SYSTIMH) as u64) << 32 | self.get(SYSTIML) as u64);
            }
            TIMINCA => {
                self.clock_base = (Instant::now(), self.systim());
                self.set(TIMINCA, v);
            }
            _ => self.set(reg, v),
        }
        std::mem::take(&mut self.wake)
    }

    fn write_ctrl(&mut self, v: u32) {
        if v & CTRL_RST != 0 {
            self.reset();
            return;
        }
        self.set(CTRL, v);
        if v & CTRL_PHY_RST != 0 {
            let s = self.get(STATUS);
            self.set(STATUS, s | STATUS_PHYRA);
            self.phy = Phy::new();
            self.negotiate();
        }
    }

    /// 1588 clock: adds `incvalue` every `incperiod` cycles of 25 MHz.
    fn systim(&self) -> u64 {
        let inc = self.get(TIMINCA);
        let period = (inc >> 24).max(1) as u64;
        let ticks = self.clock_base.0.elapsed().as_nanos() as u64 / 40;
        self.clock_base.1.wrapping_add((ticks / period).wrapping_mul((inc & 0xFF_FFFF) as u64))
    }

    // -------------------------------------------------------------- PHY and link

    fn write_mdic(&mut self, v: u32) {
        let (reg, phy) = ((v >> 16 & 0x1F) as usize, v >> 21 & 0x1F);
        let mut r = v & !(MDIC_ERROR | MDIC_READY);
        if phy != 1 {
            r |= MDIC_ERROR;
        } else if v & MDIC_OP_READ != 0 {
            r = r & !0xFFFF | self.phy.cell(reg).map_or(0, |c| *c) as u32;
        } else if v & MDIC_OP_WRITE != 0 {
            self.write_phy(reg, v as u16);
        }
        self.set(MDIC, r | MDIC_READY);
        if v & MDIC_INT_EN != 0 {
            self.raise(ICR_MDAC);
        }
    }

    fn write_phy(&mut self, reg: usize, v: u16) {
        match reg {
            PHY_BMCR => {
                let old = self.phy.pages[0][PHY_BMCR];
                if v & BMCR_RESET != 0 {
                    self.phy = Phy::new();
                }
                self.phy.pages[0][PHY_BMCR] = v & !(BMCR_RESET | BMCR_RESTART);
                if v & BMCR_POWER_DOWN != 0 {
                    self.set_link(false);
                    self.link_up_at = None;
                } else if v & BMCR_RESET != 0
                    || v & (BMCR_AUTONEG | BMCR_RESTART) == BMCR_AUTONEG | BMCR_RESTART
                    || old & BMCR_POWER_DOWN != 0
                {
                    self.negotiate();
                }
            }
            // Status, identification and link partner registers are read-only.
            PHY_BMSR | 2 | 3 | 5 | 6 | 8 | 10 | 15 => {}
            _ => {
                if let Some(c) = self.phy.cell(reg) {
                    *c = v;
                }
            }
        }
    }

    fn negotiate(&mut self) {
        self.set_link(false);
        self.link_up_at = Some(Instant::now() + AUTONEG_TIME);
        self.wake = true;
    }

    fn set_link(&mut self, up: bool) {
        self.phy.set_link(up);
        let s = self.get(STATUS);
        self.set(STATUS, if up { s | STATUS_LU } else { s & !STATUS_LU });
    }

    // -------------------------------------------------------------- interrupts

    fn set_icr(&mut self, v: u32) {
        let v = v & !ICR_ASSERTED;
        self.set(ICR, if v != 0 { v | ICR_ASSERTED } else { 0 });
    }

    fn mask(&mut self, causes: u32) {
        self.set(IMS, self.get(IMS) & !causes);
    }

    fn read_icr(&mut self) -> u32 {
        let (icr, ims) = (self.get(ICR), self.get(IMS));
        let auto_mask = icr & ICR_ASSERTED != 0 && self.get(CTRL_EXT) & CTRL_EXT_IAME != 0;
        // With MSI-X, a read while no enabled cause is pending has no side effect.
        if ims == 0 || !self.caps.msix_enabled() || auto_mask || icr & ims != 0 {
            self.set(ICR, 0);
        }
        if auto_mask {
            self.mask(self.get(IAM));
        }
        icr
    }

    fn raise(&mut self, causes: u32) {
        let before = self.get(IMS) & self.get(ICR);
        let mut icr = self.get(ICR) | causes;
        if self.caps.msix_enabled() && icr & ICR_OTHER_CAUSES != 0 {
            icr |= ICR_OTHER;
        }
        self.set_icr(icr);
        self.signal_new(before);
    }

    /// Interrupts for the enabled causes that were not already asserted `before`.
    fn signal_new(&mut self, before: u32) {
        let new = self.get(IMS) & self.get(ICR) & !before;
        if new == 0 {
            return;
        }
        if !self.caps.msix_enabled() {
            if self.caps.msi_enabled() {
                self.send_limited(VECTORS);
            }
            return;
        }
        let ivar = self.get(IVAR);
        for i in 0..5 {
            let cause = ICR_RXQ0 << i;
            if new & cause == 0 {
                continue;
            }
            let entry = ivar >> (4 * i) & 0xF;
            if entry & IVAR_VALID != 0 && ((entry & 7) as usize) < VECTORS {
                self.send_limited((entry & 7) as usize);
            }
            let auto = self.get(EIAC) & cause;
            self.set_icr(self.get(ICR) & !auto);
            if self.get(CTRL_EXT) & CTRL_EXT_IAME == 0 {
                self.mask(auto);
            }
        }
    }

    fn vectors_of(&self, causes: u32) -> impl Iterator<Item = usize> + use<> {
        let ivar = self.get(IVAR);
        (0..5)
            .filter(move |i| causes & ICR_RXQ0 << i != 0)
            .map(move |i| ivar >> (4 * i) & 0xF)
            .filter(|e| e & IVAR_VALID != 0 && ((e & 7) as usize) < VECTORS)
            .map(|e| (e & 7) as usize)
    }

    /// Sends vector `slot` ([`VECTORS`] = MSI), or leaves it to [`Core::run_timers`] if it comes too soon.
    fn send_limited(&mut self, slot: usize) {
        if self.throttle[slot].admit() {
            self.send(slot);
        } else {
            self.wake = true;
        }
    }

    fn send(&mut self, slot: usize) {
        if slot == VECTORS {
            let (addr, data) = self.caps.msi_message();
            self.irq.msi(addr, data);
            return;
        }
        let masked = self.caps.msix_masked();
        let e = &mut self.msix[slot];
        if masked || e.masked {
            e.pending = true;
        } else {
            self.irq.msi(e.addr, e.data);
        }
    }

    fn flush_unmasked(&mut self) {
        if !self.caps.msix_enabled() || self.caps.msix_masked() {
            return;
        }
        for e in &mut self.msix {
            if e.pending && !e.masked {
                e.pending = false;
                self.irq.msi(e.addr, e.data);
            }
        }
    }

    /// Completes link negotiation and sends rate-limited interrupts that are due.
    /// Returns when it must run again, if anything is still waiting.
    pub fn run_timers(&mut self) -> Option<Instant> {
        self.wake = false;
        if self.link_up_at.is_none() && self.throttle.iter().all(|t| !t.pending) {
            return None;
        }
        let now = Instant::now();
        if self.link_up_at.is_some_and(|t| t <= now) {
            self.link_up_at = None;
            self.set_link(true);
            self.raise(ICR_LSC);
        }
        for slot in 0..=VECTORS {
            if self.throttle[slot].pending && self.throttle[slot].admit() {
                // MSI: the guest may have read or masked the cause meanwhile.
                let wanted = if slot == VECTORS {
                    self.caps.msi_enabled() && self.get(ICR) & self.get(IMS) != 0
                } else {
                    self.caps.msix_enabled()
                };
                if wanted {
                    self.send(slot);
                }
            }
        }
        let limited = self.throttle.iter().filter(|t| t.pending).filter_map(|t| t.next);
        limited.chain(self.link_up_at).min()
    }

    // -------------------------------------------------------------- statistics

    fn count(&mut self, reg: u32, n: u32) {
        self.set(reg, self.get(reg).saturating_add(n));
    }

    fn count_bytes(&mut self, low: u32, n: usize) {
        let v = ((self.get(low + 4) as u64) << 32 | self.get(low) as u64).wrapping_add(n as u64);
        self.set(low, v as u32);
        self.set(low + 4, (v >> 32) as u32);
    }

    // -------------------------------------------------------------- transmit

    fn ring(&self, base_reg: u32) -> Ring {
        Ring {
            base: (self.get(base_reg + 4) as u64) << 32 | self.get(base_reg) as u64,
            len: self.get(base_reg + 8) / 16,
            head: self.get(base_reg + 0x10),
            tail: self.get(base_reg + 0x18),
        }
    }

    /// Appends frames the guest queued to `out` (a bounded number of them). Returns true if descriptors are left for another call.
    pub fn transmit(&mut self, out: &mut Vec<Vec<u8>>) -> bool {
        if self.get(TCTL) & TCTL_EN == 0 {
            return false;
        }
        let mut causes = 0;
        let mut more = false;
        for q in 0..2 {
            more |= self.transmit_queue(q, out, &mut causes);
        }
        if causes != 0 {
            self.raise(causes);
        }
        more
    }

    fn transmit_queue(&mut self, q: usize, out: &mut Vec<Vec<u8>>, causes: &mut u32) -> bool {
        let base_reg = TDBAL + q as u32 * QUEUE_STRIDE;
        let mut r = self.ring(base_reg);
        if r.tail >= r.len || r.head == r.tail {
            return false;
        }
        if r.head >= r.len {
            r.head = 0;
        }
        let write_back_all = self.get(IVAR) & IVAR_TX_EVERY_WB != 0;
        let mem = self.mem.clone();
        let mut bytes = 0;
        let mut written = false;
        let mut failed = false;
        for _ in 0..TX_BATCH_DESCS {
            if r.head == r.tail || bytes > TX_BATCH_BYTES || out.len() >= TX_BATCH_FRAMES {
                break;
            }
            let at = r.base.wrapping_add(r.head as u64 * 16);
            let mut d = [0u8; 16];
            if mem.read_bytes(at, &mut d).is_err() {
                log::debug!("e1000e: transmit ring outside RAM at {at:#x}");
                failed = true;
                break;
            }
            let lower = u32::from_le_bytes([d[8], d[9], d[10], d[11]]);
            bytes += self.transmit_descriptor(q, &d, lower, mem.as_ref(), out);
            if lower & TXD_RS != 0 || write_back_all {
                let _ = mem.write_bytes(at + 12, &[d[12] | 1]); // DD
                written = true;
            }
            r.head = (r.head + 1) % r.len;
        }
        self.set(base_reg + 0x10, r.head);
        if written {
            *causes |= if self.caps.msix_enabled() { ICR_TXQ0 << q } else { ICR_TXDW };
        }
        if r.head == r.tail {
            *causes |= ICR_TXQE;
        }
        !failed && r.head != r.tail
    }

    /// Processes one descriptor; returns the bytes it took from guest memory.
    fn transmit_descriptor(
        &mut self,
        q: usize,
        d: &[u8; 16],
        lower: u32,
        mem: &dyn GuestMemoryAccess,
        out: &mut Vec<Vec<u8>>,
    ) -> usize {
        let extended = lower & TXD_DEXT != 0;
        let tx = &mut self.tx[q];
        if extended && lower & TXD_DTYP != TXD_DTYP_DATA {
            tx.offload = Offload::parse(d);
            return 0;
        }
        let len = (lower & if extended { 0xF_FFFF } else { 0xFFFF }) as usize;
        let addr = u64::from_le_bytes(d[..8].try_into().unwrap());
        if extended {
            tx.popts |= d[13];
            tx.tse |= lower & TXD_TSE != 0;
        }
        if len > 0 && !tx.skip {
            tx.skip = tx.packet.len() + len > MAX_TX_PACKET || !append_guest(mem, addr, len, &mut tx.packet);
        }
        if lower & TXD_EOP == 0 {
            return len;
        }

        let mut packet = std::mem::take(&mut tx.packet);
        let (popts, tse, skip) = (std::mem::take(&mut tx.popts), std::mem::take(&mut tx.tse), std::mem::take(&mut tx.skip));
        let offload = tx.offload;
        if skip || packet.is_empty() {
            return len;
        }
        let first = out.len();
        if tse {
            if segment(&packet, &offload, popts, self.merge_tso, out) != 0 {
                self.count(TSCTC, 1);
            }
        } else {
            if extended {
                checksums(&mut packet, &offload, popts, 0);
            } else if lower & TXD_IC != 0 {
                insert_checksum(&mut packet, d[13] as usize, d[10] as usize, 0, 0);
            }
            out.push(packet);
        }
        let tag = (lower & TXD_VLE != 0).then(|| [self.get(VET) as u16, u16::from_le_bytes([d[14], d[15]])]);
        for f in &mut out[first..] {
            if let (Some([ethertype, tci]), true) = (tag, f.len() >= 12) {
                let [a, b] = ethertype.to_be_bytes();
                let [c, d] = tci.to_be_bytes();
                f.splice(12..12, [a, b, c, d]);
            }
            let n = f.len();
            self.count(GPTC, 1);
            self.count(TPT, 1);
            self.count_bytes(GOTCL, n);
            self.count_bytes(TOTL, n);
        }
        len
    }

    // -------------------------------------------------------------- receive

    fn accepts(&self, dst: &[u8]) -> bool {
        let rctl = self.get(RCTL);
        let multicast = dst[0] & 1 != 0;
        if multicast && rctl & RCTL_MPE != 0 || !multicast && rctl & RCTL_UPE != 0 {
            return true;
        }
        if dst.iter().all(|b| *b == 0xFF) && rctl & RCTL_BAM != 0 {
            return true;
        }
        let low = u32::from_le_bytes([dst[0], dst[1], dst[2], dst[3]]);
        let high = u16::from_le_bytes([dst[4], dst[5]]) as u32;
        for i in 0..16 {
            let ah = self.get(RAH0 + i * 8);
            if ah & RAH_AV != 0 && ah & 0xFFFF == high && self.get(RAL0 + i * 8) == low {
                return true;
            }
        }
        if !multicast {
            return false;
        }
        let shift = [4, 3, 2, 0][(rctl >> 12 & 3) as usize];
        let hash = high >> shift & 0xFFF;
        self.get(MTA + (hash >> 5) * 4) >> (hash & 0x1F) & 1 != 0
    }

    /// Checksum status bits. Frames come from our own NAT, which always writes valid checksums.
    fn checksum_status(&self, frame: &[u8]) -> u32 {
        let rxcsum = self.get(RXCSUM);
        let Some(ip) = frames::parse_ipv4(frame) else { return RXD_IXSM };
        let mut s = 0;
        if rxcsum & RXCSUM_IPOFLD != 0 {
            s |= RXD_IPCS;
        }
        if rxcsum & RXCSUM_TUOFLD != 0 && !ip.fragment {
            s |= match ip.proto {
                PROTO_TCP => RXD_TCPCS,
                PROTO_UDP => RXD_UDPCS | RXD_TCPCS,
                _ => 0,
            };
        }
        if s == 0 { RXD_IXSM } else { s }
    }

    /// Buffer sizes behind one descriptor, and whether it is a packet-split one.
    fn rx_buffers(&self) -> ([usize; 4], bool) {
        let rctl = self.get(RCTL);
        if self.get(RFCTL) & RFCTL_EXTEN != 0 && rctl & RCTL_DTYP_MASK == RCTL_DTYP_PS {
            let p = self.get(PSRCTL);
            let kib = |shift: u32| (p >> shift & 0x3F) as usize * 1024;
            return ([(p & 0x7F) as usize * 128, kib(8), kib(16), kib(24)], true);
        }
        let size = match (rctl >> 27 & 0xF, rctl >> 16 & 3, rctl & RCTL_BSEX != 0) {
            (flex, _, _) if flex != 0 => flex as usize * 1024,
            (_, 0, true) => 2048, // reserved combination
            (_, n, true) => 32768 >> n,
            (_, n, false) => 2048 >> n,
        };
        ([size, 0, 0, 0], false)
    }

    /// Puts a frame in the guest's receive ring. Call [`Core::finish_receive`] after a batch.
    pub fn receive(&mut self, frame: &[u8]) -> RxOutcome {
        if self.get(RCTL) & RCTL_EN == 0 || frame.len() < frames::ETH_HDR || !self.accepts(&frame[..6]) {
            return RxOutcome::Dropped;
        }
        if frame.len() > 1518 && self.get(RCTL) & RCTL_LPE == 0 {
            return RxOutcome::Dropped;
        }
        let (sizes, split) = self.rx_buffers();
        let capacity: usize = sizes.iter().sum();
        // Packet-split descriptors take two 16-byte ring slots.
        let slots = if split { 2 } else { 1 };
        let mut r = self.ring(RDBAL);
        if capacity == 0 {
            return RxOutcome::Dropped;
        }
        // Short frames are padded; the CRC is only there if the driver did not ask to strip it.
        let crc = if self.get(RCTL) & RCTL_SECRC == 0 { 4 } else { 0 };
        let mut data = Cow::Borrowed(frame);
        if crc != 0 || data.len() < 60 {
            let len = data.len().max(60) + crc;
            data.to_mut().resize(len, 0);
        }
        let needed = data.len().div_ceil(capacity) as u32 * slots;
        if r.tail >= r.len {
            self.rx_starved = true;
            return RxOutcome::Full;
        }
        if r.head >= r.len {
            r.head = 0;
        }
        if needed >= r.len {
            return RxOutcome::Dropped;
        }
        let free = (r.tail + r.len - r.head) % r.len;
        if free < needed {
            self.rx_starved = true;
            self.count(RNBC, 1);
            return RxOutcome::Full;
        }

        let status = self.checksum_status(frame);
        let legacy = self.get(RFCTL) & RFCTL_EXTEN == 0;
        let mem = self.mem.clone();
        let mut chunks = data.chunks(capacity).peekable();
        while let Some(chunk) = chunks.next() {
            let at = r.base.wrapping_add(r.head as u64 * 16);
            let status = RXD_DD | if chunks.peek().is_none() { RXD_EOP | status } else { 0 };
            if !write_rx_descriptor(mem.as_ref(), at, chunk, &sizes, split, legacy, status) {
                log::debug!("e1000e: receive ring outside RAM at {at:#x}");
                return RxOutcome::Dropped;
            }
            r.head = (r.head + slots) % r.len;
        }
        self.set(RDBAL + 0x10, r.head);

        self.count(GPRC, 1);
        self.count(TPR, 1);
        self.count_bytes(GORCL, frame.len());
        self.count_bytes(TORL, frame.len());
        if frame[0] & 1 != 0 {
            self.count(if frame[..6] == [0xFF; 6] { BPRC } else { MPRC }, 1);
        }
        self.rx_causes |= if self.caps.msix_enabled() { ICR_RXQ0 } else { ICR_RXT0 };
        if !self.caps.msix_enabled() && free - needed < r.len >> (1 + (self.get(RCTL) >> 8 & 3)) {
            self.rx_causes |= ICR_RXDMT0;
        }
        RxOutcome::Delivered
    }

    /// Interrupts the guest for the frames delivered since the last call.
    pub fn finish_receive(&mut self) {
        let causes = std::mem::take(&mut self.rx_causes);
        if causes != 0 {
            self.raise(causes);
        }
    }

    // -------------------------------------------------------------- PCI

    /// Returns true if the worker thread has something to do.
    pub fn bar_write32(&mut self, bar: u8, offset: u64, v: u32) -> bool {
        match bar {
            BAR_REGS => return self.write(offset as u32, v),
            BAR_MSIX => {
                if let Some(e) = self.msix.get_mut((offset / 16) as usize) {
                    match offset % 16 {
                        0 => e.addr = e.addr & !0xFFFF_FFFF | (v & !3) as u64,
                        4 => e.addr = e.addr & 0xFFFF_FFFF | (v as u64) << 32,
                        8 => e.data = v,
                        _ => e.masked = v & 1 != 0,
                    }
                    self.flush_unmasked();
                }
            }
            _ => {}
        }
        false
    }

    pub fn bar_read32(&mut self, bar: u8, offset: u64) -> u32 {
        match bar {
            BAR_REGS => self.read(offset as u32),
            BAR_MSIX if offset == MSIX_PBA => {
                self.msix.iter().enumerate().fold(0, |a, (i, e)| a | (e.pending as u32) << i)
            }
            BAR_MSIX => self.msix.get((offset / 16) as usize).map_or(0, |e| match offset % 16 {
                0 => e.addr as u32,
                4 => (e.addr >> 32) as u32,
                8 => e.data,
                _ => e.masked as u32,
            }),
            _ => 0xFFFF_FFFF, // no flash fitted
        }
    }
}

/// Fills one receive descriptor and its buffers. False if the descriptor itself is not in RAM.
fn write_rx_descriptor(
    mem: &dyn GuestMemoryAccess,
    at: u64,
    data: &[u8],
    sizes: &[usize; 4],
    split: bool,
    legacy: bool,
    mut status: u32,
) -> bool {
    let buffers = if split { 4 } else { 1 };
    let mut desc = [0u8; 32];
    if mem.read_bytes(at, &mut desc[..buffers * 8]).is_err() {
        return false;
    }
    let mut lengths = [0u16; 4];
    let mut rest = data;
    for i in 0..buffers {
        let (part, tail) = rest.split_at(rest.len().min(sizes[i]));
        rest = tail;
        if part.is_empty() {
            continue;
        }
        let addr = u64::from_le_bytes(desc[i * 8..i * 8 + 8].try_into().unwrap());
        if mem.write_bytes(addr, part).is_err() {
            status |= if legacy { RXD_LEGACY_RXE } else { RXD_EXT_RXE };
        }
        lengths[i] = part.len() as u16;
    }
    // The dword with the status goes last: the driver polls its DD bit.
    let status = status.to_le_bytes();
    if legacy {
        // length, checksum | status, errors, VLAN
        let mut body = [0u8; 4];
        body[..2].copy_from_slice(&lengths[0].to_le_bytes());
        let ok = mem.write_bytes(at + 8, &body).is_ok();
        fence(Ordering::Release);
        return ok && mem.write_bytes(at + 12, &status).is_ok();
    }
    // RSS type/queue, RSS hash | status+errors | length, VLAN | (split) header status, lengths 1..3
    let mut ok = mem.write_bytes(at, &[0; 8]).is_ok();
    ok &= mem.write_u32(at.wrapping_add(12), lengths[0] as u32).is_ok();
    if split {
        let mut upper = [0u8; 16];
        for i in 1..4 {
            upper[i * 2..i * 2 + 2].copy_from_slice(&lengths[i].to_le_bytes());
        }
        ok &= mem.write_bytes(at.wrapping_add(16), &upper).is_ok();
    }
    fence(Ordering::Release);
    ok && mem.write_bytes(at.wrapping_add(8), &status).is_ok()
}

impl PciFunction for Core {
    fn ids(&self) -> PciIds {
        PciIds { vendor: 0x8086, device: 0x10D3, class: 0x02_00_00, revision: 0, subsystem_vendor: 0x8086, subsystem: 0 }
    }

    fn bars(&self) -> Vec<BarSpec> {
        let bar = |index, size| BarSpec { index, size, is_64bit: false, prefetchable: false };
        vec![bar(BAR_REGS, REGS_SIZE), bar(BAR_FLASH, REGS_SIZE), bar(BAR_MSIX, MSIX_SIZE)]
    }

    fn capabilities_pointer(&self) -> u8 {
        CAP_PM as u8
    }

    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        for (i, b) in data.iter_mut().enumerate() {
            *b = (offset as usize + i).checked_sub(0x40).and_then(|o| self.caps.bytes.get(o)).copied().unwrap_or(0);
        }
    }

    fn config_write(&mut self, offset: u16, data: &[u8]) {
        for (i, v) in data.iter().enumerate() {
            let Some(o) = (offset as usize + i).checked_sub(0x40).filter(|o| *o < 0xC0) else { continue };
            let w = self.caps.writable[o];
            self.caps.bytes[o] = self.caps.bytes[o] & !w | v & w;
        }
        self.flush_unmasked();
    }

    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        if data.len() == 8 && offset & 3 == 0 {
            let (lo, hi) = data.split_at_mut(4);
            lo.copy_from_slice(&self.bar_read32(bar, offset).to_le_bytes());
            hi.copy_from_slice(&self.bar_read32(bar, offset + 4).to_le_bytes());
            return;
        }
        from_u64((self.bar_read32(bar, offset & !3) >> ((offset & 3) * 8)) as u64, data);
    }

    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        let mut wake = false;
        // Registers are 32 bits wide; narrower writes are not supported by the chip either.
        if offset & 3 == 0 && data.len() >= 4 {
            wake = self.bar_write32(bar, offset, to_u64(&data[..4]) as u32);
            if data.len() == 8 {
                wake |= self.bar_write32(bar, offset + 4, to_u64(&data[4..]) as u32);
            }
        }
        self.wake |= wake;
    }
}

// ------------------------------------------------------------------- sharing with the worker thread

struct Shared {
    core: Mutex<Core>,
    /// Set by a vCPU before it wakes the worker, cleared by the worker before it looks for work:
    /// one wake-up covers any number of register writes in between.
    kicked: AtomicBool,
    waker: Arc<Waker>,
}

/// The device as seen by the PCI bus (one clone) and by the network worker (another).
#[derive(Clone)]
pub struct E1000e(Arc<Shared>);

impl E1000e {
    pub fn new(core: Core, waker: Arc<Waker>) -> Self {
        Self(Arc::new(Shared { core: Mutex::new(core), kicked: AtomicBool::new(false), waker }))
    }

    pub fn with_core<R>(&self, f: impl FnOnce(&mut Core) -> R) -> R {
        f(&mut self.0.core.lock().unwrap())
    }

    /// The worker calls this before looking for work.
    pub fn begin_work(&self) {
        self.0.kicked.store(false, Ordering::SeqCst);
    }
}

impl PciFunction for E1000e {
    fn ids(&self) -> PciIds {
        self.with_core(|c| c.ids())
    }
    fn bars(&self) -> Vec<BarSpec> {
        self.with_core(|c| c.bars())
    }
    fn capabilities_pointer(&self) -> u8 {
        self.with_core(|c| c.capabilities_pointer())
    }
    fn config_read(&mut self, offset: u16, data: &mut [u8]) {
        self.with_core(|c| c.config_read(offset, data))
    }
    fn config_write(&mut self, offset: u16, data: &[u8]) {
        self.with_core(|c| c.config_write(offset, data))
    }
    fn bar_read(&mut self, bar: u8, offset: u64, data: &mut [u8]) {
        self.with_core(|c| c.bar_read(bar, offset, data))
    }
    fn bar_write(&mut self, bar: u8, offset: u64, data: &[u8]) {
        let wake = self.with_core(|c| {
            c.bar_write(bar, offset, data);
            std::mem::take(&mut c.wake)
        });
        if wake && !self.0.kicked.swap(true, Ordering::SeqCst) {
            let _ = self.0.waker.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::UnsafeCell;

    const MAC: [u8; 6] = [0x02, 0x53, 0x56, 0x4D, 0x00, 0x01];
    const RAM: usize = 0x40_0000;
    const TX_RING: u64 = 0x1000;
    const RX_RING: u64 = 0x3000;
    const RX_BUFFERS: u64 = 0x10_0000;
    const DATA: u64 = 0x20_0000;

    struct Mem(UnsafeCell<Vec<u8>>);
    unsafe impl Sync for Mem {}
    impl GuestMemoryAccess for Mem {
        fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
            let v = unsafe { &mut *self.0.get() };
            let end = usize::try_from(gpa).ok()?.checked_add(len)?;
            (end <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
        }
    }

    #[derive(Default)]
    struct Irqs(Mutex<Vec<(u64, u32)>>);
    impl InterruptSink for Irqs {
        fn msi(&self, address: u64, data: u32) {
            self.0.lock().unwrap().push((address, data));
        }
        fn set_gsi(&self, _gsi: u32, _level: bool) {}
    }

    struct Rig {
        c: Core,
        mem: Arc<Mem>,
        irqs: Arc<Irqs>,
        tail: u32,
    }

    impl Rig {
        fn new(merge: bool) -> Self {
            let mem = Arc::new(Mem(UnsafeCell::new(vec![0; RAM])));
            let irqs = Arc::new(Irqs::default());
            let mut c = Core::new(MAC, mem.clone(), irqs.clone(), merge);
            for (reg, v) in [
                (TDBAL, TX_RING as u32),
                (TDBAL + 8, 16 * 64),
                (TCTL, TCTL_EN),
                (RDBAL, RX_RING as u32),
                (RDBAL + 8, 16 * 8),
                (RFCTL, RFCTL_EXTEN),
                (RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC),
            ] {
                c.write(reg, v);
            }
            Self { c, mem, irqs, tail: 0 }
        }

        fn msi(&mut self) {
            self.c.config_write(0xD4, &0xFEE0_0000u32.to_le_bytes());
            self.c.config_write(0xDC, &0x41u16.to_le_bytes());
            self.c.config_write(0xD2, &1u16.to_le_bytes());
        }

        fn msix(&mut self) {
            for v in 0..VECTORS as u64 {
                self.c.bar_write(BAR_MSIX, v * 16, &0xFEE0_0000u32.to_le_bytes());
                self.c.bar_write(BAR_MSIX, v * 16 + 8, &(0x50 + v as u32).to_le_bytes());
                self.c.bar_write(BAR_MSIX, v * 16 + 12, &0u32.to_le_bytes());
            }
            self.c.config_write(0xA2, &0x8000u16.to_le_bytes());
        }

        fn sent(&self) -> Vec<u32> {
            self.irqs.0.lock().unwrap().drain(..).map(|m| m.1).collect()
        }

        fn desc(&mut self, first: u64, lower: u32, upper: u32) {
            let at = TX_RING + self.tail as u64 * 16;
            self.mem.write_bytes(at, &first.to_le_bytes()).unwrap();
            self.mem.write_u32(at + 8, lower).unwrap();
            self.mem.write_u32(at + 12, upper).unwrap();
            self.tail = (self.tail + 1) % 64;
        }

        fn context(&mut self, o: &Offload) {
            let first = o.ipcss as u64
                | (o.ipcso as u64) << 8
                | (o.ipcse as u64) << 16
                | (o.tucss as u64) << 32
                | (o.tucso as u64) << 40
                | (o.tucse as u64) << 48;
            let cmd = TXD_DEXT | if o.tcp { TUCMD_TCP } else { 0 } | if o.ipv4 { TUCMD_IPV4 } else { 0 };
            self.desc(first, cmd, (o.hdr_len as u32) << 8 | (o.mss as u32) << 16);
        }

        fn send(&mut self) -> Vec<Vec<u8>> {
            assert!(self.c.write(TDT, self.tail));
            let mut out = Vec::new();
            while self.c.transmit(&mut out) {}
            out
        }

        fn rx_buffers(&mut self, n: u32) {
            for i in 0..8u64 {
                self.mem.write_bytes(RX_RING + i * 16, &(RX_BUFFERS + i * 0x1000).to_le_bytes()).unwrap();
            }
            self.c.write(RDT, n);
        }
    }

    const TCP4: Offload = Offload {
        ipcss: 14,
        ipcso: 24,
        ipcse: 33,
        tucss: 34,
        tucso: 50,
        tucse: 0,
        hdr_len: 54,
        mss: 1000,
        tcp: true,
        ipv4: true,
    };

    /// A TCP/IPv4 frame as a driver hands it over for offload: checksum seeded with the pseudo-header.
    fn tcp4(payload: usize, seed_len: bool) -> Vec<u8> {
        let mut f = vec![0u8; 54 + payload];
        f[..6].copy_from_slice(&[0x52, 0x55, 10, 0, 2, 2]);
        f[6..12].copy_from_slice(&MAC);
        f[12] = 8;
        f[14] = 0x45;
        put_be16(&mut f, 16, (40 + payload) as u16);
        put_be16(&mut f, 18, 0xFFFF); // identification, wraps on the second segment
        f[22] = 64;
        f[23] = PROTO_TCP;
        f[26..34].copy_from_slice(&[10, 0, 2, 15, 10, 0, 2, 2]);
        f[38..42].copy_from_slice(&0xFFFF_FF00u32.to_be_bytes());
        f[46] = 5 << 4;
        f[47] = 0x99; // CWR ACK PSH FIN
        for (i, b) in f[54..].iter_mut().enumerate() {
            *b = (i * 7) as u8;
        }
        let len = if seed_len { 20 + payload as u32 } else { 0 };
        let seed = !frames::csum_fold(sum16(&f[26..34]) + PROTO_TCP as u32 + len);
        put_be16(&mut f, 50, seed);
        f
    }

    fn assert_valid_tcp4(f: &[u8]) {
        let v = frames::parse_ipv4(f).expect("valid IPv4");
        assert_eq!(v.payload.len() + 34, f.len());
        assert_eq!(frames::csum_fold(sum16(&f[14..34])), 0, "IP checksum");
        let pseudo = sum16(&f[26..34]) + PROTO_TCP as u32 + v.payload.len() as u32;
        assert_eq!(frames::csum_fold(pseudo + sum16(v.payload)), 0, "TCP checksum");
    }

    #[test]
    fn sum16_matches_the_reference() {
        let d: Vec<u8> = (0..1503u32).map(|i| (i * 31 + 5) as u8).collect();
        for n in [0, 1, 2, 3, 4, 5, 20, 1500, 1501, 1503] {
            assert_eq!(frames::csum_fold(sum16(&d[..n])), frames::csum_fold(frames::csum_add(0, &d[..n])), "{n}");
        }
    }

    #[test]
    fn nvm_has_mac_and_checksum() {
        let mut r = Rig::new(false);
        let mut words = Vec::new();
        for a in 0..64u32 {
            r.c.write(EERD, a << 2 | EERW_START);
            let v = r.c.read(EERD);
            assert_ne!(v & EERW_DONE, 0);
            words.push((v >> 16) as u16);
        }
        assert_eq!(words.iter().fold(0u16, |a, b| a.wrapping_add(*b)), NVM_SUM);
        assert_eq!(words[..3], [0x5302, 0x4D56, 0x0100]);
        assert_eq!((r.c.read(RAL0), r.c.read(RAH0)), (0x4D56_5302, 0x8000_0100));
        assert_eq!(r.c.read(0x40), 0x4D56_5302); // alias
    }

    #[test]
    fn capability_list_is_well_formed() {
        let mut r = Rig::new(false);
        let mut at = r.c.capabilities_pointer() as u16;
        let mut ids = Vec::new();
        while at != 0 {
            let mut b = [0u8; 2];
            r.c.config_read(at, &mut b);
            ids.push(b[0]);
            at = b[1] as u16;
            assert!(ids.len() < 10);
        }
        assert_eq!(ids, [0x01, 0x05, 0x10, 0x11]);
        r.c.config_write(0xA0, &[0xFF; 12]);
        let mut b = [0u8; 12];
        r.c.config_read(0xA0, &mut b);
        assert_eq!(b, [0x11, 0, 4, 0xC0, 3, 0, 0, 0, 3, 0x20, 0, 0]);
    }

    #[test]
    fn phy_identity_and_autonegotiation() {
        let mut r = Rig::new(false);
        r.msi();
        r.c.write(IMS, ICR_LSC);
        let mut mdic = |v: u32| {
            r.c.write(MDIC, v);
            r.c.read(MDIC)
        };
        let read = |reg: u32| MDIC_OP_READ | 1 << 21 | reg << 16;
        assert_eq!(mdic(read(2)) & 0xFFFF, 0x0141);
        assert_eq!(mdic(read(3)) & 0xFFFF, 0x0CB1);
        assert_ne!(mdic(MDIC_OP_READ | 2 << 21 | 2 << 16) & MDIC_ERROR, 0);
        assert_eq!(mdic(read(1)) & 0x24, 0x24);
        mdic(MDIC_OP_WRITE | 1 << 21 | (BMCR_AUTONEG | BMCR_RESTART) as u32);
        assert_eq!(mdic(read(1)) & 0x24, 0);
        assert_eq!(r.c.read(STATUS) & STATUS_LU, 0);
        let due = r.c.run_timers().expect("negotiating");
        assert!(r.sent().is_empty());
        std::thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
        assert!(r.c.run_timers().is_none());
        assert_ne!(r.c.read(STATUS) & STATUS_LU, 0);
        assert_eq!(r.sent(), [0x41]);
        assert_eq!(r.c.read(ICR), ICR_LSC | ICR_ASSERTED);
        assert_eq!(r.c.read(ICR), 0);
    }

    #[test]
    fn legacy_transmit_with_checksum_and_msi() {
        let mut r = Rig::new(false);
        r.msi();
        r.c.write(IMS, ICR_TXDW);
        r.mem.write_bytes(DATA, &tcp4(100, true)).unwrap();
        r.desc(DATA, 40, 0); // first fragment
        r.desc(DATA + 40, 114 | TXD_EOP | TXD_RS | TXD_IC | 50 << 16, 34 << 8);
        let out = r.send();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 154);
        let v = frames::parse_ipv4(&out[0]).unwrap();
        let pseudo = sum16(&out[0][26..34]) + PROTO_TCP as u32 + v.payload.len() as u32;
        assert_eq!(frames::csum_fold(pseudo + sum16(v.payload)), 0);
        assert_eq!(r.mem.read_u32(TX_RING + 12).unwrap() & 1, 0, "no RS, no write-back");
        assert_eq!(r.mem.read_u32(TX_RING + 28).unwrap() & 1, 1);
        assert_eq!(r.c.read(TDBAL + 0x10), 2);
        assert_eq!(r.sent(), [0x41]);
        assert_eq!((r.c.read(GPTC), r.c.read(GPTC)), (1, 0));
    }

    #[test]
    fn data_descriptor_checksums_and_vlan_tag() {
        let mut r = Rig::new(false);
        r.mem.write_bytes(DATA, &tcp4(333, true)).unwrap();
        r.context(&TCP4);
        let data = TXD_DEXT | TXD_DTYP_DATA | TXD_EOP | TXD_RS;
        r.desc(DATA, 387 | data, 3 << 8);
        r.desc(DATA, 387 | data | TXD_VLE, 3 << 8 | 0x0123 << 16);
        let out = r.send();
        assert_valid_tcp4(&out[0]);
        assert_eq!(out[1][12..18], [0x81, 0x00, 0x01, 0x23, 0x08, 0x00]);
        assert_eq!(out[1].len(), out[0].len() + 4);
    }

    #[test]
    fn segmentation() {
        for (merge, payload, expected) in [(false, 3500, 4), (true, 3500, 1), (true, 0xFFFF - 40, 1), (true, 0xFFFF, 66)] {
            let mut r = Rig::new(merge);
            let source = tcp4(payload, false);
            r.mem.write_bytes(DATA, &source).unwrap();
            r.context(&TCP4);
            let data = TXD_DEXT | TXD_DTYP_DATA | TXD_TSE;
            r.desc(DATA, 54 | data, 3 << 8);
            r.desc(DATA + 54, payload as u32 | data | TXD_EOP | TXD_RS, 3 << 8);
            let out = r.send();
            assert_eq!(out.len(), expected);
            let mut seen = Vec::new();
            for (i, f) in out.iter().enumerate() {
                assert_valid_tcp4(f);
                assert_eq!(get_be16(f, 18), 0xFFFFu16.wrapping_add(i as u16));
                let seq = u32::from_be_bytes(f[38..42].try_into().unwrap());
                assert_eq!(seq, 0xFFFF_FF00u32.wrapping_add(seen.len() as u32));
                let flags = 0x10 | if i == 0 { 0x80 } else { 0 } | if i + 1 == out.len() { 0x09 } else { 0 };
                assert_eq!(f[47], flags);
                seen.extend_from_slice(&f[54..]);
            }
            assert!(seen == source[54..]);
        }
    }

    #[test]
    fn segmentation_ipv6() {
        let o = Offload { ipcss: 14, tucss: 54, tucso: 70, hdr_len: 74, mss: 500, tcp: true, ipv4: false, ..TCP4 };
        let mut p = vec![0u8; 74 + 1200];
        p[14] = 0x60;
        p[20] = PROTO_TCP;
        p[66] = 5 << 4;
        let seed = !frames::csum_fold(sum16(&p[22..54]) + PROTO_TCP as u32);
        put_be16(&mut p, 70, seed);
        let mut out = Vec::new();
        assert_eq!(segment(&p, &o, POPTS_TXSM, true, &mut out), 3);
        for f in &out {
            assert_eq!(get_be16(f, 18) as usize, f.len() - 54);
            let pseudo = sum16(&f[22..54]) + PROTO_TCP as u32 + (f.len() - 54) as u32;
            assert_eq!(frames::csum_fold(pseudo + sum16(&f[54..])), 0);
        }
    }

    #[test]
    fn receive_extended_filters_and_backpressure() {
        let mut r = Rig::new(false);
        r.msi();
        r.c.write(IMS, ICR_RXT0);
        let mut f = tcp4(10, true);
        f[..6].copy_from_slice(&MAC);
        assert_eq!(r.c.receive(&f), RxOutcome::Full);
        r.rx_buffers(2);
        assert_eq!(r.c.receive(&f), RxOutcome::Delivered);
        let mut other = f.clone();
        other[5] = 9;
        assert_eq!(r.c.receive(&other), RxOutcome::Dropped);
        other[..6].copy_from_slice(&[0x01, 0, 0x5E, 0, 0, 0xFB]);
        assert_eq!(r.c.receive(&other), RxOutcome::Dropped);
        // bits 47..36 of the address select the multicast table bit
        let hash = 0xFB00u32 >> 4 & 0xFFF;
        r.c.write(MTA + (hash >> 5) * 4, 1 << (hash & 31));
        assert_eq!(r.c.receive(&other), RxOutcome::Delivered);
        f[..6].copy_from_slice(&[0xFF; 6]);
        assert_eq!(r.c.receive(&f), RxOutcome::Full);
        assert!(r.c.write(RDT, 3), "adding buffers wakes the worker");
        assert_eq!(r.c.receive(&f), RxOutcome::Delivered);
        assert!(r.sent().is_empty());
        r.c.finish_receive();
        assert_eq!(r.sent(), [0x41]);

        assert_eq!(r.c.read(RDBAL + 0x10), 3);
        assert_eq!(r.mem.read_u32(RX_RING + 8).unwrap(), RXD_DD | RXD_EOP | RXD_IPCS | RXD_TCPCS);
        assert_eq!(r.mem.read_u32(RX_RING + 12).unwrap(), 64);
        let mut got = vec![0u8; 64];
        r.mem.read_bytes(RX_BUFFERS, &mut got).unwrap();
        assert_eq!(got[6..], f[6..]);

        r.c.write(RCTL, RCTL_EN | RCTL_UPE);
        r.c.write(RDT, 5);
        assert_eq!(r.c.receive(&[7u8; 20]), RxOutcome::Dropped, "multicast needs MPE");
        assert_eq!(r.c.receive(&[8u8; 20]), RxOutcome::Delivered);
        assert_eq!(r.mem.read_u32(RX_RING + 3 * 16 + 12).unwrap(), 64, "padded, CRC kept");
    }

    #[test]
    fn receive_legacy_across_descriptors_and_packet_split() {
        let mut r = Rig::new(false);
        r.c.write(RFCTL, 0);
        r.c.write(RCTL, RCTL_EN | RCTL_UPE | RCTL_SECRC | 3 << 16); // 256-byte buffers
        r.rx_buffers(7);
        let mut f = tcp4(500, true);
        f[..6].copy_from_slice(&MAC);
        assert_eq!(r.c.receive(&f), RxOutcome::Delivered);
        let status = |r: &Rig, i: u64| r.mem.read_u32(RX_RING + i * 16 + 12).unwrap();
        assert_eq!([status(&r, 0), status(&r, 1), status(&r, 2)], [1, 1, 0x63]);
        assert_eq!(r.mem.read_u16(RX_RING + 2 * 16 + 8).unwrap(), 554 - 512);
        let mut got = vec![0u8; 256];
        r.mem.read_bytes(RX_BUFFERS + 0x1000, &mut got).unwrap();
        assert_eq!(got, f[256..512]);

        let mut r = Rig::new(false);
        r.c.write(RCTL, RCTL_EN | RCTL_SECRC | RCTL_DTYP_PS);
        r.c.write(PSRCTL, 1 | 1 << 8);
        r.mem.write_bytes(RX_RING, &DATA.to_le_bytes()).unwrap();
        r.mem.write_bytes(RX_RING + 8, &(DATA + 0x1000).to_le_bytes()).unwrap();
        r.c.write(RDT, 1);
        assert_eq!(r.c.receive(&f), RxOutcome::Full, "a split descriptor is two slots");
        r.c.write(RDT, 2);
        assert_eq!(r.c.receive(&f), RxOutcome::Delivered);
        assert_eq!(r.c.read(RDBAL + 0x10), 2);
        assert_eq!(r.mem.read_u32(RX_RING + 12).unwrap(), 128);
        assert_eq!(r.mem.read_u16(RX_RING + 18).unwrap(), 554 - 128);
        let mut got = vec![0u8; 426];
        r.mem.read_bytes(DATA + 0x1000, &mut got).unwrap();
        assert_eq!(got, f[128..]);
    }

    #[test]
    fn msix_vectors_auto_clear_mask_and_pending() {
        let mut r = Rig::new(false);
        r.msix();
        // As Linux sets it up: rx -> 0, tx -> 1, other -> 2, rx and tx auto-clear.
        r.c.write(IVAR, 8 | 9 << 8 | 10 << 16 | IVAR_TX_EVERY_WB);
        r.c.write(EIAC, ICR_RXQ0 | ICR_TXQ0);
        r.c.write(IMS, ICR_RXQ0 | ICR_TXQ0 | ICR_OTHER | ICR_LSC);
        r.c.raise(ICR_RXQ0);
        assert_eq!(r.sent(), [0x50]);
        assert_eq!(r.c.read(IMS) & ICR_RXQ0, 0, "auto-masked");
        r.c.raise(ICR_RXQ0);
        assert!(r.sent().is_empty());
        r.c.write(IMS, ICR_RXQ0);
        assert_eq!(r.sent(), [0x50], "raised while masked, sent on unmask");
        r.c.raise(ICR_LSC);
        assert_eq!(r.sent(), [0x52]);
        assert_eq!(r.c.read(ICR), ICR_LSC | ICR_OTHER | ICR_ASSERTED);
        // A vector masked in the MSI-X table keeps its message until it is unmasked.
        r.c.bar_write(BAR_MSIX, 16 + 12, &1u32.to_le_bytes());
        r.desc(DATA, 60 | TXD_EOP, 0);
        r.send();
        assert!(r.sent().is_empty());
        assert_eq!(r.c.bar_read32(BAR_MSIX, MSIX_PBA), 2);
        r.c.bar_write(BAR_MSIX, 16 + 12, &0u32.to_le_bytes());
        assert_eq!(r.sent(), [0x51]);
    }

    #[test]
    fn interrupt_throttling_defers_but_never_loses() {
        let mut r = Rig::new(false);
        r.msi();
        r.c.write(ITR, 20_000_000 / 256); // 20 ms
        r.c.write(IMS, ICR_RXT0);
        r.c.raise(ICR_RXT0);
        r.c.read(ICR);
        r.c.raise(ICR_RXT0);
        assert_eq!(r.sent().len(), 1);
        let due = r.c.run_timers().expect("one deferred");
        std::thread::sleep(due.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
        assert!(r.c.run_timers().is_none());
        assert_eq!(r.sent().len(), 1);
    }

    #[test]
    fn hostile_rings_stop_quietly() {
        let mut r = Rig::new(false);
        let mut out = Vec::new();
        r.c.write(TDT, 0xFFFF); // tail outside the ring
        assert!(!r.c.transmit(&mut out));
        r.c.write(TDBAL + 4, 0xFFFF_FFFF); // ring outside RAM
        r.c.write(TDT, 5);
        assert!(!r.c.transmit(&mut out));
        r.c.write(TDBAL + 4, 0);
        // A buffer outside RAM loses that packet only.
        r.desc(u64::MAX - 10, 100 | TXD_EOP | TXD_RS, 0);
        r.desc(DATA, 100 | TXD_EOP | TXD_RS, 0);
        // Segmentation with an absurd context: 1-byte segments, header beyond the packet.
        let tso = TXD_DEXT | TXD_DTYP_DATA | TXD_TSE | TXD_EOP;
        r.context(&Offload { mss: 1, ..TCP4 });
        r.desc(DATA, 0xF_FFFF | tso, 0);
        r.desc(DATA, 60_000 | tso, 0);
        r.context(&Offload { tucss: 255, tucso: 255, ipcss: 255, hdr_len: 255, ..TCP4 });
        r.desc(DATA, 5000 | tso, 3 << 8);
        r.desc(DATA, 30 | TXD_DEXT | TXD_DTYP_DATA | TXD_EOP, 3 << 8);
        let out = r.send();
        assert_eq!(out.iter().map(|f| f.len()).collect::<Vec<_>>(), [100, 30]);
    }

    /// Random registers, descriptors and frames: nothing may panic or run away.
    #[test]
    fn fuzz() {
        let mut seed = 0x1234_5678_9ABC_DEFFu64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        const HOT: [u32; 24] = [
            CTRL, CTRL_EXT, MDIC, ICR, ICS, IMS, IMC, EIAC, IAM, IVAR, ITR, EITR, RCTL, TCTL, PSRCTL, RFCTL, TDBAL,
            TDBAL + 8, TDBAL + 0x10, TDT, RDBAL, RDBAL + 8, RDBAL + 0x10, RDT,
        ];
        let mut r = Rig::new(true);
        r.msix();
        let mut out = Vec::new();
        for round in 0..60_000u32 {
            for _ in 0..3 {
                let small = (rnd() as u32) >> (rnd() % 32);
                r.c.write(HOT[rnd() as usize % HOT.len()], small);
            }
            if round % 16 == 0 {
                r.c.write(RCTL, RCTL_EN | RCTL_UPE | RCTL_MPE | rnd() as u32 & 0x7B03_0C20);
                r.c.write(TCTL, TCTL_EN);
                r.c.write(TDBAL + 4, 0);
                r.c.write(RDBAL + 4, 0);
            }
            let (bar, off) = ([0, 1, 3][rnd() as usize % 3], rnd() % 0x4000);
            let len = [1, 2, 4, 8][rnd() as usize % 4];
            r.c.bar_read(bar, off, &mut [0u8; 8][..len]);
            if bar != 0 {
                r.c.bar_write(bar, off, &rnd().to_le_bytes()[..len]);
            }
            r.c.config_write(0x40 + (rnd() % 0xFC0) as u16, &rnd().to_le_bytes()[..4]);
            let ring = (r.c.get(TDBAL) as u64 + r.c.get(TDBAL + 0x10) as u64 * 16) % (RAM as u64 - 256);
            for i in 0..8 {
                let _ = r.mem.write_bytes(ring + i * 16, &(rnd() >> (rnd() % 64)).to_le_bytes());
                let _ = r.mem.write_bytes(ring + i * 16 + 8, &rnd().to_le_bytes());
            }
            r.c.transmit(&mut out);
            assert!(out.len() < TX_BATCH_FRAMES + MAX_TSO_SEGMENTS);
            out.clear();
            let frame = vec![rnd() as u8; (rnd() % 1600) as usize];
            r.c.receive(&frame);
            r.c.finish_receive();
            r.c.run_timers();
            r.sent();
        }
    }
}
