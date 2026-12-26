//! Tries the lab without the engine: `lab-run <tcp address | helper.exe> <sample> <path in the VM> <seconds> <report folder> [arguments]`.
//! With the path of the helper, it starts it on this PC and talks through its standard input and output.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use lab::examine::collect;
use lab::{Analysis, Channel, Client, Job, examine, report};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, target, sample, path, seconds, out, rest @ ..] = &args[..] else { return Err("see the start of the source".into()) };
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
