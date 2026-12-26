//! Reads the work of the programs (ExecIndirect2): resources and command streams.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use crate::bytes::{u32_at, u64_at};
use crate::gpu::{Gpu, Guest};
use crate::info;
use crate::task::{Record, Task};

const ENCODER_INFO: u8 = 4;

/// Notes which commands and objects the guest uses, and keeps its shaders, to know what is missing.
pub struct Census {
    folder: PathBuf,
    counts: BTreeMap<String, u64>,
    seen: HashSet<u64>,
    works: u64,
}

impl Census {
    pub fn new(folder: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&folder)?;
        Ok(Self { folder, counts: BTreeMap::new(), seen: HashSet::new(), works: 0 })
    }

    pub fn count(&mut self, what: String) {
        *self.counts.entry(what).or_default() += 1;
    }

    /// Writes `data` once for each different content.
    fn keep(&mut self, kind: &str, data: &[u8]) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        data.hash(&mut h);
        let hash = h.finish();
        if self.seen.insert(hash) {
            let _ = std::fs::write(self.folder.join(format!("{kind}-{hash:016x}.bin")), data);
        }
    }

    fn object(&mut self, task: &Task, r: &Record) {
        let kind = if r.kind == 7 { format!("object 7.{}", u32_at(&r.data, 0)) } else { format!("object {}", r.kind) };
        match r.kind {
            6 => {
                if let Some(code) = task.read(u64_at(&r.data, 0), u32_at(&r.data, 8) as usize) {
                    self.keep("shader", &code);
                }
            }
            7 => self.keep(&format!("state{}", u32_at(&r.data, 0)), &r.data),
            2 | 3 | 5 | 8 | 9 => self.keep(&format!("texture{}", r.kind), &r.data),
            _ => {}
        }
        self.count(kind);
    }

    pub fn save(&self) {
        let text: String = self.counts.iter().map(|(k, n)| format!("{n:>8}  {k}\n")).collect();
        let _ = std::fs::write(self.folder.join("counts.txt"), text);
    }
}

/// Runs one piece of work. `None` = it cannot be read.
pub fn run(guest: Guest, payload: &[u8], gpu: Option<&mut Gpu>, census: Option<&mut Census>) -> Option<()> {
    let task = guest.task;
    let (resources, buffers) = (u32_at(payload, 4) as usize, u32_at(payload, 8) as usize);
    let list = payload.get(12..)?;
    let streams = list.get(resources.checked_mul(24)?..)?;
    let mut census = census;
    if let Some(c) = census.as_deref_mut() {
        c.works += 1;
        for r in list.chunks_exact(24).take(resources) {
            if let Some(r) = task.record(u32_at(r, 0)) {
                c.object(task, &r);
            }
        }
    }
    let mut all = Vec::new();
    for s in streams.chunks_exact(16).take(buffers) {
        let stream = task.read(u64_at(s, 0), usize::try_from(u64_at(s, 8)).ok()?)?;
        let encoder = *stream.get(4)?;
        let end = (u32_at(&stream, 0) as usize).min(stream.len());
        let mut at = 8;
        while at + 8 <= end {
            let (command, length) = (u32_at(&stream, at), u32_at(&stream, at + 4) as usize);
            let data = stream.get(at + 8..at.checked_add(length)?)?; // a length under 8 is refused too
            if encoder == ENCODER_INFO {
                answer(task, command, data);
            }
            if let Some(c) = census.as_deref_mut() {
                c.count(format!("encoder {encoder} command {command:#05x} length {length}"));
                // The refs of pipelines: their functions are not among the resources.
                if matches!((encoder, command), (0, 0x74) | (1, 0xD0)) {
                    let pipeline = task.record(u32_at(data, 0));
                    for r in pipeline.iter() {
                        c.object(task, r);
                        for f in functions(r) {
                            if let Some(f) = task.record(f) {
                                c.object(task, &f);
                            }
                        }
                    }
                }
                if (encoder, command) == (0, 0x1A) {
                    c.keep("pass", data);
                }
            }
            at += length;
        }
        all.push(stream);
    }
    if let Some(gpu) = gpu {
        gpu.run(guest, list.get(..resources * 24)?, &all)?;
    }
    if let Some(c) = census.filter(|c| c.works % 64 == 1) {
        c.save();
    }
    Some(())
}

/// References to the functions of a pipeline.
fn functions(pipeline: &Record) -> Vec<u32> {
    let (kind, blob) = (u32_at(&pipeline.data, 0), pipeline.data.get(16..).unwrap_or_default());
    let keys: &[u8] = if kind == 14 { &[1, 2] } else { &[0] };
    let count = usize::from(blob.first().copied().unwrap_or(0));
    let properties = blob.get(1..).unwrap_or_default().chunks_exact(6).take(count);
    properties.filter(|p| keys.contains(&p[0])).map(|p| u32_at(p, 2)).collect()
}

/// Questions about pipelines.
fn answer(task: &Task, command: u32, data: &[u8]) {
    let mut reply = Vec::new();
    match command {
        450 => {
            reply.extend(u64::from(info::MAX_THREADS).to_le_bytes());
            reply.extend(u64::from(info::SIMD_WIDTH).to_le_bytes());
            reply.extend([0; 12]);
        }
        457 => {
            reply.extend(info::MAX_THREADS.to_le_bytes());
            reply.extend([0; 8]);
        }
        _ => return log::warn!("macgpu: question {command} without an answer"),
    }
    let buffer = task.record(u32_at(data, 4)).filter(|r| r.kind == 1);
    let at = buffer.map(|b| (u64::from(u32_at(&b.data, 8)) << 12) + u64_at(data, 8));
    if at.and_then(|at| task.write(at, &reply)).is_none() {
        log::warn!("macgpu: no place for the answer to {command}");
    }
}
