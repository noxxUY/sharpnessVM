//! Moves slow host output (terminal writes) off the vCPU thread.

use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};

/// Output waiting for a sink that is stuck (a console with text selected stops). More than this is dropped: the guest
/// must not be able to use up the memory of the host.
const MAX_WAITING: usize = 4 << 20;

struct State {
    buf: Vec<u8>,
    closed: bool,
}

/// A `Write` that only appends to a buffer; a background thread drains it into the real
/// sink and flushes. A guest printing one byte per `out` instruction then costs a memcpy
/// instead of a console write + flush per byte.
pub struct AsyncWriter {
    shared: Arc<(Mutex<State>, Condvar)>,
}

impl AsyncWriter {
    pub fn new(mut sink: Box<dyn Write + Send>) -> Self {
        let shared = Arc::new((Mutex::new(State { buf: Vec::new(), closed: false }), Condvar::new()));
        let s = shared.clone();
        std::thread::Builder::new()
            .name("serial-out".into())
            .spawn(move || {
                let mut local = Vec::new();
                loop {
                    {
                        let (m, cv) = &*s;
                        let mut st = m.lock().unwrap();
                        while st.buf.is_empty() && !st.closed {
                            st = cv.wait(st).unwrap();
                        }
                        if st.buf.is_empty() && st.closed {
                            break;
                        }
                        std::mem::swap(&mut local, &mut st.buf);
                    }
                    let _ = sink.write_all(&local);
                    let _ = sink.flush();
                    local.clear();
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
        let was_empty = st.buf.is_empty();
        st.buf.extend_from_slice(data);
        if was_empty {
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
        m.lock().unwrap().closed = true;
        cv.notify_one();
    }
}
