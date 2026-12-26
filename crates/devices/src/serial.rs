//! 16550A UART (COM1). Output goes to a host sink; input is queued through [`SerialInput`].

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};

use crate::Device;

const IER_RDA: u8 = 0x01;
const IER_THRE: u8 = 0x02;
const LCR_DLAB: u8 = 0x80;
const LSR_DR: u8 = 0x01;
const LSR_THRE: u8 = 0x20;
const LSR_TEMT: u8 = 0x40;
const MCR_LOOP: u8 = 0x10;

/// Called with the new level of the UART's interrupt line.
pub type IrqFn = Box<dyn Fn(bool) + Send>;

struct Shared {
    rx: VecDeque<u8>,
    /// Set by the input side when bytes arrive, so the device can raise its IRQ.
    notify: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Host-side handle to type into the guest's serial port.
#[derive(Clone)]
pub struct SerialInput(Arc<Mutex<Shared>>);

impl SerialInput {
    pub fn push(&self, bytes: &[u8]) {
        // Call the notifier without holding the queue lock: it re-enters the device.
        let notify = {
            let mut s = self.0.lock().unwrap();
            s.rx.extend(bytes);
            s.notify.clone()
        };
        if let Some(f) = notify {
            f();
        }
    }
}

pub struct Serial {
    out: Box<dyn Write + Send>,
    shared: Arc<Mutex<Shared>>,
    irq: Option<IrqFn>,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    dll: u8,
    dlm: u8,
    fcr: u8,
    thre_pending: bool,
    irq_level: bool,
}

impl Serial {
    pub fn new(out: Box<dyn Write + Send>) -> (Self, SerialInput) {
        let shared = Arc::new(Mutex::new(Shared { rx: VecDeque::new(), notify: None }));
        let dev = Self {
            out,
            shared: shared.clone(),
            irq: None,
            ier: 0,
            lcr: 0x03,
            mcr: 0x08,
            scr: 0,
            dll: 0x01,
            dlm: 0,
            fcr: 0,
            thre_pending: false,
            irq_level: false,
        };
        (dev, SerialInput(shared))
    }

    /// Wires the interrupt line. `notify` is invoked (from the input thread) when new
    /// input arrives; it should re-evaluate the line by calling [`Serial::update_irq`].
    pub fn set_irq(&mut self, irq: IrqFn) {
        self.irq = Some(irq);
    }

    pub fn set_input_notify(&self, f: impl Fn() + Send + Sync + 'static) {
        self.shared.lock().unwrap().notify = Some(Arc::new(f));
    }

    fn rx_ready(&self) -> bool {
        !self.shared.lock().unwrap().rx.is_empty()
    }

    fn iir(&self) -> u8 {
        let fifo = if self.fcr & 1 != 0 { 0xC0 } else { 0 };
        let id = if self.ier & IER_RDA != 0 && self.rx_ready() {
            0x04
        } else if self.ier & IER_THRE != 0 && self.thre_pending {
            0x02
        } else {
            0x01
        };
        fifo | id
    }

    pub fn update_irq(&mut self) {
        let level = self.iir() & 1 == 0;
        if level != self.irq_level {
            self.irq_level = level;
            if let Some(irq) = &self.irq {
                irq(level);
            }
        }
    }
}

impl Device for Serial {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let dlab = self.lcr & LCR_DLAB != 0;
        let v = match offset {
            0 if dlab => self.dll,
            0 => self.shared.lock().unwrap().rx.pop_front().unwrap_or(0),
            1 if dlab => self.dlm,
            1 => self.ier,
            2 => {
                let v = self.iir();
                if v & 0x0F == 0x02 {
                    self.thre_pending = false;
                }
                v
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => LSR_THRE | LSR_TEMT | if self.rx_ready() { LSR_DR } else { 0 },
            // CTS, DSR, DCD asserted (or loopback of MCR bits).
            6 if self.mcr & MCR_LOOP != 0 => (self.mcr & 0x0F) << 4,
            6 => 0xB0,
            7 => self.scr,
            _ => 0,
        };
        data.fill(0);
        data[0] = v;
        self.update_irq();
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let v = data[0];
        let dlab = self.lcr & LCR_DLAB != 0;
        match offset {
            0 if dlab => self.dll = v,
            0 => {
                if self.mcr & MCR_LOOP != 0 {
                    let mut s = self.shared.lock().unwrap();
                    if s.rx.len() < 4096 {
                        s.rx.push_back(v);
                    }
                } else {
                    let _ = self.out.write_all(&[v]);
                    let _ = self.out.flush();
                }
                self.thre_pending = true;
            }
            1 if dlab => self.dlm = v,
            1 => {
                // Enabling THRE interrupts raises one immediately (the holding register is empty).
                if v & IER_THRE != 0 && self.ier & IER_THRE == 0 {
                    self.thre_pending = true;
                }
                self.ier = v & 0x0F;
            }
            2 => {
                self.fcr = v;
                if v & 0x02 != 0 {
                    self.shared.lock().unwrap().rx.clear();
                }
            }
            3 => self.lcr = v,
            4 => self.mcr = v & 0x1F,
            7 => self.scr = v,
            _ => {}
        }
        self.update_irq();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn tx_rx_and_irq() {
        let sink = Sink::default();
        let (mut s, input) = Serial::new(Box::new(sink.clone()));
        let level = Arc::new(Mutex::new(false));
        let l2 = level.clone();
        s.set_irq(Box::new(move |v| *l2.lock().unwrap() = v));
        s.write(0, b"h");
        assert_eq!(&*sink.0.lock().unwrap(), b"h");
        let mut b = [0u8];
        s.read(5, &mut b);
        assert_eq!(b[0] & LSR_DR, 0);
        input.push(b"x");
        s.write(1, &[IER_RDA]);
        assert!(*level.lock().unwrap());
        s.read(5, &mut b);
        assert_eq!(b[0] & LSR_DR, LSR_DR);
        s.read(0, &mut b);
        assert_eq!(b[0], b'x');
        assert!(!*level.lock().unwrap());
    }
}
