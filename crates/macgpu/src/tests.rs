use std::cell::UnsafeCell;
use std::time::{Duration, Instant};

use super::*;

struct Memory(UnsafeCell<Vec<u8>>);
unsafe impl Sync for Memory {}
impl GuestMemoryAccess for Memory {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        let v = unsafe { &mut *self.0.get() };
        let end = usize::try_from(gpa).ok()?.checked_add(len)?;
        (end <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
    }
}

#[derive(Default)]
struct Interrupts(Mutex<u32>);
impl InterruptSink for Interrupts {
    fn msi(&self, _: u64, _: u32) {
        *self.0.lock().unwrap() += 1;
    }
    fn set_gsi(&self, _: u32, _: bool) {}
}

struct NoMemory;
impl MemoryMapper for NoMemory {
    fn map(&self, _: u64, _: *mut u8, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn unmap(&self, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
}

const ROOT_PAGE: u32 = 0x10;
const MAPPING: u32 = 0x20;
const START: u32 = 0x1000;

/// A driver: the root ring at page 0x20, 0x3000 bytes of which 0x2000 hold commands.
struct Driver {
    gpu: MacGpu,
    mem: Arc<Memory>,
    irq: Arc<Interrupts>,
    screen: Arc<dyn Display>,
    written: u32,
    stamp: u32,
}

impl Driver {
    fn new() -> Self {
        let (mem, irq) = (Arc::new(Memory(UnsafeCell::new(vec![0; 4 << 20]))), Arc::new(Interrupts::default()));
        let (gpu, screen) = MacGpu::new(mem.clone(), irq.clone(), Arc::new(NoMemory), (64, 32), None).unwrap();
        let mut d = Self { gpu, mem, irq, screen, written: 0, stamp: 0 };
        d.gpu.config_write(CAP_MSI + 2, &[1, 0]);
        for (at, v) in [(0x1034, 9), (0x101C, ROOT_PAGE), (0x1030, MAPPING), (0x1004, 0x3000), (0x1010, START), (0x1000, 1)] {
            d.set(at, v);
        }
        assert_eq!((d.get(0x1034), d.get(0x1000), d.get(0x103C)), (VERSION, 1, HEALTHY));
        d
    }
    fn set(&mut self, at: u64, v: u32) {
        self.gpu.bar_write(0, at, &v.to_le_bytes());
    }
    fn get(&mut self, at: u64) -> u32 {
        let mut b = [0; 4];
        self.gpu.bar_read(0, at, &mut b);
        u32::from_le_bytes(b)
    }
    fn put(&self, at: u64, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.mem.write_bytes(at, &bytes).unwrap();
    }
    fn slot(&self, slot: u64) -> u32 {
        self.mem.read_u32(u64::from(MAPPING) * PAGE + 4 * slot).unwrap()
    }
    fn wait(&self, slot: u64, stamp: u32) {
        let start = Instant::now();
        while self.slot(slot) != stamp {
            assert!(start.elapsed() < Duration::from_secs(10), "stamp {stamp} never came");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn command(&mut self, opcode: u32, payload: &[u32]) -> Vec<u32> {
        self.stamp += 1;
        [&[opcode, 12 + 4 * payload.len() as u32, self.stamp], payload].concat()
    }
    /// Sends a command on the root ring and waits for its stamp.
    fn root(&mut self, opcode: u32, payload: &[u32]) {
        for w in self.command(opcode, payload) {
            self.put(u64::from(MAPPING) * PAGE + u64::from(START + self.written % 0x2000), &[w]);
            self.written += 4;
        }
        self.set(0x1008, self.written);
        self.wait(0, self.stamp);
        assert_eq!(self.get(0x100C), self.written);
    }
    /// The kernel's task: a table of one level at page 0x40, so that address and page number are the same.
    fn kernel(&mut self) {
        let entries: Vec<u32> = (0..1024).collect();
        self.put(0x40 * PAGE, &entries);
        self.put(0x41 * PAGE, &[0x40, 1, 0x42 << 12, 0, 12 * 8, 0, 0, 0, 0, 0]);
        self.root(56, &[1, 4 << 20, 0, 0x41]);
        assert_eq!(self.mem.read_u32(u64::from(ROOT_PAGE) * PAGE).unwrap(), 0x41);
    }
}

#[test]
fn describes_itself_and_the_ring_wraps() {
    let mut d = Driver::new();
    for _ in 0..600 {
        d.root(58, &[100, 100, 0x50]);
    }
    let pairs: Vec<u32> = (0..60).map(|i| d.mem.read_u32(0x50 * PAGE + 4 * i).unwrap()).collect();
    assert!(pairs.chunks(2).any(|p| p == [18, 0x2_0007]));
    assert!(pairs.chunks(2).any(|p| p == [0, 0]));
    assert!(d.get(0x1018) & 1 != 0);
    assert_eq!(d.get(0x1018), 0);
    assert!(*d.irq.0.lock().unwrap() >= 600);
}

#[test]
fn a_child_ring_waits_for_its_barrier() {
    let mut d = Driver::new();
    let node = u64::from(ROOT_PAGE) * PAGE + 0x400 + 0x14 * 2;
    d.put(0x61 * PAGE, &[0x70, 0x65, 0]);
    d.put(node, &[0, 9, 9, 3, 0x61]);
    d.root(48, &[3]);
    let base = d.stamp;
    // A no-op that waits until slot 0 reaches the stamp after the next one.
    d.put(0x70 * PAGE, &[30 | 1 << 16, 20, 77, 0, base + 2]);
    d.put(node, &[20]);
    d.set(0x1020, 3);
    d.root(30, &[]);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(d.slot(3), 0);
    d.root(30, &[]);
    d.wait(3, 77);
    assert_eq!(d.mem.read_u32(node + 4).unwrap(), 20);
    // Without its rings the device leaves the memory alone.
    d.set(0x1000, 0);
    d.put(u64::from(MAPPING) * PAGE, &[5]);
    d.set(0x1008, d.written + 12);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!((d.slot(0), d.get(0x1000)), (5, 0));
}

#[test]
fn connects_the_display_and_shows_a_surface() {
    let mut d = Driver::new();
    d.kernel();
    let page = 0x80 * PAGE;
    d.put(page + 0x104, &[0xC]);
    d.root(1, &[0, 0x80]);
    assert_eq!(d.mem.read_u32(u64::from(ROOT_PAGE) * PAGE + 0x900).unwrap(), 0x80);
    assert_eq!(d.mem.read_u32(page + 0x100).unwrap(), 4);
    assert_eq!(d.mem.read_u32(page + 0x210).unwrap(), 64 | 32 << 16);
    assert_eq!(d.get(0x1014), 1);
    d.root(2, &[0, 1]);
    // Object 2 is a surface of 64x32 with rows of 512 bytes, at page 0x90.
    d.put(0x42 * PAGE + 24, &[4 | 0x24 << 8, 0x43 << 12, 0]);
    d.put(0x43 * PAGE, &[0x4000, 0, 0x90, u32::from_le_bytes(*b"BGRA"), 1, 0, 64, 32, 512 | 4 << 24]);
    d.put(0x90 * PAGE + 512 + 4, &[0xFF11_2233]);
    d.root(6, &[0, 2, 0]);
    let mut picture = Vec::new();
    assert!(d.screen.scanout().unwrap().copy_packed(&mut picture));
    assert_eq!(picture.len(), 64 * 32 * 4);
    assert_eq!(u32_at(&picture, 64 * 4 + 4), 0xFF11_2233);
    assert_eq!(d.screen.frame(), Some(1));
}
