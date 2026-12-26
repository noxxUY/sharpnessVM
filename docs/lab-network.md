# Network of the analysis lab

`crates/net` has two features for virtual machines that run malware. They are independent of each other and off by default.

| Setting in `UserNetConfig` | What it does |
|---|---|
| `simulated: true` | Simulated internet: every name exists and every server answers, but nothing leaves the VM. |
| `record: Some(recorder)` | Reports what the guest does on the network, in the simulated internet or in the real one. |

## Turning them on

```rust
use net::{PcapOptions, RecordOptions, Recorder, UserNetConfig};

let (recorder, events) = Recorder::new(RecordOptions {
    pcap: Some(PcapOptions { path: run_folder.join("network.pcap"), max_bytes: 200 << 20 }),
    start: Some(start_of_the_analysis), // so that `ms` matches the other recordings; now, if None
    ..Default::default()                // queue: 4096 events, preview: 1024 bytes
})?;
let config = UserNetConfig { simulated: true, record: Some(recorder), ..Default::default() };
```

- `Recorder::new` fails only if the pcap file cannot be created. It never overwrites a file: use one per run.
- **Create the recorder once per run, outside the machine.** The engine builds a new `Machine`, and with it a new network, every time
  the guest restarts. Give each one a clone of the same `Recorder` and the events of all of them go to the same place.
- In simulated mode `hostfwd`, `host_access`, `lan_access` and `dns_upstream` have no effect.

## Reading the events

`EventReader` has one owner, usually a thread of its own:

```rust
loop {
    match events.next(Duration::from_millis(500)) {
        Ok(event) => writeln!(file, "{}", serde_json::to_string(&event)?)?,
        Err(RecvTimeoutError::Timeout) if finished.load(Ordering::Acquire) => break,
        Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => break,
    }
}
let (lost, not_in_pcap) = (events.dropped(), events.pcap_missed());
```

- `Disconnected` needs every clone of the `Recorder` to be gone, including those inside a kept `UserNetConfig`. A flag such as
  `finished` is safer: set it after dropping the machine, because the last `close` events are sent then.
- The network thread never waits for the reader. If the queue is full the event is dropped and counted. **Put both counts in the
  report**: a guest can flood the network to hide something, and a count above zero is the sign of it.
- The pcap file is written by another thread and is complete whenever the network has been quiet for a moment. Any pcap reader opens it.
  Once it reaches `max_bytes` it stops growing and the remaining frames are only counted.

### `NetEvent`

One JSON object per event. Fields without a value are left out.

| Field | Meaning |
|---|---|
| `ms` | Milliseconds since `RecordOptions::start` |
| `flow` | The same number in all the events of a connection or flow. Never reused by clones of the same `Recorder`. |
| `kind` | See below |
| `protocol` | `"tcp"`, `"udp"`, `"icmp"` or `{"other": <IP protocol number>}` |
| `src`, `src_port`, `dst`, `dst_port` | Addresses. For ICMP echo, `src_port` is its identifier. |
| `name` | The DNS name: the one asked for, or the last one that led to `dst` |
| `http` | `method`, `host`, `path`, `user_agent`, `content_type`, `body_bytes` |
| `tls` | `sni`, `version` (highest offered), `alpn`, `ciphers`, `extensions` |
| `dns` | `query` (type), `code`, `addresses` |
| `sent`, `received` | Payload bytes from the guest and to the guest so far; final in `close` |
| `payload` | Start of what the guest sent, in hexadecimal |
| `reason` | Why it ended or was refused |

| `kind` | When |
|---|---|
| `open` | A TCP connection was established, or the first datagram of a flow was seen |
| `refused` | It did not get through: `blocked`, `failed`, `limit`, `abandoned` |
| `http` | A request ended. `payload` is the start of its body. |
| `tls` | A ClientHello arrived |
| `data` | The guest sent something else. `payload` has it, up to 64 events per connection and 8 per UDP or ICMP flow. |
| `dns_query`, `dns_answer` | DNS. A flow with nothing but DNS has no `open` or `close`. |
| `close` | The end: `guest`, `remote`, `reset`, `tls_not_intercepted`, `idle`, `evicted`, `stopped` |

Multicast, IPv6, fragments and other IP protocols go nowhere in this network; they are reported once per flow as `refused` with
`blocked`. ARP is only in the pcap file.

## The simulated internet

- **Isolation.** `host::Outside` is the only code of the crate that opens sockets, sends pings or asks Windows about the network. In
  this mode it is closed and refuses everything. The code that answers (`sim.rs`) only turns bytes into bytes.
- **DHCP** as always.
- **DNS** to any server, over UDP or TCP. Every name gets its own address from 198.18.0.0/15, a range that no real network uses.
  Reverse lookups and MX work; other types get an empty answer. `wpad` and `isatap` do not exist, so that Windows does not look for a
  proxy there. `dns.msftncsi.com` has its real address because Windows checks it to decide whether it is online.
- **TCP** connections to any address and port are accepted.
  - HTTP on any port gets a 200 with a small harmless body that suits the extension. The pages that Windows, Android, Apple, Firefox
    and GNOME use to check the connection have their expected contents. An `.exe` is a DOS program that Windows does not run.
  - Ports 25, 587 and 2525 speak enough SMTP to receive a message, with its login. Port 21 speaks enough FTP to receive a file.
  - Elsewhere nothing is answered; what arrives is recorded.
- **ICMP** echo is answered from any address. **UDP** other than DNS and DHCP is recorded and not answered.

## Limits

- **TLS is not intercepted.** The ClientHello is read (server name, versions, ALPN, ciphers), the guest gets a handshake failure and the
  connection is closed. What the program wanted to say over HTTPS is not seen, and a program that needs HTTPS will behave as if its
  server were down. Windows and browsers count as online, but `https://` pages do not open.
- QUIC is recorded as UDP and not answered; browsers then use TCP.
- A program can find out that it is in a laboratory: every name exists, every port is open, and the addresses are in 198.18.0.0/15. Some
  malware stops when a name that should not exist does.
- In real mode only what the guest sends is read, and what comes back is counted; the pcap file has both directions. DNS over TCP
  appears as `data`.
- Sizes: 256 simulated connections of 32 KiB (the quietest one gives way), 4096 names, 512 flows, 16 KiB of HTTP head or ClientHello,
  16384 events of at most 4096 bytes of payload, 8 MiB of frames waiting for the pcap file.
- In real mode a guest can hold 1024 connections with 512 KiB of buffers each.

## Tests

`cargo test -p net`. `tests/lab.rs` covers both features, `tests/lab_sockets.rs` asks Windows (`netstat`) that the process has no
socket while a guest uses the simulated internet, and `tests/hostile.rs` sends damaged input with fixed seeds to the readers, the
network and the network card.
