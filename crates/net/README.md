# `net`

`VirtioNet` implements a modern virtio-net function with receive queue 0,
transmit queue 1, a 12-byte virtio-net header, fixed/configurable MAC, and link
status. Host frames can be enqueued with `VirtioNet::rx_injector`; today the
device drains them when either virtqueue is notified.

`UserNet` wraps a smoltcp Ethernet interface. Its default addresses are guest
`10.0.2.15/24`, gateway `10.0.2.2`, and DNS `10.0.2.3`. The VMM creates an
`Arc<UserNet>`, passes it to `VirtioNet::new(mac, backend)`, and runs a poll loop
that calls `UserNet::poll()` and feeds frames from `take_tx()` to the net
device's `RxInjector`. Guest TX frames arrive at `UserNet::send_frame`.

This initial backend currently provides the smoltcp Ethernet interface and
frame handoff only. DHCP leasing, DNS forwarding, TCP/UDP host proxies, ICMP
responses, and host port forwarding are not implemented yet. A Windows host
resolver can be used by the future DNS forwarder; outside-gateway ICMP should
be dropped or answered with synthetic replies and documented by that layer.

Asynchronous RX interrupts need a small transport addition in `devices`:
expose a cloneable `VirtioPciHandle` from `VirtioPci::handle()`. Its
`process_queue(index)` method should acquire the same device lock used for PCI
access, invoke the existing `notify(index)` path, and signal MSI-X when the
used ring changes. The VMM would keep the handle beside the PCI function and
call it after injecting a frame. Until then, queue notifications are the
opportunistic RX trigger.
