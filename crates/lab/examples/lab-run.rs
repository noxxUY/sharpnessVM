//! Tries the lab without the engine:
//!   lab-run <target> <sample> <path in the VM> <seconds> <report folder> [arguments]
//!   lab-run <target> put <file> <path in the VM>
//!   lab-run <target> run <command>
//!   lab-run <target> starts x        what starts by itself, counted
//!   lab-run boot <image> <image>     compares two raw disks
//! The target is the TCP address of a serial port, or the path of the helper, which then runs on this PC.

use std::time::Duration;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use lab::examine::collect;
use lab::{Analysis, Channel, Client, Job, examine, report};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if let [_, boot, before, after] = &args[..] {
        if boot == "boot" {
            let read = |p: &str| lab::boot::read_file(p.as_ref());
            let (before, after) = (read(before)?, read(after)?);
            println!("{before:#?}\nchanges: {:#?}", lab::boot::compare(&before, &after));
            return Ok(());
        }
    }
    let [_, target, sample, path, rest @ ..] = &args[..] else { return Err("see the start of the source".into()) };
    let (mut from, mut to): (Box<dyn Read + Send>, Box<dyn Write>) = if target.ends_with(".exe") {
        let child = Command::new(target).arg("-").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        (Box::new(child.stdout.unwrap()), Box::new(child.stdin.unwrap()))
    } else {
        let s = TcpStream::connect(target)?;
        (Box::new(s.try_clone()?), Box::new(s))
    };
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let mut buf = vec![0; 65_536];
        while let Ok(n @ 1..) = from.read(&mut buf) {
            if send.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let stream = Channel::new(receive, move |b: &[u8]| {
        let _ = to.write_all(b).and_then(|_| to.flush());
    });
    match (sample.as_str(), rest) {
        ("put", [to]) => return Ok(Client::new(stream, |_| {}).put(to, std::fs::File::open(path)?)?),
        ("starts", []) => {
            let (items, problems) = Client::new(stream, |_| {}).persistence()?;
            let mut areas = std::collections::BTreeMap::new();
            for i in &items {
                areas.entry(i.area).or_insert((0, &i.name, &i.value)).0 += 1;
            }
            println!("{areas:#?}\nproblems: {problems:?}");
            return Ok(());
        }
        ("run", []) => {
            let out = Client::new(stream, |_| {}).run(path, Duration::from_secs(60))?;
            println!("{}\n[code {:?}, timed out: {}, cut: {}]", out.text, out.code, out.timed_out, out.cut);
            return Ok(());
        }
        _ => {}
    }
    let [seconds, out, rest @ ..] = rest else { return Err("see the start of the source".into()) };
    let data = std::fs::read(sample)?;
    let analysis = Arc::new(Mutex::new(Analysis::new()));
    let mut client = Client::new(stream, collect(&analysis));
    let command = (!rest.is_empty()).then(|| format!("\"{path}\" {}", rest.join(" ")));
    let result = examine(&mut client, &analysis, &Job { name: sample, data: &data, path, command: command.as_deref(), seconds: seconds.parse()? });
    let a = analysis.lock().unwrap();
    let r = report::build(&a);
    std::fs::create_dir_all(out)?;
    std::fs::write(format!("{out}/report.json"), report::json(&r))?;
    std::fs::write(format!("{out}/report.md"), report::markdown(&r))?;
    std::fs::write(format!("{out}/events.json"), serde_json::to_string(&a.events)?)?;
    println!("{} events, {} processes, {} findings. {}", a.events.len(), a.processes.len(), r.findings.len(), r.verdict.text);
    Ok(result?)
}
