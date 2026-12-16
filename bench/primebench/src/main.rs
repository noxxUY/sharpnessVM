//! Same-source CPU and memory micro-benchmarks for the host and both guests.
//!
//! `cpu` mirrors `sysbench cpu`: one event = count the primes up to N by trial division.
//! `mem` streams 64-bit words through a buffer much larger than the caches (write, then read).
//!
//! usage: primebench cpu [--threads N] [--time S] [--max-prime N]
//!        primebench mem [--threads N] [--time S] [--buf-mib M]

use std::hint::black_box;
use std::time::{Duration, Instant};

fn arg(args: &[String], name: &str, default: u64) -> u64 {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn primes_up_to(max: u64) -> u64 {
    let mut count = 0u64;
    let mut n = 3u64;
    while n < max {
        let limit = (n as f64).sqrt() as u64;
        let mut prime = true;
        let mut c = 2u64;
        while c <= limit {
            if n % c == 0 {
                prime = false;
                break;
            }
            c += 1;
        }
        if prime {
            count += 1;
        }
        n += 1;
    }
    count
}

fn cpu(threads: u64, secs: u64, max_prime: u64) {
    // Every worker watches the clock itself (like sysbench) instead of waiting for a "stop" from a sleeping main
    // thread: in VirtualBox on WHP a sleeping thread may never be woken while all vCPUs are busy, which hung the run.
    let start = Instant::now();
    let deadline = Duration::from_secs(secs);
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let mut events = 0u64;
                let mut worst = Duration::ZERO;
                while start.elapsed() < deadline {
                    let t = Instant::now();
                    black_box(primes_up_to(black_box(max_prime)));
                    worst = worst.max(t.elapsed());
                    events += 1;
                }
                (events, worst)
            })
        })
        .collect();
    let mut total = 0u64;
    let mut worst = Duration::ZERO;
    for h in handles {
        let (e, w) = h.join().unwrap();
        total += e;
        worst = worst.max(w);
    }
    let wall = start.elapsed().as_secs_f64();
    println!(
        "bench=cpu threads={threads} max_prime={max_prime} events={total} wall_s={wall:.3} events_per_s={:.2} max_event_ms={:.2}",
        total as f64 / wall,
        worst.as_secs_f64() * 1000.0
    );
}

fn mem(threads: u64, secs: u64, buf_mib: u64) {
    let words = (buf_mib * 1024 * 1024 / 8) as usize;
    let deadline = Duration::from_secs(secs);
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let mut buf = vec![1u64; words];
                let mut wrote = 0u64;
                let t = Instant::now();
                let mut v = 0u64;
                while t.elapsed() < deadline {
                    v = v.wrapping_add(1);
                    for w in buf.iter_mut() {
                        *w = black_box(v);
                    }
                    wrote += (words * 8) as u64;
                }
                let write_s = t.elapsed().as_secs_f64();
                let mut read = 0u64;
                let mut sum = 0u64;
                let t = Instant::now();
                while t.elapsed() < deadline {
                    for w in buf.iter() {
                        sum = sum.wrapping_add(*w);
                    }
                    read += (words * 8) as u64;
                }
                let read_s = t.elapsed().as_secs_f64();
                black_box(sum);
                (wrote as f64 / write_s, read as f64 / read_s)
            })
        })
        .collect();
    let (mut w, mut r) = (0.0, 0.0);
    for h in handles {
        let (a, b) = h.join().unwrap();
        w += a;
        r += b;
    }
    let mib = 1024.0 * 1024.0;
    println!(
        "bench=mem threads={threads} buf_mib_per_thread={buf_mib} write_mib_s={:.0} read_mib_s={:.0}",
        w / mib,
        r / mib
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let threads = arg(&args, "--threads", 1);
    let secs = arg(&args, "--time", 10);
    match args.get(1).map(String::as_str) {
        Some("cpu") => cpu(threads, secs, arg(&args, "--max-prime", 20000)),
        Some("mem") => mem(threads, secs, arg(&args, "--buf-mib", 128)),
        _ => eprintln!("usage: primebench cpu|mem [--threads N] [--time S] [--max-prime N] [--buf-mib M]"),
    }
}
