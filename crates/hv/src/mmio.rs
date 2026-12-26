//! Decoding of the instruction that caused an MMIO exit.
//!
//! WHP hands us the faulting instruction bytes; we decode them with `iced-x86` and
//! support the forms compilers emit for volatile device accesses: `mov` (load, store,
//! store immediate), `movzx` and `movsx`/`movsxd`; and the `movs`/`stos` of block copies.

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Reg(Register),
    Imm(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmioOp {
    /// Read `size` bytes from memory into `dst`, zero- or sign-extending.
    Load { dst: Register, size: u8, sign_extend: bool },
    /// Write `size` bytes from `src` to memory.
    Store { src: Source, size: u8 },
    /// `movs`: one element from `[rsi]` to `[rdi]`; one of the two is the device.
    Copy { size: u8, rep: bool },
    /// `stos`: one element of the accumulator to `[rdi]`.
    Fill { size: u8, rep: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    pub op: MmioOp,
    pub len: u8,
}

pub fn decode(bytes: &[u8], bitness: u32, rip: u64) -> Result<Decoded, String> {
    let mut decoder = Decoder::with_ip(bitness, bytes, rip, DecoderOptions::NONE);
    let ins = decoder.decode();
    if ins.is_invalid() {
        return Err(format!("undecodable MMIO instruction {bytes:02x?}"));
    }
    let mem_size = ins.memory_size().size() as u8;
    let len = ins.len() as u8;
    let rep = ins.has_rep_prefix() || ins.has_repne_prefix();
    let flat = bitness == 64 && ins.segment_prefix() == Register::None;
    let mem_index = (0..ins.op_count()).find(|&i| ins.op_kind(i) == OpKind::Memory);
    let op = match (ins.mnemonic(), mem_index) {
        (Mnemonic::Mov, Some(0)) => {
            let src = match ins.op_kind(1) {
                OpKind::Register => Source::Reg(ins.op_register(1)),
                OpKind::Immediate8
                | OpKind::Immediate16
                | OpKind::Immediate32
                | OpKind::Immediate8to32
                | OpKind::Immediate32to64
                | OpKind::Immediate64 => Source::Imm(ins.immediate(1)),
                k => return Err(format!("mov store with operand kind {k:?}")),
            };
            MmioOp::Store { src, size: mem_size }
        }
        (Mnemonic::Mov, Some(1)) => MmioOp::Load { dst: ins.op_register(0), size: mem_size, sign_extend: false },
        (Mnemonic::Movzx, Some(1)) => MmioOp::Load { dst: ins.op_register(0), size: mem_size, sign_extend: false },
        (Mnemonic::Movsx | Mnemonic::Movsxd, Some(1)) => {
            MmioOp::Load { dst: ins.op_register(0), size: mem_size, sign_extend: true }
        }
        // The register that counts and points must be the 64-bit one (no address size prefix).
        (Mnemonic::Movsb | Mnemonic::Movsw | Mnemonic::Movsd | Mnemonic::Movsq, None)
            if flat && ins.op_kind(0) == OpKind::MemoryESRDI && ins.op_kind(1) == OpKind::MemorySegRSI =>
        {
            MmioOp::Copy { size: mem_size, rep }
        }
        (Mnemonic::Stosb | Mnemonic::Stosw | Mnemonic::Stosd | Mnemonic::Stosq, None)
            if flat && ins.op_kind(0) == OpKind::MemoryESRDI =>
        {
            MmioOp::Fill { size: mem_size, rep }
        }
        _ => return Err(format!("unsupported MMIO instruction {:?} ({bytes:02x?})", ins.mnemonic())),
    };
    Ok(Decoded { op, len })
}

/// True for the legacy high-byte registers AH/CH/DH/BH.
pub fn is_high_byte(reg: Register) -> bool {
    matches!(reg, Register::AH | Register::CH | Register::DH | Register::BH)
}

/// Merges `value` into the old 64-bit contents of `reg`'s full register following x86 rules:
/// 32-bit writes zero the upper half, 8/16-bit writes preserve the rest.
pub fn merge_register(reg: Register, old: u64, value: u64) -> u64 {
    match reg.size() {
        8 => value,
        4 => value & 0xFFFF_FFFF,
        2 => (old & !0xFFFF) | (value & 0xFFFF),
        1 if is_high_byte(reg) => (old & !0xFF00) | ((value & 0xFF) << 8),
        1 => (old & !0xFF) | (value & 0xFF),
        _ => value,
    }
}

/// Extracts the bits of `reg` out of its full 64-bit register value.
pub fn read_register(reg: Register, full: u64) -> u64 {
    match reg.size() {
        8 => full,
        4 => full & 0xFFFF_FFFF,
        2 => full & 0xFFFF,
        1 if is_high_byte(reg) => (full >> 8) & 0xFF,
        1 => full & 0xFF,
        _ => full,
    }
}

/// Zero- or sign-extends a `size`-byte value to 64 bits.
pub fn extend(value: u64, size: u8, sign: bool) -> u64 {
    let bits = size as u32 * 8;
    if bits >= 64 {
        return value;
    }
    let masked = value & ((1u64 << bits) - 1);
    if sign && (masked >> (bits - 1)) & 1 == 1 { masked | !((1u64 << bits) - 1) } else { masked }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_common_forms() {
        // mov dword [rax], ecx
        let d = decode(&[0x89, 0x08], 64, 0).unwrap();
        assert_eq!(d, Decoded { op: MmioOp::Store { src: Source::Reg(Register::ECX), size: 4 }, len: 2 });
        // mov eax, dword [rdi+0x14]
        let d = decode(&[0x8b, 0x47, 0x14], 64, 0).unwrap();
        assert_eq!(d.op, MmioOp::Load { dst: Register::EAX, size: 4, sign_extend: false });
        // movzx eax, word [rdx]
        let d = decode(&[0x0f, 0xb7, 0x02], 64, 0).unwrap();
        assert_eq!(d.op, MmioOp::Load { dst: Register::EAX, size: 2, sign_extend: false });
        // mov byte [rax], 0x5a
        let d = decode(&[0xc6, 0x00, 0x5a], 64, 0).unwrap();
        assert_eq!(d.op, MmioOp::Store { src: Source::Imm(0x5a), size: 1 });
        // mov qword [rax], -1 (imm32 sign-extended)
        let d = decode(&[0x48, 0xc7, 0x00, 0xff, 0xff, 0xff, 0xff], 64, 0).unwrap();
        assert_eq!(d.op, MmioOp::Store { src: Source::Imm(u64::MAX), size: 8 });
        // rep movsd; movsq; rep stosb; and rep movsd with 32-bit pointers, which is not supported
        assert_eq!(decode(&[0xf3, 0xa5], 64, 0).unwrap(), Decoded { op: MmioOp::Copy { size: 4, rep: true }, len: 2 });
        assert_eq!(decode(&[0x48, 0xa5], 64, 0).unwrap().op, MmioOp::Copy { size: 8, rep: false });
        assert_eq!(decode(&[0xf3, 0xaa], 64, 0).unwrap().op, MmioOp::Fill { size: 1, rep: true });
        assert!(decode(&[0x67, 0xf3, 0xa5], 64, 0).is_err());
    }

    #[test]
    fn register_merging() {
        assert_eq!(merge_register(Register::AL, 0x1122_3344_5566_7788, 0xAA), 0x1122_3344_5566_77AA);
        assert_eq!(merge_register(Register::AX, 0x1122_3344_5566_7788, 0xAABB), 0x1122_3344_5566_AABB);
        assert_eq!(merge_register(Register::EAX, u64::MAX, 0x1234), 0x1234);
        assert_eq!(merge_register(Register::RAX, u64::MAX, 0x1234), 0x1234);
        assert_eq!(merge_register(Register::AX, 0xFFFF_FFFF_FFFF_0000, 0x1234), 0xFFFF_FFFF_FFFF_1234);
        assert_eq!(merge_register(Register::AH, 0x1111, 0x22), 0x2211);
        assert_eq!(read_register(Register::BH, 0xABCD), 0xAB);
        assert_eq!(extend(0x80, 1, true), u64::MAX - 0x7F);
        assert_eq!(extend(0x80, 1, false), 0x80);
    }
}
