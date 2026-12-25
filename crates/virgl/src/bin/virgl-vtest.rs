//! Test harness: speaks virglrenderer's vtest protocol on stdin/stdout, so that Mesa's `virpipe` driver can use this
//! renderer without a VM. In WSL:
//!
//! ```sh
//! socat UNIX-LISTEN:/tmp/.virgl_test,fork EXEC:/mnt/c/.../virgl-vtest.exe &
//! LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=virpipe glxinfo -B
//! ```
//!
//! `VIRGL_LOG=debug` raises the log level (stderr). Protocol version 0 only: the later ones pass file descriptors.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::time::{Duration, Instant};
use virgl::{Box3, Renderer, ResourceCreate, Transfer};

const CTX: u32 = 1;
const MAX_DATA: usize = 1 << 30;

struct Stderr;

impl log::Log for Stderr {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        eprintln!("[{}] {}", r.level(), r.args());
    }
    fn flush(&self) {}
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn dwords(input: &mut impl Read, n: usize) -> io::Result<Vec<u32>> {
    let bytes = data(input, n.checked_mul(4).ok_or_else(|| invalid("length"))?)?;
    Ok(bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect())
}

fn data(input: &mut impl Read, n: usize) -> io::Result<Vec<u8>> {
    if n > MAX_DATA {
        return Err(invalid("length"));
    }
    let mut v = vec![0; n];
    input.read_exact(&mut v)?;
    Ok(v)
}

fn reply(out: &mut impl Write, words: &[u32], bytes: &[u8]) -> io::Result<()> {
    for w in words {
        out.write_all(&w.to_le_bytes())?;
    }
    out.write_all(bytes)?;
    out.flush()
}

fn transfer(p: &[u32]) -> Transfer {
    let region = Box3 { x: p[4], y: p[5], z: p[6], w: p[7], h: p[8], d: p[9] };
    Transfer { level: p[1], stride: p[2], layer_stride: p[3], offset: 0, region }
}

/// Count and total time of each vtest command, pipe included.
type Times = [(u32, Duration); 16];

fn serve(r: &mut Renderer, times: &mut Times, input: &mut impl Read, out: &mut impl Write) -> io::Result<()> {
    let (mut fence, mut done) = (0u64, 0u64);
    loop {
        let header = match dwords(input, 2) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            h => h?,
        };
        let (len, cmd) = (header[0] as usize, header[1]);
        let began = Instant::now();
        match cmd {
            // GET_CAPS, GET_CAPS2
            1 | 9 => {
                let id = if cmd == 1 { 1 } else { 2 };
                let caps = r.capset(id, id);
                reply(out, &[caps.len() as u32 + 1, id], &caps)?;
            }
            // RESOURCE_CREATE
            2 => {
                let p = dwords(input, 10)?;
                let args = ResourceCreate {
                    target: p[1],
                    format: p[2],
                    bind: p[3],
                    width: p[4],
                    height: p[5],
                    depth: p[6],
                    array_size: p[7],
                    last_level: p[8],
                    nr_samples: p[9],
                    flags: 0,
                };
                if let Err(e) = r.resource_create(p[0], &args) {
                    log::error!("{e}: {args:?}");
                }
                r.ctx_attach_resource(CTX, p[0]);
            }
            // RESOURCE_UNREF
            3 => r.resource_unref(dwords(input, 1)?[0]),
            // TRANSFER_GET
            4 => {
                let p = dwords(input, 11)?;
                if p[10] as usize > MAX_DATA {
                    return Err(invalid("length"));
                }
                let mut bytes = vec![0; p[10] as usize];
                if let Err(e) = r.transfer_slice(p[0], &transfer(&p), &mut bytes, false) {
                    log::error!("get {p:?}: {e}");
                }
                reply(out, &[], &bytes)?;
            }
            // TRANSFER_PUT
            5 => {
                let p = dwords(input, 11)?;
                let mut bytes = data(input, p[10] as usize)?;
                if let Err(e) = r.transfer_slice(p[0], &transfer(&p), &mut bytes, true) {
                    log::error!("put {p:?}: {e}");
                }
            }
            // SUBMIT_CMD; the renderer logs errors itself
            6 => {
                let cmds = dwords(input, len)?;
                let _ = r.submit(CTX, &cmds);
                fence += 1;
                r.create_fence(fence);
            }
            // RESOURCE_BUSY_WAIT
            7 => {
                let p = dwords(input, 2)?;
                loop {
                    let wait = if p[1] & 1 != 0 { Duration::from_millis(100) } else { Duration::ZERO };
                    done = r.poll_fences(wait).last().copied().unwrap_or(done);
                    if done == fence || p[1] & 1 == 0 {
                        break;
                    }
                }
                reply(out, &[1, 7, u32::from(done != fence)], &[])?;
            }
            // CREATE_RENDERER: the length counts bytes
            8 => {
                data(input, len)?;
            }
            // PING_PROTOCOL_VERSION
            10 => reply(out, &[0, 10], &[])?,
            // PROTOCOL_VERSION
            11 => {
                dwords(input, 1)?;
                reply(out, &[1, 11, 0], &[])?;
            }
            _ => return Err(invalid(&format!("vtest command {cmd}"))),
        }
        let t = &mut times[cmd as usize & 15];
        *t = (t.0 + 1, t.1 + began.elapsed());
    }
}

fn main() {
    let level = std::env::var("VIRGL_LOG").ok().and_then(|v| v.parse().ok()).unwrap_or(log::LevelFilter::Warn);
    let _ = log::set_logger(&Stderr).map(|()| log::set_max_level(level));
    let mut r = match Renderer::new() {
        Ok(r) => r,
        Err(e) => {
            log::error!("{e}");
            std::process::exit(1);
        }
    };
    log::info!("{}", r.gl_info());
    let mut times = Times::default();
    let result = r.ctx_create(CTX, "vtest").map_err(io::Error::other).and_then(|()| {
        serve(&mut r, &mut times, &mut BufReader::with_capacity(1 << 20, io::stdin()), &mut BufWriter::new(io::stdout()))
    });
    for (cmd, (n, t)) in times.iter().enumerate().filter(|(_, t)| t.0 > 0) {
        log::debug!("vtest command {cmd}: {n} times, {t:?}");
    }
    if let Err(e) = result {
        log::error!("{e}");
        std::process::exit(1);
    }
}
