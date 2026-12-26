//! `sharpnessvm-mcp [--home <folder of the VMs>]`: the MCP server, started by the agent's program.
//! `sharpnessvm-mcp [--home <folder of the VMs>] connect <claude | codex | cursor>`: tells that program about it.

use std::path::PathBuf;

use mcp::connect::Program;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).target(env_logger::Target::Stderr).init();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--home") && args.len() >= 2 {
        // The engines started from here read it too.
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("SHARPNESSVM_HOME", PathBuf::from(&args[1])) };
        args.drain(..2);
    }
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => mcp::server::run(),
        ["connect", name] if Program::from_key(name).is_some() => {
            let program = Program::from_key(name).unwrap();
            match program.connect(&library::default_root()) {
                Ok(()) => println!("{} can use SharpnessVM from its next session on.", program.name()),
                Err(e) => {
                    eprintln!("{e:#}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("sharpnessvm-mcp [--home <folder of the VMs>] [connect <claude | codex | cursor>]");
            std::process::exit(2);
        }
    }
}
