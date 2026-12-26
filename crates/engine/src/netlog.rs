//! The network of a lab VM, kept in files of its folder while it runs, for whoever analyzes it: `lab-network.jsonl`, with an event
//! per line, and `lab-network.pcap`. The guest cannot reach them.

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use vmm::{EventReader, NetEvent, PcapOptions, RecordOptions, Recorder};

const EVENTS: &str = "lab-network.jsonl";
/// The packets are in a folder of their own: it is the only one where the engine may create a file.
const FOLDER: &str = "lab-network";
const PCAP: &str = "lab-network.pcap";
/// The guest decides how much there is to write.
const MAX_EVENTS: u64 = 64 << 20;
const MAX_PCAP: u64 = 64 << 20;

pub fn events_file(dir: &Path) -> PathBuf {
    dir.join(EVENTS)
}

pub fn pcap_file(dir: &Path) -> PathBuf {
    dir.join(FOLDER).join(PCAP)
}

/// Starts over the files in `dir`: returns the one of the events. `folder` has to create the folder of the packets, whose file
/// [`Recording::start`] creates.
#[cfg_attr(not(windows), allow(dead_code))] // no lab there yet
pub(crate) fn prepare(dir: &Path, folder: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<File> {
    let packets = dir.join(FOLDER);
    match std::fs::remove_dir_all(&packets) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => folder(&packets)?,
    }
    File::create(events_file(dir))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    /// First line: the time in the clock of this PC that `ms` counts from.
    Start { us: u64 },
    Event(NetEvent),
    /// Last line, if the VM ended well.
    End(Missing),
}

/// What is not in the files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Missing {
    pub events: u64,
    pub frames: u64,
}

/// Lasts as long as the VM, across the resets of the guest. Dropping it, after the machine, ends the files.
pub(crate) struct Recording {
    recorder: Recorder,
    finished: Arc<AtomicBool>,
    writer: Option<JoinHandle<()>>,
}

impl Recording {
    /// `events` is what [`prepare`] returned for `dir`.
    pub fn start(dir: &Path, events: File) -> io::Result<Self> {
        let mut file = BufWriter::new(events);
        let (start, now) = (Instant::now(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default());
        write_line(&mut file, &Line::Start { us: now.as_micros() as u64 })?;
        file.flush()?;
        let pcap = Some(PcapOptions { path: pcap_file(dir), max_bytes: MAX_PCAP });
        let (recorder, events) = Recorder::new(RecordOptions { pcap, start: Some(start), ..Default::default() })?;
        let finished = Arc::new(AtomicBool::new(false));
        let writer = std::thread::Builder::new().name("lab-network".into()).spawn({
            let finished = finished.clone();
            move || write(&mut file, &events, &finished, MAX_EVENTS)
        })?;
        Ok(Self { recorder, finished, writer: Some(writer) })
    }

    pub fn recorder(&self) -> Recorder {
        self.recorder.clone()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

fn write_line(out: &mut impl Write, line: &Line) -> io::Result<u64> {
    let mut text = serde_json::to_vec(line)?;
    text.push(b'\n');
    out.write_all(&text)?;
    Ok(text.len() as u64)
}

fn write(file: &mut BufWriter<File>, events: &EventReader, finished: &AtomicBool, limit: u64) {
    let (mut left, mut unwritten) = (limit, 0);
    loop {
        // Read before asking: what came before the end must not be left out.
        let over = finished.load(Ordering::Acquire);
        match events.next(Duration::from_millis(if over { 0 } else { 200 })) {
            Ok(_) if left == 0 => unwritten += 1,
            Ok(e) => match write_line(file, &Line::Event(e)) {
                Ok(n) => left = left.saturating_sub(n),
                Err(e) => {
                    log::warn!("the network of the analysis is no longer written: {e}");
                    (left, unwritten) = (0, unwritten + 1);
                }
            },
            Err(RecvTimeoutError::Timeout) if !over => {
                let _ = file.flush();
            }
            Err(_) => break,
        }
    }
    let missing = Missing { events: events.dropped() + unwritten, frames: events.pcap_missed() };
    if let Err(e) = write_line(file, &Line::End(missing)).and_then(|_| file.flush()) {
        log::warn!("the network of the analysis was not written whole: {e}");
    }
}

/// Reads the events of a VM, also while it runs.
pub struct NetLog {
    file: BufReader<File>,
    /// The line that is still being written.
    partial: Vec<u8>,
    start_us: u64,
    /// `None` until the VM has ended.
    pub missing: Option<Missing>,
}

impl NetLog {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self { file: BufReader::new(File::open(events_file(dir))?), partial: Vec::new(), start_us: 0, missing: None })
    }

    /// The next event there is and its time, in microseconds since 1970.
    pub fn next(&mut self) -> io::Result<Option<(u64, NetEvent)>> {
        loop {
            self.file.read_until(b'\n', &mut self.partial)?;
            if self.partial.last() != Some(&b'\n') {
                return Ok(None);
            }
            let line = serde_json::from_slice(&self.partial);
            self.partial.clear();
            match line? {
                Line::Start { us } => self.start_us = us,
                Line::Event(e) => return Ok(Some((self.start_us.saturating_add(e.ms.saturating_mul(1000)), e))),
                Line::End(m) => self.missing = Some(m),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(ms: u64) -> String {
        format!(r#"{{"event":{{"ms":{ms},"flow":1,"kind":"open","protocol":"tcp","src":"10.0.2.15","src_port":5,"dst":"198.18.0.1","dst_port":80,"name":"a.test","sent":0,"received":0}}}}"#)
    }

    #[test]
    fn half_a_line_waits_for_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let mut file = File::create(events_file(tmp.path())).unwrap();
        let mut log = NetLog::open(tmp.path()).unwrap();
        assert!(log.next().unwrap().is_none());
        let line = event(7);
        write!(file, "{{\"start\":{{\"us\":1000000}}}}\n{}", &line[..40]).unwrap();
        assert!(log.next().unwrap().is_none());
        writeln!(file, "{}", &line[40..]).unwrap();
        let (us, e) = log.next().unwrap().unwrap();
        assert_eq!((us, e.name.as_deref()), (1_007_000, Some("a.test")));
        assert!(log.next().unwrap().is_none() && log.missing.is_none());
        writeln!(file, r#"{{"end":{{"events":2,"frames":3}}}}"#).unwrap();
        assert!(log.next().unwrap().is_none());
        assert_eq!(log.missing, Some(Missing { events: 2, frames: 3 }));
    }

    #[test]
    fn a_recording_starts_over_and_ends() {
        let tmp = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let events = prepare(tmp.path(), |d| std::fs::create_dir(d)).unwrap();
            let r = Recording::start(tmp.path(), events).unwrap();
            let _machine = r.recorder();
            // The clone that a kept configuration holds does not keep it from ending.
            drop(r);
            let mut log = NetLog::open(tmp.path()).unwrap();
            assert!(log.next().unwrap().is_none());
            assert_eq!(log.missing, Some(Missing::default()));
        }
        assert!(pcap_file(tmp.path()).is_file());
    }
}
