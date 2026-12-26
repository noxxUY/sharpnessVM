//! The client against the real helper, in this same process and through memory, and against guests that do not behave.
#![cfg(windows)]

use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use guest_helper::proto::{Area, FromGuest, Reply, encode};
use lab::{Channel, Client, Error};

type Bytes = (Sender<Vec<u8>>, Receiver<Vec<u8>>);

/// A client and the two ends that the guest would have.
fn pair() -> (Client<Channel<impl FnMut(&[u8])>>, Sender<Vec<u8>>, Receiver<Vec<u8>>) {
    let ((to_guest, guest_in), (to_host, host_in)): (Bytes, Bytes) = (channel(), channel());
    let send = move |b: &[u8]| {
        let _ = to_guest.send(b.to_vec());
    };
    (Client::new(Channel::new(host_in, send), |_| {}), to_host, guest_in)
}

fn with_helper() -> Client<Channel<impl FnMut(&[u8])>> {
    let (client, to_host, guest_in) = pair();
    std::thread::spawn(move || {
        // What a Windows that starts could leave on the line.
        to_host.send(b"\0\xF5SVLboot noise\r\n".to_vec()).unwrap();
        let output = Channel::new(channel().1, move |b: &[u8]| {
            let _ = to_host.send(b.to_vec());
        });
        guest_helper::server::serve(Channel::new(guest_in, |_: &[u8]| {}), output)
    });
    client
}

#[test]
fn commands_and_files() {
    let mut c = with_helper();
    let hello = c.hello(Duration::from_secs(20)).unwrap();
    assert!(hello.system.contains("Windows") && hello.now_us > 0);
    let out = c.run("echo hello& exit 5", Duration::from_secs(20)).unwrap();
    assert_eq!((out.text.trim(), out.code, out.timed_out), ("hello", Some(5), false));

    let dir = std::env::temp_dir().join(format!("sharpnessvm-lab-{}", std::process::id()));
    let path = dir.join("sub").join("file.bin");
    let path = path.to_str().unwrap();
    for size in [0, 10, 24 * 1024, 100_000] {
        let data: Vec<u8> = (0..size).map(|i| (i * 7 / 3) as u8).collect();
        c.put(path, &data[..]).unwrap();
        let mut back = Vec::new();
        assert_eq!(c.get(path, 1 << 20, &mut back).unwrap(), size as u64);
        assert!(back == data, "{size}");
    }
    assert!(matches!(c.get(path, 99_999, Vec::new()), Err(Error::Guest(_))));
    assert!(matches!(c.get(dir.join("none").to_str().unwrap(), 9, Vec::new()), Err(Error::Guest(_))));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn persistence_and_monitoring_without_permission() {
    let mut c = with_helper();
    let hello = c.hello(Duration::from_secs(20)).unwrap();
    let (items, _) = c.persistence().unwrap();
    assert!(items.iter().any(|i| i.area == Area::Service && i.value.contains("start")));
    assert!(lab::analysis::compare_items(&items, &items).is_empty());
    if !hello.elevated {
        assert!(matches!(c.start_monitor(), Err(Error::Guest(e)) if e.contains("administrator")));
        assert!(matches!(c.run_sample("cmd", 1, |_| {}), Err(Error::Guest(e)) if e.contains("off")));
    }
}

#[test]
fn a_guest_that_talks_nonsense() {
    // Noise without end and without a pause: neither the time limit nor the cancelling wait for one.
    let (mut c, to_host, _guest_in) = pair();
    let noise = std::thread::spawn(move || {
        let mut seed = 0xBAD_5EED_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        };
        while to_host.send((0..512).map(|_| next()).collect()).is_ok() {
            std::thread::sleep(Duration::from_micros(100));
        }
    });
    let start = Instant::now();
    assert!(matches!(c.hello(Duration::ZERO), Err(Error::Timeout)));
    assert!(start.elapsed() < Duration::from_secs(10));
    c.cancel().store(true, Relaxed);
    assert!(matches!(c.hello(Duration::from_secs(60)), Err(Error::Cancelled)));
    drop(c);
    noise.join().unwrap();

    // Answers that do not go with the question, too many of them, or of a helper that is gone.
    let reply = |id, reply| encode(&FromGuest::Reply { id, reply }).unwrap();
    let (mut c, to_host, _guest_in) = pair();
    to_host.send(reply(1, Reply::MonitorOn)).unwrap();
    assert!(matches!(c.hello(Duration::ZERO), Err(Error::Unexpected)));
    for _ in 0..40 {
        to_host.send(reply(2, Reply::Output(vec![b'x'; 60_000]))).unwrap();
    }
    to_host.send(reply(2, Reply::Exited { code: Some(0), timed_out: false, cut: 0 })).unwrap();
    let out = c.run("x", Duration::from_secs(1)).unwrap();
    assert!(out.text.len() == 1 << 20 && out.cut > 0);
    to_host.send(reply(0, Reply::Error("bad\n\u{202e}".into()))).unwrap();
    assert!(matches!(c.persistence(), Err(Error::Guest(e)) if e == r"bad\u{a}\u{202e}"));
    drop(to_host);
    assert!(matches!(c.start_monitor(), Err(Error::Io(_))));
}
