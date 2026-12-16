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
