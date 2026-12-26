//! Moves slow host output off the vCPU thread.

use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Output waiting for a sink that is stuck (a console with text selected stops). More than this is dropped: the guest
/// must not be able to use up the memory of the host.
const MAX_WAITING: usize = 4 << 20;

struct State {
    buf: Vec<u8>,
    closed: bool,
    waiting: bool,
    done: bool,
}

/// A `Write` that batches host writes while keeping guest output off the vCPU thread.
pub struct AsyncWriter {
    shared: Arc<(Mutex<State>, Condvar)>,
}

impl AsyncWriter {
    pub fn new(mut sink: Box<dyn Write + Send>) -> Self {
        let shared = Arc::new((
            Mutex::new(State {
                buf: Vec::new(),
                closed: false,
                waiting: false,
                done: false,
            }),
            Condvar::new(),
        ));
        let s = shared.clone();
        std::thread::Builder::new()
            .name("serial-out".into())
            .spawn(move || {
                let mut local = Vec::new();
                loop {
                    let (m, cv) = &*s;
                    let mut st = m.lock().unwrap();
                    while st.buf.is_empty() && !st.closed {
                        st.waiting = true;
                        st = cv.wait(st).unwrap();
                        st.waiting = false;
                    }
                    if st.buf.is_empty() && st.closed {
                        st.done = true;
                        cv.notify_all();
                        break;
                    }
                    std::mem::swap(&mut local, &mut st.buf);
                    drop(st);
                    let _ = sink.write_all(&local);
                    let _ = sink.flush();
                    local.clear();

                    let mut st = m.lock().unwrap();
                    if !st.closed {
                        let (next, _) = cv
                            .wait_timeout_while(st, Duration::from_millis(2), |s| {
                                !s.closed && s.buf.is_empty()
                            })
                            .unwrap();
                        st = next;
                    }
                    drop(st);
                }
            })
            .expect("spawn serial-out thread");
        Self { shared }
    }
}

impl Write for AsyncWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let (m, cv) = &*self.shared;
        let mut st = m.lock().unwrap();
        if st.buf.len() + data.len() > MAX_WAITING {
            return Ok(data.len());
        }
        st.buf.extend_from_slice(data);
        let wake = std::mem::replace(&mut st.waiting, false);
        drop(st);
        if wake {
            cv.notify_one();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for AsyncWriter {
    fn drop(&mut self) {
        let (m, cv) = &*self.shared;
        let mut st = m.lock().unwrap();
        st.closed = true;
        drop(st);
        cv.notify_one();
        let st = m.lock().unwrap();
        let _ = cv
            .wait_timeout_while(st, Duration::from_millis(500), |s| !s.done)
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;

    #[derive(Clone)]
    struct CountingSink(Arc<(Mutex<Vec<u8>>, AtomicUsize)>);
    impl Write for CountingSink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0 .0.lock().unwrap().extend_from_slice(data);
            self.0 .1.fetch_add(1, Ordering::Relaxed);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn batches_burst_in_order() {
        let sink = CountingSink(Arc::new((Mutex::new(Vec::new()), AtomicUsize::new(0))));
        let observed = sink.0.clone();
        let mut writer = AsyncWriter::new(Box::new(sink));
        for i in 0..10_000 {
            writer.write_all(&[(i % 251) as u8]).unwrap();
        }
        drop(writer);
        assert_eq!(
            observed.0.lock().unwrap().as_slice(),
            (0..10_000).map(|i| (i % 251) as u8).collect::<Vec<_>>()
        );
        assert!(observed.1.load(Ordering::Relaxed) < 1_000);
    }

    #[test]
    fn lone_byte_arrives_without_another_write() {
        let sink = CountingSink(Arc::new((Mutex::new(Vec::new()), AtomicUsize::new(0))));
        let observed = sink.0.clone();
        let mut writer = AsyncWriter::new(Box::new(sink));
        writer.write_all(b"x").unwrap();
        for _ in 0..100 {
            if !observed.0.lock().unwrap().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(observed.0.lock().unwrap().as_slice(), b"x");
    }

    struct BlockedSink(Arc<AtomicBool>);
    impl Write for BlockedSink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            while !self.0.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn blocked_sink_does_not_block_drop() {
        let released = Arc::new(AtomicBool::new(false));
        let mut writer = AsyncWriter::new(Box::new(BlockedSink(released.clone())));
        writer.write_all(b"x").unwrap();
        thread::sleep(Duration::from_millis(20));
        let start = std::time::Instant::now();
        drop(writer);
        assert!(start.elapsed() < Duration::from_secs(1));
        released.store(true, Ordering::SeqCst);
    }
}
