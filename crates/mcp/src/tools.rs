//! What an agent can do.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use engine::keys;
use library::{AgentAccess, NewVm, Source};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::picture;
use crate::server::Out;
use crate::vms::{Desk, Network, Vms};

/// One use of a tool.
pub struct Call {
    pub id: Value,
    pub name: String,
    pub args: Value,
    pub cancelled: Arc<AtomicBool>,
    /// Given by clients that want to hear about progress.
    pub progress: Option<Value>,
}

type Content = Vec<Value>;

const MAX_TEXT: usize = 4000;
/// How long the picture after an action waits for the screen to stop changing.
const SETTLED: Duration = Duration::from_millis(400);
const SETTLE_MAX: Duration = Duration::from_secs(3);

/// The tools for `tools/list`.
pub fn list() -> Value {
    let vm = json!({ "type": "string", "description": "Name of the VM" });
    let x = json!({ "type": "integer", "description": "Pixels from the left edge of the picture" });
    let y = json!({ "type": "integer", "description": "Pixels from the top edge of the picture" });
    let picture = json!({ "type": "boolean", "default": true, "description": "Return a picture of the screen afterwards" });
    let network = json!({ "type": "string", "enum": ["internet", "isolated"], "default": "internet", "description": "internet: only the internet, not the user's PC nor their local network. isolated: no network" });
    let disposable = json!({ "type": "boolean", "default": false, "description": "Delete the VM with everything in it as soon as it is off" });
    let tool = |name: &str, description: &str, properties: Value, required: &[&str], read_only: bool| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false },
            "annotations": { "readOnlyHint": read_only, "destructiveHint": name == "stop_vm", "openWorldHint": false },
        })
    };
    json!([
        tool("list_vms", "Lists the virtual machines on this PC: which are on, which you may use, and the free memory and disk space.", json!({}), &[], true),
        tool(
            "create_vm",
            "Creates a VM of your own, turned off. `alpine` is a small Linux with a text console, ready in seconds (log in as root, no password). `windows` installs Windows 11 from an ISO file of the user, by itself, in half an hour or more. `iso` starts the installer or live system of any other ISO. To get a complete desktop quickly, clone a VM that has one.",
            json!({
                "name": { "type": "string", "description": "Name for the new VM" },
                "system": { "type": "string", "enum": ["alpine", "windows", "iso"] },
                "iso": { "type": "string", "description": "Full path of the ISO file on this PC, for `windows` and `iso`. Ask the user for it" },
                "memory_mib": { "type": "integer", "minimum": 512, "description": "Default: 1024 for alpine, 4096 for windows, 2048 for iso" },
                "cpus": { "type": "integer", "minimum": 1, "maximum": 16, "description": "Default: 2, or 4 for windows" },
                "disk_gib": { "type": "integer", "minimum": 1, "maximum": 1024, "description": "Size of its disk; it only takes up what is written. Default: 8 for alpine, 64 for windows, 32 for iso" },
                "network": network,
                "disposable": disposable,
            }),
            &["name", "system"],
            false,
        ),
        tool(
            "clone_vm",
            "Copies a VM that is off, with its disks, into a new VM of your own. Use it to work on a copy and leave the original as it is. Large disks take minutes.",
            json!({ "from": { "type": "string", "description": "Name of the VM to copy" }, "name": { "type": "string", "description": "Name for the copy" }, "network": network, "disposable": disposable }),
            &["from", "name"],
            false,
        ),
        tool("start_vm", "Turns a VM on and returns the first picture of its screen. The system in it needs from seconds to minutes until it is ready: use wait.", json!({ "vm": vm }), &["vm"], false),
        tool(
            "stop_vm",
            "Shuts a VM down as its power button would, and waits until it is off. If the system asks something first, returns its screen. The VM is kept unless it is disposable.",
            json!({ "vm": vm, "force": { "type": "boolean", "default": false, "description": "Cut the power instead. Loses unsaved work and can damage files" } }),
            &["vm"],
            false,
        ),
        tool("screenshot", "Returns a picture of the screen of a VM.", json!({ "vm": vm }), &["vm"], true),
        tool(
            "wait",
            "Lets time pass, then returns a picture of the screen.",
            json!({
                "vm": vm,
                "seconds": { "type": "number", "minimum": 0, "maximum": 60, "default": 5 },
                "until_still": { "type": "boolean", "default": false, "description": "Return earlier, once the screen has not changed for 3 seconds" },
            }),
            &["vm"],
            true,
        ),
        tool(
            "click",
            "Moves the mouse to a point and clicks.",
            json!({
                "vm": vm, "x": x, "y": y,
                "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                "count": { "type": "integer", "minimum": 1, "maximum": 3, "default": 1, "description": "2 for a double click" },
                "picture": picture,
            }),
            &["vm", "x", "y"],
            false,
        ),
        tool("move_mouse", "Moves the mouse without clicking, to see a tooltip or open a submenu.", json!({ "vm": vm, "x": x, "y": y, "picture": picture }), &["vm", "x", "y"], false),
        tool(
            "drag",
            "Presses the left button at one point, moves to another and lets go.",
            json!({ "vm": vm, "from_x": x, "from_y": y, "to_x": x, "to_y": y, "picture": picture }),
            &["vm", "from_x", "from_y", "to_x", "to_y"],
            false,
        ),
        tool(
            "scroll",
            "Turns the mouse wheel over a point.",
            json!({ "vm": vm, "x": x, "y": y, "notches": { "type": "integer", "minimum": -50, "maximum": 50, "description": "Positive scrolls down, negative up" }, "picture": picture }),
            &["vm", "x", "y", "notches"],
            false,
        ),
        tool(
            "type_text",
            "Types text into whatever has the focus. A line break presses Enter. Only the characters of a US keyboard, up to 4000 at a time.",
            json!({ "vm": vm, "text": { "type": "string" }, "picture": picture }),
            &["vm", "text"],
            false,
        ),
        tool(
            "press_keys",
            "Presses keys, one combination after the other: `[\"ctrl+s\"]`, `[\"down\", \"down\", \"enter\"]`. Names: a-z, 0-9, f1-f12, enter, esc, tab, space, backspace, delete, insert, home, end, pageup, pagedown, up, down, left, right, ctrl, shift, alt, altgr, win, menu, printscreen, capslock.",
            json!({ "vm": vm, "keys": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 100 }, "picture": picture }),
            &["vm", "keys"],
            false,
        ),
    ])
}

pub fn exists(name: &str) -> bool {
    list().as_array().is_some_and(|l| l.iter().any(|t| t["name"] == name))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    name: String,
    system: String,
    iso: Option<PathBuf>,
    memory_mib: Option<u64>,
    cpus: Option<u32>,
    disk_gib: Option<u64>,
    #[serde(default)]
    network: Net,
    #[serde(default)]
    disposable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clone_ {
    from: String,
    name: String,
    #[serde(default)]
    network: Net,
    #[serde(default)]
    disposable: bool,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Net {
    #[default]
    Internet,
    Isolated,
}

impl From<Net> for Network {
    fn from(n: Net) -> Self {
        match n {
            Net::Internet => Network::Internet,
            Net::Isolated => Network::Isolated,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    vm: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    vm: String,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    vm: String,
    #[serde(default = "five")]
    seconds: f64,
    #[serde(default)]
    until_still: bool,
}

fn five() -> f64 {
    5.0
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Click {
    vm: String,
    x: i64,
    y: i64,
    #[serde(default)]
    button: Button,
    #[serde(default = "one")]
    count: u32,
    #[serde(default = "yes")]
    picture: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    vm: String,
    x: i64,
    y: i64,
    #[serde(default = "yes")]
    picture: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Drag {
    vm: String,
    from_x: i64,
    from_y: i64,
    to_x: i64,
    to_y: i64,
    #[serde(default = "yes")]
    picture: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scroll {
    vm: String,
    x: i64,
    y: i64,
    notches: i32,
    #[serde(default = "yes")]
    picture: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Type {
    vm: String,
    text: String,
    #[serde(default = "yes")]
    picture: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Press {
    vm: String,
    keys: Vec<String>,
    #[serde(default = "yes")]
    picture: bool,
}

fn text(t: impl Into<String>) -> Value {
    json!({ "type": "text", "text": t.into() })
}

/// The screen as it is.
fn look(desk: &Desk) -> Result<Content> {
    let Some(shot) = desk.first_shot() else { return Ok(vec![text("The screen shows nothing yet.")]) };
    let (w, h) = picture::size_for(shot.width, shot.height);
    Ok(vec![text(format!("Screen, {w}x{h}:")), json!({ "type": "image", "data": desk.encode(&shot)?, "mimeType": "image/png" })])
}

/// The screen once it shows what an action did.
fn after(desk: &Desk, wanted: bool, cancelled: &AtomicBool) -> Result<Content> {
    if !wanted {
        return Ok(vec![text("Done.")]);
    }
    sleep(Duration::from_millis(150));
    desk.settle(SETTLED, SETTLE_MAX, cancelled);
    look(desk)
}

/// Pixels of the picture to the units of the pointer, 0 to 32767 across the screen.
fn point(desk: &Desk, x: i64, y: i64) -> Result<(u32, u32)> {
    let shot = desk.first_shot().context("the screen shows nothing yet")?;
    let (w, h) = picture::size_for(shot.width, shot.height);
    ensure!((0..w as i64).contains(&x) && (0..h as i64).contains(&y), "({x}, {y}) is outside the picture, which is {w}x{h}");
    let units = |v: i64, size: u32| ((2 * v as u64 + 1) * 32768 / (2 * size as u64)) as u32;
    Ok((units(x, w), units(y, h)))
}

fn combination(text: &str) -> Result<Vec<keys::Key>> {
    // The plus key itself, alone or at the end: "+", "ctrl++".
    let (rest, plus) = match text.strip_suffix('+') {
        Some("") => ("", true),
        Some(rest) if rest.ends_with('+') => (&rest[..rest.len() - 1], true),
        _ => (text, false),
    };
    let mut out = Vec::new();
    for name in rest.split('+').filter(|_| !rest.is_empty()) {
        out.push(keys::named(name.trim()).with_context(|| format!("there is no key called \"{name}\""))?);
    }
    if plus {
        out.extend([keys::named("shift").unwrap(), keys::named("=").unwrap()]);
    }
    ensure!((1..=6).contains(&out.len()), "\"{text}\" is not a combination of keys");
    Ok(out)
}

pub fn run(call: &Call, vms: &mut Vms, out: &Out) -> Result<Content> {
    fn args<T: DeserializeOwned>(call: &Call) -> Result<T> {
        serde_json::from_value(call.args.clone()).map_err(|e| anyhow::anyhow!("wrong arguments for {}: {e}", call.name))
    }
    let mut steps = 0;
    let mut told = Instant::now();
    let mut progress = |message: String, now: bool| {
        if let Some(token) = &call.progress
            && (now || told.elapsed() > Duration::from_secs(1))
        {
            (steps, told) = (steps + 1, Instant::now());
            out.send(&json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progressToken": token, "progress": steps, "message": message } }));
        }
    };
    match call.name.as_str() {
        "list_vms" => {
            args::<Nothing>(call)?;
            Ok(vec![text(describe(vms))])
        }
        "create_vm" => {
            let a: Create = args(call)?;
            let iso = || -> Result<PathBuf> {
                let iso = a.iso.clone().context("this system needs `iso`, the full path of an ISO file. Ask the user for it")?;
                ensure!(iso.is_absolute() && iso.is_file(), "there is no file {}", iso.display());
                Ok(iso)
            };
            let (source, memory, cpus, disk) = match a.system.as_str() {
                "alpine" => (Source::Alpine, 1024, 2, 8),
                "windows" => (Source::Windows { iso: iso()?, unattended: true }, 4096, 4, 64),
                "iso" => (Source::Iso(iso()?), 2048, 2, 32),
                other => bail!("there is no system called \"{other}\": use alpine, windows or iso"),
            };
            let (cpus, disk) = (a.cpus.unwrap_or(cpus), a.disk_gib.unwrap_or(disk));
            ensure!((1..=16).contains(&cpus) && (1..=1024).contains(&disk), "`cpus` goes from 1 to 16 and `disk_gib` from 1 to 1024");
            // The machine takes memory in steps of 2 MiB.
            let memory_mib = a.memory_mib.unwrap_or(memory).max(512) / 2 * 2;
            let new = NewVm { name: a.name.clone(), memory_mib, cpus, source, disk_size_mib: disk << 10, resolution: Some((1280, 800)), gpu: false };
            let vm = vms.create(new, a.network.into(), a.disposable, &mut |m| progress(m.into(), true))?;
            Ok(vec![text(format!("Created \"{}\", with {} MiB of memory. It is off: turn it on with start_vm.", vm.config.name, vm.config.memory_mib))])
        }
        "clone_vm" => {
            let a: Clone_ = args(call)?;
            vms.duplicate(&a.from, &a.name, a.network.into(), a.disposable, &mut |done, total| progress(format!("Copied {} of {} MiB", done >> 20, total >> 20), false))?;
            Ok(vec![text(format!("Created \"{}\", a copy of \"{}\". It is off: turn it on with start_vm.", a.name, a.from))])
        }
        "start_vm" => {
            let a: Only = args(call)?;
            let was_off = vms.start(&a.vm)?;
            let desk = vms.desk(&a.vm)?;
            if was_off {
                desk.settle(Duration::from_secs(1), Duration::from_secs(8), &call.cancelled);
            }
            let mut content = vec![text(if was_off { "It is on now." } else { "It was on already." })];
            content.extend(look(&desk)?);
            Ok(content)
        }
        "stop_vm" => {
            let a: Stop = args(call)?;
            match vms.stop(&a.vm, a.force, &call.cancelled)? {
                Ok(done) => Ok(vec![text(done)]),
                Err(still_on) => {
                    let mut content = vec![text(still_on)];
                    content.extend(look(&vms.desk(&a.vm)?)?);
                    Ok(content)
                }
            }
        }
        "screenshot" => {
            let a: Only = args(call)?;
            look(&vms.desk(&a.vm)?)
        }
        "wait" => {
            let a: Wait = args(call)?;
            ensure!((0.0..=60.0).contains(&a.seconds), "`seconds` goes from 0 to 60");
            let max = Duration::from_secs_f64(a.seconds);
            let desk = vms.desk(&a.vm)?;
            if a.until_still {
                desk.settle(Duration::from_secs(3), max, &call.cancelled);
            } else {
                let until = Instant::now() + max;
                while Instant::now() < until && !call.cancelled.load(Ordering::SeqCst) {
                    sleep(Duration::from_millis(50).min(until.saturating_duration_since(Instant::now())));
                }
            }
            // It may have gone off meanwhile.
            look(&vms.desk(&a.vm)?)
        }
        "click" => {
            let a: Click = args(call)?;
            ensure!((1..=3).contains(&a.count), "`count` goes from 1 to 3");
            let desk = vms.desk(&a.vm)?;
            let (x, y) = point(&desk, a.x, a.y)?;
            let button = [1, 2, 4][a.button as usize];
            desk.pointer.abs(x, y);
            // Programs that react to the pointer passing over need to see it there first.
            sleep(Duration::from_millis(100));
            for _ in 0..a.count {
                desk.pointer.buttons(button);
                sleep(Duration::from_millis(60));
                desk.pointer.buttons(0);
                sleep(Duration::from_millis(60));
            }
            after(&desk, a.picture, &call.cancelled)
        }
        "move_mouse" => {
            let a: Move = args(call)?;
            let desk = vms.desk(&a.vm)?;
            let (x, y) = point(&desk, a.x, a.y)?;
            desk.pointer.abs(x, y);
            after(&desk, a.picture, &call.cancelled)
        }
        "drag" => {
            let a: Drag = args(call)?;
            let desk = vms.desk(&a.vm)?;
            let (from, to) = (point(&desk, a.from_x, a.from_y)?, point(&desk, a.to_x, a.to_y)?);
            desk.pointer.abs(from.0, from.1);
            sleep(Duration::from_millis(100));
            desk.pointer.buttons(1);
            sleep(Duration::from_millis(100));
            const STEPS: i64 = 20;
            for i in 1..=STEPS {
                let between = |a: u32, b: u32| (a as i64 + (b as i64 - a as i64) * i / STEPS) as u32;
                desk.pointer.abs(between(from.0, to.0), between(from.1, to.1));
                sleep(Duration::from_millis(15));
            }
            sleep(Duration::from_millis(100));
            desk.pointer.buttons(0);
            after(&desk, a.picture, &call.cancelled)
        }
        "scroll" => {
            let a: Scroll = args(call)?;
            ensure!((-50..=50).contains(&a.notches), "`notches` goes from -50 to 50");
            let desk = vms.desk(&a.vm)?;
            let (x, y) = point(&desk, a.x, a.y)?;
            desk.pointer.abs(x, y);
            sleep(Duration::from_millis(100));
            for _ in 0..a.notches.abs() {
                desk.pointer.wheel(-a.notches.signum());
                sleep(Duration::from_millis(20));
            }
            after(&desk, a.picture, &call.cancelled)
        }
        "type_text" => {
            let a: Type = args(call)?;
            let typed = a.text.replace("\r\n", "\n").replace('\r', "\n");
            ensure!(typed.chars().count() <= MAX_TEXT, "that is more than {MAX_TEXT} characters; type it in parts");
            let mut unknown: Vec<char> = typed.chars().filter(|c| keys::character(*c).is_none()).collect();
            unknown.sort_unstable();
            unknown.dedup();
            ensure!(unknown.is_empty(), "nothing was typed: a US keyboard has no key for {}", unknown.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(", "));
            let desk = vms.desk(&a.vm)?;
            desk.type_text(&typed);
            after(&desk, a.picture, &call.cancelled)
        }
        "press_keys" => {
            let a: Press = args(call)?;
            ensure!((1..=100).contains(&a.keys.len()), "`keys` takes from 1 to 100 combinations");
            // All of them are understood before the first one is pressed.
            let all = a.keys.iter().map(|k| combination(k)).collect::<Result<Vec<_>>>()?;
            let desk = vms.desk(&a.vm)?;
            for combination in &all {
                keys::press(&desk.keyboard, combination, Duration::from_millis(30));
            }
            after(&desk, a.picture, &call.cancelled)
        }
        other => bail!("there is no tool called {other}"),
    }
}

fn describe(vms: &Vms) -> String {
    let mut out = String::new();
    for vm in vms.list() {
        let c = &vm.config;
        let state = if engine::is_running(&vm.dir) { "on" } else { "off" };
        let access = match c.agents.access {
            AgentAccess::No => "you may not use it unless the user allows it",
            AgentAccess::Allowed => "the user lets you use it",
            AgentAccess::Created => "created by an agent, you may use it",
        };
        let network = match (c.net.enabled, c.net.host_access || c.net.lan_access) {
            (false, _) => "no network",
            (true, false) => "internet only",
            (true, true) => "internet and local network",
        };
        let disposable = if c.agents.disposable { ", disposable" } else { "" };
        out += &format!("- \"{}\": {state}, {access}. {} MiB of memory, {} CPUs, {network}{disposable}.\n", c.name, c.memory_mib, c.cpus);
    }
    if out.is_empty() {
        out = "There are no VMs yet. Create one with create_vm.\n".into();
    }
    let free = engine::host::free_disk(&library::default_root()).map(|b| format!(" and {} GB of disk", b >> 30)).unwrap_or_default();
    out + &format!("This PC has {} MiB of memory{free} free.", engine::host::memory_mib().1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations_of_keys() {
        let key = |n| keys::named(n).unwrap();
        assert_eq!(combination("Ctrl+Shift+Esc").unwrap(), [key("ctrl"), key("shift"), key("esc")]);
        assert_eq!(combination("ctrl++").unwrap(), [key("ctrl"), key("shift"), key("=")]);
        assert_eq!(combination("+").unwrap().len(), 2);
        assert!(["", "ctrl+", "hyper+a", "a+b+c+d+e+f+g"].iter().all(|t| combination(t).is_err()));
    }

    #[test]
    fn every_tool_is_described_and_done() {
        let tmp = tempfile::tempdir().unwrap();
        let mut vms = Vms::new(library::Library::new(tmp.path()));
        for t in list().as_array().unwrap() {
            let schema = &t["inputSchema"];
            for r in schema["required"].as_array().unwrap() {
                assert!(schema["properties"].get(r.as_str().unwrap()).is_some(), "{r} of {}", t["name"]);
            }
            // With something for every argument it gets past reading them.
            let args = schema["properties"].as_object().unwrap().iter().map(|(k, p)| {
                let v = match p["type"].as_str().unwrap() {
                    "string" => p["enum"].get(0).cloned().unwrap_or(json!("x")),
                    "integer" | "number" => json!(1),
                    "boolean" => json!(false),
                    _ => json!(["a"]),
                };
                (k.clone(), v)
            });
            let mut args: serde_json::Map<_, _> = args.collect();
            if t["name"] == "create_vm" {
                args.insert("system".into(), json!("iso"));
            }
            let call = Call { id: json!(1), name: t["name"].as_str().unwrap().into(), args: args.into(), cancelled: Arc::default(), progress: None };
            let says = run(&call, &mut vms, &Out::to_nowhere()).map_or_else(|e| e.to_string(), |_| String::new());
            assert!(!says.contains("arguments") && !says.contains("no tool"), "{}: {says}", t["name"]);
        }
    }
}
