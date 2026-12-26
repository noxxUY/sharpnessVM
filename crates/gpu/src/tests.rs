//! Drives the worker thread with hand-made chains, on the 2D backend.

use std::cell::UnsafeCell;
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

use devices::display::{Display, Scanout};
use devices::mem::{GuestMemoryAccess, GuestMemoryExt};
use devices::virtio::QueueProcessor;
use devices::virtio::queue::{DescChain, Descriptor, Queue};

use crate::Completions;
use crate::proto::*;
use crate::screen::Screen;
use crate::worker::{Msg, Setup, run};

struct Ram(UnsafeCell<Vec<u8>>);
unsafe impl Send for Ram {}
unsafe impl Sync for Ram {}
impl GuestMemoryAccess for Ram {
    fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
        assert_ne!(gpa, BUG, "a stand-in for a bug in the renderer");
        let v = unsafe { &mut *self.0.get() };
        let end = usize::try_from(gpa).ok()?.checked_add(len)?;
        (end <= v.len()).then(|| unsafe { v.as_mut_ptr().add(gpa as usize) })
    }
}

struct NoBoot;
impl Display for NoBoot {
    fn generation(&self) -> u64 {
        0
    }
    fn scanout(&self) -> Option<Scanout> {
        None
    }
}

struct Rig {
    mem: Arc<Ram>,
    screen: Arc<Screen>,
    done: Completions,
    tx: Sender<Msg>,
    epoch: u64,
}

const REQ: u64 = 0x1000;
const RESP: u64 = 0x8000;
/// Touching this address panics.
const BUG: u64 = 0xBAD0_0000;

impl Rig {
    fn new() -> Self {
        let mem = Arc::new(Ram(UnsafeCell::new(vec![0; 1 << 20])));
        let screen = Arc::new(Screen::new(Arc::new(NoBoot)));
        let done: Completions = Default::default();
        let (tx, rx) = channel();
        let (itx, irx) = sync_channel(1);
        let s = Setup { mem: mem.clone(), screen: screen.clone(), done: done.clone(), resolution: (800, 600), accelerate: false };
        std::thread::spawn(move || run(s, rx, itx));
        assert!(irx.recv().unwrap().accelerator.is_none());
        Self { mem, screen, done, tx, epoch: 0 }
    }

    fn send(&self, queue: usize, ty: u32, body: &[u32]) -> (u32, u32) {
        let mut req = vec![ty, FLAG_FENCE, 7, 0, 0, 0];
        req.extend(body);
        let bytes: Vec<u8> = req.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.mem.write_bytes(REQ, &bytes).unwrap();
        self.mem.write_u32(RESP, 0).unwrap();
        let chain = DescChain {
            head: 3,
            descs: vec![
                Descriptor { addr: REQ, len: bytes.len() as u32, write: false },
                Descriptor { addr: RESP, len: 2048, write: true },
            ],
        };
        self.tx.send(Msg::Chain { queue, chain, epoch: self.epoch }).unwrap();
        let t = Instant::now();
        loop {
            if let Some((head, len)) = self.done[queue].lock().unwrap().pop() {
                assert_eq!(head, 3);
                return (self.mem.read_u32(RESP).unwrap(), len);
            }
            assert!(t.elapsed() < Duration::from_secs(5), "command {ty:#x} never completed");
            std::thread::yield_now();
        }
    }

    fn wait(&self, what: &str, f: impl Fn(&Screen) -> bool) {
        let t = Instant::now();
        while !f(&self.screen) {
            assert!(t.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::yield_now();
        }
    }
}

#[test]
fn shows_a_2d_resource() {
    let r = Rig::new();
    assert_eq!(r.send(0, CMD_GET_DISPLAY_INFO, &[]), (RESP_OK_DISPLAY_INFO, 408));
    assert_eq!((r.mem.read_u32(RESP + 32).unwrap(), r.mem.read_u32(RESP + 36).unwrap()), (800, 600));
    assert_eq!(r.mem.read_u64(RESP + 8).unwrap(), 7, "fence id is echoed");

    // R8G8B8A8 4x2, backing split in two pieces across a pixel.
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[1, 67, 4, 2]).0, RESP_OK_NODATA);
    let px: Vec<u8> = (0..32).collect();
    r.mem.write_bytes(0x20000, &px[..6]).unwrap();
    r.mem.write_bytes(0x30000, &px[6..]).unwrap();
    assert_eq!(r.send(0, CMD_RESOURCE_ATTACH_BACKING, &[1, 2, 0x20000, 0, 6, 0, 0x30000, 0, 26, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[0, 0, 4, 2, 0, 0, 1, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_SET_SCANOUT, &[0, 0, 4, 2, 0, 1]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_RESOURCE_FLUSH, &[0, 0, 4, 2, 1, 0]).0, RESP_OK_NODATA);
    r.wait("a frame is shown", |s| s.scanout().is_some());
    let mut out = Vec::new();
    assert!(r.screen.scanout().unwrap().copy_packed(&mut out));
    assert_eq!(out[..8], [2, 1, 0, 3, 6, 5, 4, 7]);
    assert_eq!(out[28..], [30, 29, 28, 31]);

    // Hardware cursor from the same resource, then hidden; signed position.
    assert_eq!(r.send(1, CMD_UPDATE_CURSOR, &[0, -5i32 as u32, 9, 0, 1, 2, 1, 0]).0, RESP_OK_NODATA);
    r.wait("cursor image", |s| s.cursor().is_some_and(|c| c.pixels.len() == 32));
    let c = r.screen.cursor().unwrap();
    assert_eq!((c.x, c.y, c.hot_x, c.hot_y, c.width), (-5, 9, 2, 1, 4));
    r.send(1, CMD_UPDATE_CURSOR, &[0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(r.screen.cursor().unwrap().pixels.is_empty());

    // Destroying what is on screen blanks it.
    assert_eq!(r.send(0, CMD_RESOURCE_UNREF, &[1, 0]).0, RESP_OK_NODATA);
    assert!(r.screen.scanout().is_none());
}

#[test]
fn bad_requests_get_errors() {
    let r = Rig::new();
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[0, 1, 4, 4]).0, RESP_ERR_INVALID_RESOURCE_ID);
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[1, 1, u32::MAX, u32::MAX]).0, RESP_ERR_INVALID_PARAMETER);
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[1, 1, 4]).0, RESP_ERR_INVALID_PARAMETER, "short body");
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[1, 1, 4, 4]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_SET_SCANOUT, &[1, 0, u32::MAX, 4, 0, 1]).0, RESP_ERR_INVALID_PARAMETER);
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[2, 0, 4, 1, 0, 0, 1, 0]).0, RESP_ERR_INVALID_PARAMETER);
    // More entries than the request holds; and memory outside RAM.
    assert_eq!(r.send(0, CMD_RESOURCE_ATTACH_BACKING, &[1, u32::MAX, 0, 0, 4, 0]).0, RESP_ERR_INVALID_PARAMETER);
    assert_eq!(r.send(0, CMD_RESOURCE_ATTACH_BACKING, &[1, 1, 0xFFFF_F000, 0, 64, 0]).0, RESP_ERR_INVALID_PARAMETER);
    // Backing shorter than the transfer, and an offset near the top of the address space.
    r.send(0, CMD_RESOURCE_ATTACH_BACKING, &[1, 1, 0x20000, 0, 8, 0]);
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[0, 0, 4, 4, 0, 0, 1, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[0, 0, 4, 4, u32::MAX, u32::MAX, 1, 0]).0, RESP_ERR_INVALID_PARAMETER);
    for cmd in [CMD_CTX_CREATE, CMD_SUBMIT_3D, CMD_RESOURCE_CREATE_3D, 0xDEAD] {
        assert!(r.send(0, cmd, &[0; 24]).0 >= RESP_ERR_UNSPEC, "3D is refused without a GPU");
    }
}

#[test]
fn requests_cut_inside_the_header_are_harmless() {
    let r = Rig::new();
    for queue in 0..2 {
        for len in 0..HDR_LEN as u32 {
            let ty = if queue == 0 { CMD_GET_DISPLAY_INFO } else { CMD_UPDATE_CURSOR };
            r.mem.write_u32(REQ, ty).unwrap();
            let chain = DescChain {
                head: 4,
                descs: vec![Descriptor { addr: REQ, len, write: false }, Descriptor { addr: RESP, len: 2048, write: true }],
            };
            r.tx.send(Msg::Chain { queue, chain, epoch: r.epoch }).unwrap();
            let t = Instant::now();
            while r.done[queue].lock().unwrap().pop().is_none() {
                assert!(t.elapsed() < Duration::from_secs(5), "{len} bytes on queue {queue} never completed");
                std::thread::yield_now();
            }
        }
    }
    // A panic would have left the device off.
    assert_eq!(r.send(0, CMD_GET_DISPLAY_INFO, &[]).0, RESP_OK_DISPLAY_INFO);
}

#[test]
fn request_snapshot_spans_odd_descriptor_lengths() {
    let r = Rig::new();
    let request: Vec<u8> = [CMD_GET_DISPLAY_INFO, 0, 0, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    r.mem.write_bytes(REQ, &request[..3]).unwrap();
    r.mem.write_bytes(REQ + 0x100, &request[3..10]).unwrap();
    r.mem.write_bytes(REQ + 0x200, &request[10..]).unwrap();
    let chain = DescChain {
        head: 11,
        descs: vec![
            Descriptor { addr: REQ, len: 3, write: false },
            Descriptor { addr: REQ + 0x100, len: 7, write: false },
            Descriptor { addr: REQ + 0x200, len: 14, write: false },
            Descriptor { addr: RESP, len: 2048, write: true },
        ],
    };
    r.tx.send(Msg::Chain { queue: 0, chain, epoch: r.epoch }).unwrap();
    let started = Instant::now();
    loop {
        if let Some((head, _)) = r.done[0].lock().unwrap().pop() {
            assert_eq!(head, 11);
            assert_eq!(r.mem.read_u32(RESP).unwrap(), RESP_OK_DISPLAY_INFO);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "split request never completed");
        std::thread::yield_now();
    }
}

fn start_one_pixel_scanout(r: &Rig) {
    assert_eq!(r.send(0, CMD_RESOURCE_CREATE_2D, &[1, 67, 1, 1]).0, RESP_OK_NODATA);
    r.mem.write_bytes(0x20000, &[0, 0, 0, 255]).unwrap();
    assert_eq!(r.send(0, CMD_RESOURCE_ATTACH_BACKING, &[1, 1, 0x20000, 0, 4, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[0, 0, 1, 1, 0, 0, 1, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_SET_SCANOUT, &[0, 0, 1, 1, 0, 1]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_RESOURCE_FLUSH, &[0, 0, 1, 1, 1, 0]).0, RESP_OK_NODATA);
    r.wait("initial scanout", |s| s.scanout().is_some());
}

fn flush_one_pixel(r: &Rig, value: u8) {
    r.mem.write_bytes(0x20000, &[value, 0, 0, 255]).unwrap();
    assert_eq!(r.send(0, CMD_TRANSFER_TO_HOST_2D, &[0, 0, 1, 1, 0, 0, 1, 0]).0, RESP_OK_NODATA);
    assert_eq!(r.send(0, CMD_RESOURCE_FLUSH, &[0, 0, 1, 1, 1, 0]).0, RESP_OK_NODATA);
}

#[test]
fn hidden_scanout_flushes_are_coalesced_and_the_last_frame_arrives() {
    let r = Rig::new();
    start_one_pixel_scanout(&r);
    let before = r.screen.frame().unwrap();
    let burst_started = Instant::now();
    std::thread::sleep(Duration::from_millis(120));
    for value in 1..=50 {
        flush_one_pixel(&r, value);
    }
    let elapsed_ms = burst_started.elapsed().as_millis() as u64;
    let after = r.screen.frame().unwrap();
    let published = after.saturating_sub(before);
    assert!(published <= 2 + elapsed_ms / 200, "published {published} frames during a {elapsed_ms} ms unwatched burst");
    assert!(published < 50, "published every frame during an unwatched burst");
    r.wait("the final hidden frame is published", |s| {
        let Some(scan) = s.scanout() else { return false };
        let mut out = Vec::new();
        scan.copy_packed(&mut out) && out[2] == 50
    });
}

#[test]
fn watched_scanout_publishes_flushes_promptly() {
    let r = Rig::new();
    start_one_pixel_scanout(&r);
    let screen = r.screen.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let thread_stop = stop.clone();
    let watcher = std::thread::spawn(move || {
        while !thread_stop.load(std::sync::atomic::Ordering::Relaxed) {
            screen.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    for value in 1..=10 {
        let started = Instant::now();
        flush_one_pixel(&r, value);
        r.wait("watched flush is published", |s| {
            let Some(scan) = s.scanout() else { return false };
            let mut out = Vec::new();
            scan.copy_packed(&mut out) && out[2] == value
        });
        assert!(started.elapsed() < Duration::from_secs(2), "watched flush took {:?}", started.elapsed());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    watcher.join().unwrap();
}

#[test]
fn chains_from_before_a_reset_are_dropped() {
    let mut r = Rig::new();
    let (ack, wait) = sync_channel(1);
    r.tx.send(Msg::Reset(ack)).unwrap();
    wait.recv().unwrap();
    let chain = DescChain { head: 9, descs: vec![Descriptor { addr: RESP, len: 64, write: true }] };
    r.tx.send(Msg::Chain { queue: 0, chain, epoch: 0 }).unwrap();
    r.epoch = 1;
    assert_eq!(r.send(0, CMD_GET_DISPLAY_INFO, &[]).0, RESP_OK_DISPLAY_INFO);
}

#[test]
fn after_an_internal_error_requests_still_come_back() {
    let r = Rig::new();
    let chain = DescChain { head: 5, descs: vec![Descriptor { addr: BUG, len: 24, write: false }] };
    r.tx.send(Msg::Chain { queue: 0, chain, epoch: 0 }).unwrap();
    let t = Instant::now();
    while r.done[0].lock().unwrap().pop() != Some((5, 0)) {
        assert!(t.elapsed() < Duration::from_secs(5), "the request that failed never came back");
        std::thread::yield_now();
    }
    assert_eq!(r.send(0, CMD_GET_DISPLAY_INFO, &[]), (0, 0));
    let (ack, wait) = sync_channel(1);
    r.tx.send(Msg::Reset(ack)).unwrap();
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[test]
fn a_driver_cannot_queue_more_than_its_ring() {
    let mem = Ram(UnsafeCell::new(vec![0; 1 << 16]));
    let (tx, rx) = channel();
    let done: Completions = Default::default();
    let gpu = crate::GpuQueue { index: 0, tx: tx.into(), done: done.clone(), epoch: Default::default(), in_flight: Default::default() };
    let mut q = Queue::new(8);
    (q.desc_table, q.avail_ring, q.used_ring, q.ready) = (0x1000, 0x2000, 0x3000, true);
    // The same descriptor over and over, without waiting for it.
    for i in 1..=10 {
        mem.write_u16(0x2002, i * 8).unwrap();
        gpu.process(&mut q, &mem);
    }
    assert_eq!(rx.try_iter().count(), 8);
    done[0].lock().unwrap().extend([(0, 0); 3]);
    gpu.process(&mut q, &mem);
    assert_eq!(mem.read_u16(0x3002).unwrap(), 3);
    mem.write_u16(0x2002, 12).unwrap();
    gpu.process(&mut q, &mem);
    assert_eq!(rx.try_iter().count(), 3);
}

/// Random commands with plausible numbers: each one is answered, and no panic turns the device off.
#[test]
fn hostile_commands_are_all_answered() {
    let r = Rig::new();
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) % n
    };
    let commands = [0x100, 0x101, 0x101, 0x102, 0x103, 0x103, 0x104, 0x105, 0x105, 0x106, 0x106, 0x107, 0x108, 0x109, 0x10A, 0x200, 0x204, 0x207, 0x300, 0x301];
    let mut worked = [0; 0x400];
    for _ in 0..4000 {
        let ty = commands[next(commands.len() as u64) as usize];
        let body: Vec<u32> = (0..next(24))
            .map(|_| match next(12) {
                0 => u32::MAX - next(4) as u32,
                1 => 1 << next(9),
                2 => next(1 << 32) as u32,
                3 | 4 => next(16) as u32 * 0x1000,
                5 => 67,
                _ => next(5) as u32,
            })
            .collect();
        let (answer, len) = r.send(if ty >= 0x300 { 1 } else { 0 }, ty, &body);
        assert!(answer >= RESP_OK_NODATA && len >= HDR_LEN as u32, "{ty:#x} {body:?}: {answer:#x}");
        worked[ty as usize] += u32::from(answer < RESP_ERR_UNSPEC);
    }
    for ty in [CMD_RESOURCE_CREATE_2D, CMD_SET_SCANOUT, CMD_RESOURCE_ATTACH_BACKING, CMD_TRANSFER_TO_HOST_2D] {
        assert!(worked[ty as usize] > 0, "{ty:#x} never worked");
    }
    r.screen.scanout();
}
