//! What waits to be written to the host. A serial port is slow and a sample can do a lot, so the queue has a limit: replies
//! wait, and events that do not fit are dropped and counted, those of the background first.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::proto::{Action, Batch, FromGuest, MAX_PAYLOAD, Process, Reply, Totals};
use crate::tracker::Out;

const MAX_REPLIES: usize = 32;
/// Bytes of events that may wait, for the sample and for the rest.
const SAMPLE_BYTES: usize = 4 * 1024 * 1024;
const BACKGROUND_BYTES: usize = 512 * 1024;
/// A batch is kept small so that a reply does not wait long behind it.
const BATCH_BYTES: usize = 8 * 1024;
const MAX_KNOWN: usize = 50_000;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Out>,
    bytes: usize,
}

impl Queue {
    fn push(&mut self, out: Out, max: usize) -> bool {
        let size = size(&out);
        let fits = self.bytes + size <= max;
        if fits {
            self.bytes += size;
            self.waiting.push_back(out);
        }
        fits
    }
}

#[derive(Default)]
struct State {
    replies: VecDeque<(u32, Reply)>,
    /// Replies that go once the events that were before them have gone.
    last: VecDeque<(u32, Reply)>,
    sample: Queue,
    background: Queue,
    /// Processes that the host already has.
    known: HashSet<u32>,
    totals: Totals,
    /// The totals changed and no event has carried them.
    news: bool,
    closed: bool,
}

#[derive(Default)]
pub struct Outbox {
    state: Mutex<State>,
    changed: Condvar,
}

fn text(p: &Process) -> usize {
    p.image.len() + p.command_line.len() + 40
}

/// About what it takes in a message.
fn size(o: &Out) -> usize {
    let action = match &o.event.action {
        Action::ProcessStart => text(&o.process),
        Action::ProcessExit { .. } => 5,
        Action::ModuleLoad { path: a } | Action::FileCreate { path: a } | Action::FileWrite { path: a, .. } | Action::FileDelete { path: a } => a.len(),
        Action::KeyCreate { key: a } | Action::KeyDelete { key: a } => a.len(),
        Action::FileRename { from: a, to: b } | Action::ValueDelete { key: a, name: b } => a.len() + b.len(),
        Action::ValueSet { key, name, data } => key.len() + name.len() + data.len(),
        Action::Connect { .. } | Action::Accept { .. } | Action::Send { .. } => 100,
    };
    action + 40
}

impl Outbox {
    /// Waits for room: whoever produces output goes at the pace of the port.
    pub fn reply(&self, id: u32, reply: Reply) {
        let mut s = self.changed.wait_while(self.state.lock().unwrap(), |s| s.replies.len() >= MAX_REPLIES && !s.closed).unwrap();
        s.replies.push_back((id, reply));
        self.changed.notify_all();
    }

    /// A reply that goes after the events already waiting.
    pub fn reply_last(&self, id: u32, reply: Reply) {
        self.state.lock().unwrap().last.push_back((id, reply));
        self.changed.notify_all();
    }

    pub fn events(&self, events: Vec<Out>) {
        let mut s = self.state.lock().unwrap();
        for e in events {
            if e.event.sample {
                if !s.sample.push(e, SAMPLE_BYTES) {
                    s.totals.dropped_sample += 1;
                    s.news = true;
                }
            } else if !s.background.push(e, BACKGROUND_BYTES) {
                s.totals.dropped_background += 1;
                s.news = true;
            }
        }
        self.changed.notify_all();
    }

    /// Another monitoring starts.
    pub fn reset(&self) {
        let mut s = self.state.lock().unwrap();
        s.totals = Totals::default();
        s.known.clear();
        s.sample = Queue::default();
        s.background = Queue::default();
    }

    pub fn totals(&self, lost_by_windows: u64, unnamed: u64) -> Totals {
        let mut s = self.state.lock().unwrap();
        s.totals.lost_by_windows = lost_by_windows;
        s.totals.unnamed = unnamed;
        s.totals
    }

    pub fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.changed.notify_all();
    }

    /// The next message for the host. `None` once closed and empty of replies.
    pub fn next(&self) -> Option<FromGuest> {
        let mut s = self.state.lock().unwrap();
        loop {
            if let Some((id, reply)) = s.replies.pop_front() {
                self.changed.notify_all();
                return Some(FromGuest::Reply { id, reply });
            }
            if let Some(batch) = s.batch() {
                return Some(FromGuest::Events(batch));
            }
            if let Some((id, reply)) = s.last.pop_front() {
                return Some(FromGuest::Reply { id, reply });
            }
            if s.closed {
                return None;
            }
            // Without the timeout, one missed notification would leave the host waiting forever.
            s = self.changed.wait_timeout(s, Duration::from_secs(1)).unwrap().0;
        }
    }
}

impl State {
    fn batch(&mut self) -> Option<Batch> {
        let mut batch = Batch::default();
        let mut bytes = 0;
        while bytes < BATCH_BYTES {
            let queue = if self.sample.waiting.is_empty() { &mut self.background } else { &mut self.sample };
            let Some(out) = queue.waiting.pop_front() else { break };
            let size = size(&out);
            queue.bytes -= size;
            bytes += size;
            if self.known.len() >= MAX_KNOWN {
                self.known.clear();
            }
            if self.known.insert(out.process.id) {
                bytes += text(&out.process);
                batch.processes.push(Arc::unwrap_or_clone(out.process));
            }
            batch.events.push(out.event);
        }
        if batch.events.is_empty() && !self.news {
            return None;
        }
        self.news = false;
        batch.totals = self.totals;
        Some(batch)
    }
}

// The biggest event and its process still fit in a frame after a batch that was almost full.
const _: () = assert!(BATCH_BYTES + 6 * (crate::proto::MAX_TEXT + 100) < MAX_PAYLOAD);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Event, Link, MAX_TEXT, encode};

    fn out(process: u32, sample: bool, len: usize) -> Out {
        let link = if sample { Link::Root } else { Link::Background };
        let text = "x".repeat(len);
        let p = Process { id: process, pid: 1, parent_pid: 0, parent: None, image: text.clone(), command_line: text.clone(), started_us: 0, link };
        let action = Action::ValueSet { key: text.clone(), name: text.clone(), data: text };
        Out { event: Event { time_us: 0, last_us: 0, count: 1, process, sample, action }, process: Arc::new(p) }
    }

    #[test]
    fn a_flood_drops_the_background_and_keeps_the_sample_first() {
        let b = Outbox::default();
        b.events((0..5000).map(|_| out(1, false, 100)).collect());
        b.events(vec![out(2, true, 10)]);
        b.reply_last(8, Reply::Written);
        b.reply(7, Reply::Written);
        assert_eq!(b.next(), Some(FromGuest::Reply { id: 7, reply: Reply::Written }));
        let Some(FromGuest::Events(first)) = b.next() else { panic!() };
        assert!(first.events[0].sample && first.totals.dropped_background > 0 && first.totals.dropped_sample == 0);
        assert_eq!(first.processes.iter().map(|p| p.id).collect::<Vec<_>>(), [2, 1]);
        let mut received = first.events.len() as u64;
        while let Some(FromGuest::Events(e)) = b.next() {
            assert!(e.processes.is_empty());
            received += e.events.len() as u64;
        }
        assert_eq!(received + first.totals.dropped_background, 5001);
    }

    #[test]
    fn the_biggest_batch_fits_in_a_frame() {
        let b = Outbox::default();
        b.events(vec![out(1, true, 1620), out(2, true, MAX_TEXT + 3), out(3, true, MAX_TEXT + 3)]);
        assert!(encode(&b.next().unwrap()).is_some());
        assert!(encode(&b.next().unwrap()).is_some());
    }
}
