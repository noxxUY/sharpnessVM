//! Asks the system whether this process has any socket while a guest uses the simulated internet. Alone in its file: the
//! other tests of the same program would have theirs.

use std::net::Ipv4Addr;

use common::*;
use net::{UserNetConfig, frames};

mod common;

#[cfg(unix)]
fn sockets_of_this_process() -> usize {
    let open = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    open.filter(|fd| std::fs::read_link(fd.path()).is_ok_and(|to| to.to_string_lossy().starts_with("socket:"))).count()
}

#[cfg(windows)]
fn sockets_of_this_process() -> usize {
    let out = std::process::Command::new("netstat").args(["-a", "-n", "-o"]).output().unwrap();
    let pid = std::process::id().to_string();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.split_whitespace().last() == Some(&pid)).count()
}

#[test]
fn no_socket_exists_while_the_guest_uses_the_simulated_internet() {
    let use_it = |simulated| {
        let mut g = Guest::new(UserNetConfig { simulated, ..Default::default() }, true);
        // Loopback, so that the real mode of this test stays in this PC too.
        for f in frames::udp_frames(&guest_to(&UserNetConfig::default(), GW), 5000, 9, b"hi", 1) {
            g.net.receive(f);
        }
        g.net.process();
        if simulated {
            for (i, ip) in [GW, Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(192, 168, 1, 1)].into_iter().enumerate() {
                let h = g.connect(ip, 80, 47000 + i as u16);
                g.ask(h, b"GET / HTTP/1.1\r\n\r\n", b"</html>");
            }
            let u = g.udp_socket(5302);
            g.ask_udp(u, ep(Ipv4Addr::new(8, 8, 8, 8), 53), &query("example.com", 1));
        }
        sockets_of_this_process()
    };
    assert_eq!(use_it(true), 0);
    assert!(use_it(false) > 0, "the system does not show what it should");
}
