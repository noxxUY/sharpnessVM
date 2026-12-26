//! End-to-end: a hand-assembled 64 KiB real-mode ROM prints over COM1 and exits via 0x501.
//! Needs Windows Hypervisor Platform; skipped (passes) when it is not available.

use std::io::Write;
use std::sync::{Arc, Mutex};

use devices::StopReason;
use hv::whp::Whp;
use vmm::{Machine, MachineConfig};

/// WHP partitions are created and torn down one at a time here: concurrent tests trip over each other.
static WHP_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn hello_rom() -> Vec<u8> {
    let mut rom = vec![0xF4u8; 64 * 1024]; // hlt everywhere
    let code: &[u8] = &[
        0xBA, 0xF8, 0x03, // mov dx, 0x3f8
        0xBE, 0x20, 0x00, // mov si, 0x20
        0x2E, 0x8A, 0x04, // mov al, cs:[si]
        0x84, 0xC0, //       test al, al
        0x74, 0x04, //       jz done
        0xEE, //             out dx, al
        0x46, //             inc si
        0xEB, 0xF5, //       jmp loop
        0xBA, 0x01, 0x05, // done: mov dx, 0x501
        0xB0, 0x00, //       mov al, 0   -> exit code 1
        0xEE, //             out dx, al
        0xF4, //             hlt
    ];
    rom[..code.len()].copy_from_slice(code);
    let msg = b"hola desde SharpnessVM\n\0";
    rom[0x20..0x20 + msg.len()].copy_from_slice(msg);
    rom[0xFFF0..0xFFF3].copy_from_slice(&[0xE9, 0x0D, 0x00]); // jmp near 0x0000
    rom
}

#[test]
fn real_mode_rom_prints_and_exits() {
    let _lock = WHP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(whp) = Whp::new() else {
        eprintln!("WHP not available, skipping");
        return;
    };
    let out = Sink::default();
    let machine = Machine::new(
        &whp,
        MachineConfig {
            mem_bytes: 128 << 20,
            cpus: 1,
            firmware: hello_rom(),
            serial_out: Box::new(out.clone()),
            debugcon_out: Box::new(std::io::sink()),
            boot_timeout_ms: None,
            disks: vec![],
            doorbells: false,
            enlightenments: false,
        nested: false,
            net: None,
            display: false,
            resolution: None,
            gpu: false,
            sound: None,
        },
    )
    .unwrap();
    assert_eq!(machine.run(), StopReason::DebugExit(1));
    assert_eq!(String::from_utf8_lossy(&out.0.lock().unwrap()), "hola desde SharpnessVM\n");
}

fn config(display: bool, resolution: Option<(u32, u32)>) -> MachineConfig {
    MachineConfig {
        mem_bytes: 128 << 20,
        cpus: 1,
        firmware: hello_rom(),
        serial_out: Box::new(Sink::default()),
        debugcon_out: Box::new(std::io::sink()),
        boot_timeout_ms: None,
        disks: vec![],
        doorbells: false,
        enlightenments: false,
        nested: false,
        net: None,
        display,
        resolution,
        gpu: false,
            sound: None,
    }
}

#[test]
fn bad_resolutions_are_refused_before_the_vm_is_built() {
    let _lock = WHP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(whp) = Whp::new() else {
        eprintln!("WHP not available, skipping");
        return;
    };
    for bad in [(100, 100), (1283, 720), (3840, 2160), (0, 0)] {
        assert!(Machine::new(&whp, config(true, Some(bad))).is_err(), "{bad:?} must be refused");
    }
    // Without a display the size does not matter; with one, the sizes in the supported list build.
    assert!(Machine::new(&whp, config(false, Some((100, 100)))).is_ok());
    for ok in [(800, 600), (1280, 720), (1280, 1024), (1920, 1080)] {
        assert!(Machine::new(&whp, config(true, Some(ok))).is_ok(), "{ok:?} must be accepted");
    }
}

/// A reset builds the next machine while the console, the screen and the pointer of the last one are still in use.
#[test]
fn handles_of_a_finished_vm_do_not_block_the_next_one() {
    let _lock = WHP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(whp) = Whp::new() else {
        eprintln!("WHP not available, skipping");
        return;
    };
    let mut kept = Vec::new();
    for _ in 0..3 {
        let machine = Machine::new(&whp, config(true, None)).unwrap();
        kept.push((machine.control(), machine.display(), machine.pointer_input(), machine.ps2_input(), machine.serial_input()));
        assert_eq!(machine.run(), StopReason::DebugExit(1));
    }
}
