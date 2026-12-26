# `net`

User-mode (slirp-style) networking for SharpnessVM: no TAP driver, no admin rights.

Guest view: `10.0.2.15/24`, gateway `10.0.2.2`, DNS `10.0.2.3`.

```rust
let (function, net_lifetime) = net::attach(mac, net::UserNetConfig::default(), mem, irq)?;
pci.add(Box::new(function));   // keep `net_lifetime` for the VM's lifetime; dropping it joins the worker
```

CLI: `--net user` (default), `--no-net`, `--hostfwd tcp:127.0.0.1:2222-:22` (repeatable).

## What it does

| Feature | How |
|---|---|
| DHCP | Hand-rolled server (`dhcp.rs`): offer/ack/nak/inform, lease 1 day, mask, router, DNS, broadcast, MTU. Works with busybox `udhcpc`. |
| DNS | UDP to `10.0.2.3:53` is relayed to the host's first IPv4 resolver (`GetNetworkParams`, refreshed every 30 s; falls back to 1.1.1.1). `UserNetConfig::dns_upstream` overrides it. TCP to `10.0.2.3:53` goes to the same resolver. |
| TCP | The guest's SYN is held while a host `TcpStream` connects (10 s timeout). On success smoltcp (any-IP, a listener per destination) accepts the guest side and a pump moves bytes both ways; smoltcp's windows give back-pressure. On failure the guest gets a RST (connection refused). FIN/RST are propagated in both directions. |
| UDP | NAT by hand, one host socket per (guest port, destination) flow, 60 s idle timeout (15 s for DNS). Replies larger than the MTU are IP-fragmented. |
| ICMP | Echo to `10.0.2.2`/`10.0.2.3` is answered locally. Echo to other hosts uses `IcmpSendEcho` (no admin). |
| Port forward | `HostFwd { host, guest_port }`: the host listens, each accepted connection is opened by smoltcp from `10.0.2.2` to `10.0.2.15:guest_port`. |
| Host access | The guest reaches the host's loopback services through `10.0.2.2` (like QEMU). With `host_access: false` neither that, nor `127.0.0.0/8`, nor the addresses of the PC's own adapters can be reached; port forwards and DNS still work, and so does the rest of the LAN. |
| LAN access | With `lan_access: false` the guest cannot reach private addresses (RFC 1918, link-local, CGNAT) nor anything this PC reaches without a router. DNS still works: the names are asked by this PC. With both off only the internet is left, which is what the VMs of AI agents get. |
| Analysis lab | `simulated: true` answers everything without any contact with a real network; `record` reports what the guest does. Off by default. See [docs/lab-network.md](../../docs/lab-network.md). |

The worker thread blocks in `mio` (IOCP/AFD) on host sockets and a waker that the virtio TX path
fires, with a timeout from `smoltcp::Interface::poll_delay`; idle CPU is ~0.

## Limits / not implemented

- TCP forwards only (no UDP `hostfwd`), IPv4 only, no IPv6.
- Guest→host IP fragments are dropped (not reassembled); non-DHCP broadcast/multicast is dropped.
- ICMP to external hosts: only echo; TTL-expired / unreachable replies are not reported (no traceroute),
  a failed ping just times out. Pings go through the Windows ICMP service (can be blocked by firewalls).
- At most 1024 TCP connections, 512 UDP flows, 16 concurrent pings, and 16 MiB of guest frames waiting while the guest does not take its replies.
- virtio-net has no offloads (no TSO/GSO/checksum offload): one Ethernet frame per descriptor chain.
