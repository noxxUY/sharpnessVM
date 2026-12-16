# `net`

`VirtioNet` implements modern virtio-net with receive queue 0, transmit queue 1,
a 12-byte virtio-net header, configurable MAC, and link status.

`attach(mac, config, mem, irq)` constructs the virtio PCI function and starts a
network worker. Insert the returned `VirtioHandle<VirtioNet>` into the PCI bus
(the handle implements `PciFunction`) and retain the returned `NetHandle` until
the VM stops. The worker polls smoltcp every 2 ms, injects outgoing Ethernet
frames into virtio RX, and calls `notify(0)` so guest buffers are processed.
Guest transmit frames enter the same `UserNet` instance through `FrameBackend`.

```rust
let (net_function, net_lifetime) = net::attach(
    mac,
    net::UserNetConfig::default(),
    guest_memory.clone(),
    irq_sink.clone(),
);
pci_bus.add_function(net_function);
// Keep net_lifetime in the VM object; dropping it joins the worker.
```

`UserNet` currently provides a smoltcp Ethernet interface and guest/host frame
handoff. DHCP service, DNS forwarding, TCP/UDP NAT, ICMP gateway responses,
host port forwarding, Windows resolver discovery, and end-to-end guest access
are not implemented yet. This is a transport and poller foundation, not yet a
complete user-mode NAT.
