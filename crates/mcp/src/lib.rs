//! SharpnessVM for AI agents: an MCP server over standard input and output, one per agent. It is a client of the engine
//! like the app, and everything stays on this PC. See `docs/mcp.md`.

pub mod connect;
mod folders;
mod lab;
mod picture;
pub mod server;
mod tools;
mod vms;
mod zip;
