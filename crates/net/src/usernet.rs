//! User-mode networking stack. Frames enter through `FrameBackend`; a VMM poll
//! thread calls `poll` and forwards frames returned by `take_tx` to VirtioNet.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr};

use crate::virtio_net::FrameBackend;
use devices::{irq::InterruptSink, mem::GuestMemoryAccess};
use devices::virtio::{VirtioHandle, VirtioPci};
use crate::virtio_net::VirtioNet;

/// UserNet network settings. Outbound proxy rules can be added without changing
/// the guest-facing addressing contract.
#[derive(Clone, Debug)]
pub struct UserNetConfig {
    pub mac: [u8; 6],
    pub guest_ip: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub dns: Ipv4Addr,
}

impl Default for UserNetConfig {
    fn default() -> Self {
        Self { mac: [0x02,0x53,0x56,0x4d,0,1], guest_ip: Ipv4Addr::new(10,0,2,15), gateway: Ipv4Addr::new(10,0,2,2), dns: Ipv4Addr::new(10,0,2,3) }
    }
}

/// Minimal smoltcp Ethernet device with queues shared with VirtioNet.
pub struct UserNet {
    config: UserNetConfig,
    iface: Interface,
    sockets: SocketSet<'static>,
    incoming: VecDeque<Vec<u8>>,
    outgoing: VecDeque<Vec<u8>>,
    _socket_handles: Vec<SocketHandle>,
    shared: Arc<Mutex<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>)>>,
}

impl UserNet {
    pub fn new(config: UserNetConfig) -> Self {
        let shared = Arc::new(Mutex::new((VecDeque::new(), VecDeque::new())));
        let mut device = StackDevice::new(config.mac, shared.clone());
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(config.mac)));
        cfg.random_seed = 0x5348_4152;
        let mut iface = Interface::new(cfg, &mut device, now());
        iface.update_ip_addrs(|a| { let _ = a.push(IpCidr::new(config.guest_ip.into(), 24)); });
        let sockets = SocketSet::new(vec![]);
        Self { config, iface, sockets, incoming: VecDeque::new(), outgoing: VecDeque::new(), _socket_handles: Vec::new(), shared }
    }

    pub fn config(&self) -> &UserNetConfig { &self.config }

    /// Queue an Ethernet frame received from the guest for smoltcp.
    pub fn receive(&mut self, frame: Vec<u8>) { self.incoming.push_back(frame); }

    /// Process queued frames. The host VMM should call this periodically.
    pub fn poll(&mut self) -> bool {
        let mut dev = StackDevice::new(self.config.mac, self.shared.clone());
        dev.incoming.append(&mut self.incoming);
        dev.incoming.append(&mut self.shared.lock().unwrap().0);
        self.iface.poll(now(), &mut dev, &mut self.sockets);
        self.outgoing.append(&mut dev.outgoing);
        self.outgoing.append(&mut self.shared.lock().unwrap().1);
        true
    }

    /// Return frames emitted by smoltcp for injection into the guest RX queue.
    pub fn take_tx(&mut self) -> Option<Vec<u8>> { self.outgoing.pop_front() }

    /// Address to which a VMM-side DNS forwarder should bind its guest service.
    pub fn dns_socket_addr(&self) -> SocketAddr { SocketAddr::from((self.config.dns, 53)) }
}

fn now() -> SmolInstant { static START: OnceLock<Instant> = OnceLock::new(); SmolInstant::from_millis(START.get_or_init(Instant::now).elapsed().as_millis() as i64) }

struct StackDevice { _mac: [u8;6], incoming: VecDeque<Vec<u8>>, outgoing: VecDeque<Vec<u8>>, shared: Arc<Mutex<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>)>> }
impl StackDevice { fn new(mac:[u8;6], shared:Arc<Mutex<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>) >>)->Self { Self { _mac:mac, incoming:VecDeque::new(), outgoing:VecDeque::new(), shared } } }
struct Token(Vec<u8>);
impl RxToken for Token { fn consume<R,F:FnOnce(&[u8])->R>(self, f:F)->R { f(&self.0) } }
struct Tx(Arc<Mutex<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>)>>);
impl TxToken for Tx { fn consume<R,F:FnOnce(&mut [u8])->R>(self, len:usize, f:F)->R { let mut b=vec![0;len];let r=f(&mut b);self.0.lock().unwrap().1.push_back(b);r } }
impl Device for StackDevice {
    type RxToken<'a> = Token; type TxToken<'a> = Tx;
    fn receive(&mut self, _t:SmolInstant)->Option<(Token,Tx)> { self.incoming.pop_front().map(|p|(Token(p),Tx(self.shared.clone()))) }
    fn transmit(&mut self,_t:SmolInstant)->Option<Tx> { Some(Tx(self.shared.clone())) }
    fn capabilities(&self)->DeviceCapabilities { let mut c=DeviceCapabilities::default();c.medium=Medium::Ethernet;c.max_transmission_unit=1514;c }
}

struct UserNetBackend(Arc<Mutex<(VecDeque<Vec<u8>>, VecDeque<Vec<u8>>)>>);
impl FrameBackend for UserNetBackend { fn send_frame(&self, frame:Vec<u8>) { self.0.lock().unwrap().0.push_back(frame); } }

/// Owns the networking worker. Dropping it stops and joins the worker thread.
pub struct NetHandle { stop: Arc<AtomicBool>, worker: Option<JoinHandle<()>> }
impl Drop for NetHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

/// Attach a virtio-net PCI function and start the user-mode networking poller.
/// The returned PCI handle is inserted into the VMM's PCI bus; retain `NetHandle`
/// for the lifetime of the VM. The poller injects emitted Ethernet frames and
/// calls `notify(0)` to wake the guest's receive queue.
pub fn attach(
    mac: [u8; 6], config: UserNetConfig,
    mem: Arc<dyn GuestMemoryAccess>, irq: Arc<dyn InterruptSink>,
) -> (VirtioHandle<VirtioNet>, NetHandle) {
    let mut config = config;
    config.mac = mac;
    let backend = Arc::new(Mutex::new(UserNet::new(config)));
    let frame_backend: Arc<dyn FrameBackend> = Arc::new(UserNetBackend(backend.lock().unwrap().shared.clone()));
    let virtio = VirtioNet::new(mac, frame_backend);
    let handle = VirtioHandle::new(VirtioPci::new(virtio, mem, irq));
    let worker_handle = handle.clone();
    let rx = handle.with_device(|dev| dev.rx_injector());
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = thread::Builder::new().name("sharpnessvm-usernet".into()).spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            backend.lock().unwrap().poll();
            loop {
                let frame = backend.lock().unwrap().take_tx();
                let Some(frame) = frame else { break };
                rx.inject(frame);
                worker_handle.notify(0);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }).expect("failed to start usernet poll thread");
    (handle, NetHandle { stop, worker: Some(worker) })
}
