//! VM lifecycle state shared by devices and vCPU threads.

use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// ACPI S5 (soft power off).
    PowerOff,
    /// Reset via port 0xCF9 or triple fault handling.
    Reset,
    /// `isa-debug-exit` style exit; the value is the process exit code.
    DebugExit(i32),
    /// The host asked the VM to stop (Ctrl+C, GUI button...).
    HostRequest,
    Error(String),
}

/// First stop request wins; the VMM kicks every vCPU when it is set.
pub struct VmControl {
    reason: Mutex<Option<StopReason>>,
    on_stop: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Default for VmControl {
    fn default() -> Self {
        Self { reason: Mutex::new(None), on_stop: Mutex::new(None) }
    }
}

impl VmControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called by the VMM once the vCPUs exist, to interrupt them on stop.
    pub fn set_on_stop(&self, f: impl Fn() + Send + 'static) {
        *self.on_stop.lock().unwrap() = Some(Box::new(f));
    }

    pub fn request_stop(&self, reason: StopReason) {
        {
            let mut r = self.reason.lock().unwrap();
            if r.is_some() {
                return;
            }
            *r = Some(reason);
        }
        if let Some(f) = self.on_stop.lock().unwrap().as_ref() {
            f();
        }
    }

    pub fn stop_reason(&self) -> Option<StopReason> {
        self.reason.lock().unwrap().clone()
    }

    pub fn is_stopped(&self) -> bool {
        self.reason.lock().unwrap().is_some()
    }
}
