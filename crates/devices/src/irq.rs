//! Interrupt delivery from devices to the interrupt controllers.

/// Implemented by the VMM (IOAPIC model + hypervisor injection).
pub trait InterruptSink: Send + Sync {
    /// Delivers an MSI / MSI-X message.
    fn msi(&self, address: u64, data: u32);
    /// Sets the level of an IOAPIC input (GSI).
    fn set_gsi(&self, gsi: u32, level: bool);
}

/// Lets devices replace MMIO exits on a "notify" register with a host-side signal.
/// Implemented by the VMM on top of the hypervisor's doorbells.
pub trait DoorbellProvider: Send + Sync {
    /// Calls `on_ring` (on a host thread) after each guest write of `len` bytes to `gpa`.
    /// Returns None if doorbells are unavailable; the write then exits as usual.
    /// Dropping the guard disarms the doorbell.
    fn arm(&self, gpa: u64, len: u32, on_ring: Box<dyn Fn() + Send + Sync>) -> Option<Box<dyn Send>>;
}

/// Handler for guest MMIO writes on a fast path: `(offset within the range, data)`.
pub type FastWriteHandler = std::sync::Arc<dyn Fn(u64, &[u8]) + Send + Sync>;

/// Lets devices take guest writes to a GPA range straight from the vCPU thread,
/// without going through the MMIO bus and the PCI root (and their locks).
/// Implemented by the VMM; handlers run concurrently on any vCPU thread.
pub trait MmioFastPath: Send + Sync {
    /// Routes writes to `[gpa, gpa + len)` to `handler` until the returned guard is dropped.
    fn register_write(&self, gpa: u64, len: u64, handler: FastWriteHandler) -> Box<dyn Send>;
}
