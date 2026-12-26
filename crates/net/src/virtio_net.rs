use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use devices::mem::{GuestMemoryAccess, GuestMemoryExt};
use devices::virtio::queue::Queue;
use devices::virtio::{VIRTIO_F_RING_INDIRECT_DESC, VIRTIO_F_VERSION_1, VirtioDevice};

const F_MAC: u64 = 1 << 5;
const F_STATUS: u64 = 1 << 16;
const STATUS_LINK_UP: u16 = 1;
const NET_HDR_LEN: usize = 12;
/// Longest frame taken from the guest: Ethernet header, VLAN tag and 1500 bytes. No segmentation offload is offered.
const MAX_FRAME: usize = 1518;

/// Link used by the device to deliver transmitted frames to a backend.
pub trait FrameBackend: Send + Sync {
    fn send_frame(&self, frame: Vec<u8>);
}

/// Queue-backed frame handoff. Host RX frames can be enqueued from any thread;
/// they are copied to guest buffers on the next queue notification.
pub struct VirtioNet {
    mac: [u8; 6],
    backend: Arc<dyn FrameBackend>,
    rx: Arc<Mutex<VecDeque<Vec<u8>>>>,
}

impl VirtioNet {
    pub fn new(mac: [u8; 6], backend: Arc<dyn FrameBackend>) -> Self {
        Self { mac, backend, rx: Arc::new(Mutex::new(VecDeque::new())) }
    }

    pub fn default_mac() -> [u8; 6] { [0x02, 0x53, 0x56, 0x4d, 0x00, 0x01] }

    pub fn rx_injector(&self) -> RxInjector { RxInjector(self.rx.clone()) }

    fn tx(&self, q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let mut changed = false;
        while let Ok(Some(chain)) = q.pop(mem) {
            let mut packet = Vec::new();
            let mut valid = true;
            for d in &chain.descs {
                let (at, len) = (packet.len(), d.len as usize);
                if d.write || len > NET_HDR_LEN + MAX_FRAME - at { valid = false; break; }
                packet.resize(at + len, 0);
                if mem.read_bytes(d.addr, &mut packet[at..]).is_err() { valid = false; break; }
            }
            if valid && packet.len() >= NET_HDR_LEN {
                self.backend.send_frame(packet.split_off(NET_HDR_LEN));
            }
            if q.push_used(mem, chain.head, 0).is_err() { break; }
            changed = true;
        }
        changed
    }

    fn rx(&self, q: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        let mut changed = false;
        loop {
            let frame = match self.rx.lock().unwrap().front().cloned() { Some(f) => f, None => break };
            let chain = match q.pop(mem) { Ok(Some(c)) => c, _ => break };
            let mut payload = vec![0; NET_HDR_LEN];
            payload.extend_from_slice(&frame);
            let mut offset = 0usize;
            let mut valid = true;
            for d in &chain.descs {
                if d.write {
                    let n = (d.len as usize).min(payload.len().saturating_sub(offset));
                    if n > 0 && mem.write_bytes(d.addr, &payload[offset..offset+n]).is_err() { valid = false; break; }
                    offset += n;
                } else { valid = false; break; }
            }
            if valid && offset >= NET_HDR_LEN {
                self.rx.lock().unwrap().pop_front();
                let _ = q.push_used(mem, chain.head, offset as u32);
                changed = true;
            } else {
                let _ = q.push_used(mem, chain.head, 0);
            }
        }
        changed
    }
}

#[derive(Clone)]
pub struct RxInjector(Arc<Mutex<VecDeque<Vec<u8>>>>);

impl RxInjector {
    pub fn inject(&self, frame: Vec<u8>) { self.0.lock().unwrap().push_back(frame); }
    /// Frames waiting for a free guest RX buffer.
    pub fn pending(&self) -> usize { self.0.lock().unwrap().len() }
}

impl VirtioDevice for VirtioNet {
    fn device_type(&self) -> u16 { 1 }
    fn features(&self) -> u64 { VIRTIO_F_VERSION_1 | VIRTIO_F_RING_INDIRECT_DESC | F_MAC | F_STATUS }
    fn queue_count(&self) -> usize { 2 }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let mut cfg = [0u8; 8];
        cfg[..6].copy_from_slice(&self.mac);
        cfg[6..8].copy_from_slice(&STATUS_LINK_UP.to_le_bytes());
        for (i, b) in data.iter_mut().enumerate() { *b = cfg.get(offset as usize + i).copied().unwrap_or(0); }
    }

    fn process_queue(&mut self, index: usize, queue: &mut Queue, mem: &dyn GuestMemoryAccess) -> bool {
        match index {
            0 => self.rx(queue, mem),
            1 => self.tx(queue, mem),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use devices::virtio::queue::DESC_F_WRITE;
    use std::cell::UnsafeCell;

    struct Mem(UnsafeCell<Vec<u8>>);
    unsafe impl Sync for Mem {}
    impl Mem { fn new(n: usize) -> Self { Self(UnsafeCell::new(vec![0;n])) } }
    impl GuestMemoryAccess for Mem {
        fn host_ptr(&self, gpa: u64, len: usize) -> Option<*mut u8> {
            let v = unsafe { &mut *self.0.get() };
            (gpa as usize).checked_add(len).filter(|e| *e <= v.len()).map(|_| unsafe { v.as_mut_ptr().add(gpa as usize) })
        }
    }
    #[derive(Default)] struct Sink(Mutex<Vec<Vec<u8>>>);
    impl FrameBackend for Sink { fn send_frame(&self, f: Vec<u8>) { self.0.lock().unwrap().push(f); } }
    fn setup(_mem: &Mem, q: &mut Queue, desc: u64, avail: u64, used: u64) {
        q.size = 8; q.ready = true; q.desc_table = desc; q.avail_ring=avail; q.used_ring=used;
    }
    fn desc(mem: &Mem, table:u64, i:u64, addr:u64,len:u32,flags:u16,next:u16) {
        mem.write_bytes(table+i*16,&addr.to_le_bytes()).unwrap(); mem.write_u32(table+i*16+8,len).unwrap();
        mem.write_u16(table+i*16+12,flags).unwrap(); mem.write_u16(table+i*16+14,next).unwrap();
    }
    #[test]
    fn tx_strips_header_and_marks_used() {
        let m=Mem::new(0x10000); let sink=Arc::new(Sink::default());
        let dev=VirtioNet::new(VirtioNet::default_mac(), sink.clone()); let mut q=Queue::new(8);
        setup(&m,&mut q,0x1000,0x2000,0x3000); desc(&m,0x1000,0,0x4000,15,0,0);
        m.write_bytes(0x4000,&[0;12]).unwrap(); m.write_bytes(0x400c,&[1,2,3]).unwrap();
        m.write_u16(0x2004,0).unwrap(); m.write_u16(0x2002,1).unwrap();
        assert!(dev.tx(&mut q,&m)); assert_eq!(sink.0.lock().unwrap()[0],vec![1,2,3]);
        assert_eq!(m.read_u16(0x3002).unwrap(),1);
    }
    #[test]
    fn oversized_frames_are_dropped() {
        let m=Mem::new(0x10000); let sink=Arc::new(Sink::default());
        let dev=VirtioNet::new(VirtioNet::default_mac(), sink.clone()); let mut q=Queue::new(8);
        setup(&m,&mut q,0x1000,0x2000,0x3000); desc(&m,0x1000,0,0x4000,(NET_HDR_LEN+MAX_FRAME+1) as u32,0,0);
        desc(&m,0x1000,1,0x4000,(NET_HDR_LEN+MAX_FRAME) as u32,0,0);
        m.write_u16(0x2004,0).unwrap(); m.write_u16(0x2006,1).unwrap(); m.write_u16(0x2002,2).unwrap();
        assert!(dev.tx(&mut q,&m)); assert_eq!(m.read_u16(0x3002).unwrap(),2);
        let sent=sink.0.lock().unwrap(); assert_eq!((sent.len(),sent[0].len()),(1,MAX_FRAME));
    }
    #[test]
    fn rx_copies_header_and_frame() {
        let m=Mem::new(0x10000); let sink=Arc::new(Sink::default()); let dev=VirtioNet::new(VirtioNet::default_mac(),sink);
        let inj=dev.rx_injector(); inj.inject(vec![9,8,7]); let mut q=Queue::new(8);
        setup(&m,&mut q,0x1000,0x2000,0x3000); desc(&m,0x1000,0,0x4000,64,DESC_F_WRITE,0);
        m.write_u16(0x2004,0).unwrap();m.write_u16(0x2002,1).unwrap();
        assert!(dev.rx(&mut q,&m)); let mut out=[0u8;15]; m.read_bytes(0x4000,&mut out).unwrap();
        assert_eq!(&out[..12],&[0;12]); assert_eq!(&out[12..],&[9,8,7]);
    }
}
