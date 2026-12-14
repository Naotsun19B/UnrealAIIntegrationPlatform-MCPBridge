//! Entry point of the MCP bridge. Dispatches to subcommands; no arguments or `serve` runs the
//! MCP server.

mod cli;
mod config;
mod guides;
mod http;
mod lifecycle;
mod log;
mod mcp;
mod platform;
mod tools;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(cli::run(&arguments));
}
