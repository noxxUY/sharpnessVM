//! Interrupt delivery from devices to the interrupt controllers.

/// Implemented by the VMM (IOAPIC model + hypervisor injection).
pub trait InterruptSink: Send + Sync {
    /// Delivers an MSI / MSI-X message.
    fn msi(&self, address: u64, data: u32);
    /// Sets the level of an IOAPIC input (GSI).
    fn set_gsi(&self, gsi: u32, level: bool);
}
