//! A whole analysis through the helper: everything but what is seen from outside, which goes in the same [`Analysis`].

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::analysis::{Analysis, Sample, Source, compare_items, now_us};
use crate::client::{Client, Error};
use crate::text::clean;

pub struct Job<'a> {
    /// Name of the file, for the report.
    pub name: &'a str,
    pub data: &'a [u8],
    /// Where to put it in the VM.
    pub path: &'a str,
    /// What to run; the path itself, between quotes, if there is nothing special to do.
    pub command: Option<&'a str>,
    pub seconds: u32,
}

/// The function that gives [`Client::new`] the events for `analysis`, which others can look at while they arrive.
pub fn collect(analysis: &Arc<Mutex<Analysis>>) -> impl FnMut(crate::proto::Batch) + Send + 'static {
    let analysis = analysis.clone();
    move |batch| analysis.lock().unwrap().add_batch(batch)
}

/// Puts the sample in the VM, runs it watched, and compares what starts by itself before and after. If something fails halfway, what
/// was seen so far stays in `analysis`, with a note.
pub fn examine<S: Read + Write>(client: &mut Client<S>, analysis: &Arc<Mutex<Analysis>>, job: &Job) -> Result<(), Error> {
    let command = job.command.map_or_else(|| format!("\"{}\"", job.path), str::to_owned);
    let sha256 = Sha256::digest(job.data).iter().map(|b| format!("{b:02x}")).collect();
    analysis.lock().unwrap().sample = Sample { name: clean(job.name), size: job.data.len() as u64, sha256, command: clean(&command), ..Sample::default() };
    let result = run(client, analysis, job, &command);
    let mut a = analysis.lock().unwrap();
    if let Err(e) = &result {
        a.note(format!("the analysis did not finish: {e}"));
    }
    a.ended_us = now_us();
    a.sort();
    result
}

fn run<S: Read + Write>(client: &mut Client<S>, analysis: &Arc<Mutex<Analysis>>, job: &Job, command: &str) -> Result<(), Error> {
    let hello = client.hello(Duration::from_secs(30))?;
    {
        let mut a = analysis.lock().unwrap();
        a.system = hello.system;
        a.set_guest_clock(hello.now_us);
    }
    client.put(job.path, job.data)?;
    let (before, problems) = client.persistence()?;
    client.start_monitor()?;
    let end = client.run_sample(command, job.seconds, |_| {
        let mut a = analysis.lock().unwrap();
        a.sample.ran = true;
        a.cover(Source::Guest);
    });
    // Also if the sample failed: what was seen must not be lost.
    let totals = client.stop_monitor();
    let end = end?;
    let totals = totals?;
    let after = client.persistence();
    let mut a = analysis.lock().unwrap();
    a.sample.exit_code = end.code;
    a.sample.still_running = end.still_running;
    a.totals = totals;
    for p in problems {
        a.note(format!("could not be read before the run: {p}"));
    }
    let (after, problems) = after?;
    for p in problems {
        a.note(format!("could not be read after the run: {p}"));
    }
    a.add_changes(Source::Guest, compare_items(&before, &after));
    Ok(())
}
