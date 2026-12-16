//! QEMU-compatible debug devices: `debugcon` (port 0x402) and `isa-debug-exit` (port 0x501).

use std::io::Write;
use std::sync::Arc;

use crate::{Device, StopReason, VmControl};

/// Bytes written to the port are appended to a host-side sink (log file or stderr).
pub struct DebugCon {
    out: Box<dyn Write + Send>,
}

impl DebugCon {
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self { out }
    }
}

impl Device for DebugCon {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        // QEMU returns 0xE9 so guests can detect the device.
        data.fill(0xE9);
    }
    fn write(&mut self, _offset: u64, data: &[u8]) {
        let _ = self.out.write_all(&data[..1]);
        if data[0] == b'\n' {
            let _ = self.out.flush();
        }
    }
}

pub struct DebugExit {
    control: Arc<VmControl>,
}

impl DebugExit {
    pub fn new(control: Arc<VmControl>) -> Self {
        Self { control }
    }
}

impl Device for DebugExit {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0xFF);
    }
    fn write(&mut self, _offset: u64, data: &[u8]) {
        let v = crate::bus::to_u64(data) as i32;
        self.control.request_stop(StopReason::DebugExit((v << 1) | 1));
    }
}
