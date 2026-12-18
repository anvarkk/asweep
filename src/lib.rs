#![forbid(unsafe_code)]

pub mod adapters;
pub mod cli;
pub mod commands;
pub mod config;
pub mod core;
pub mod error;
pub mod ignore_rules;
pub mod model;
pub mod paths;
pub mod tui;

use clap::Parser;

/// Entry point shared by the `asweep` and `agentsweep` binaries.
pub fn run() -> i32 {
    let cli = cli::Cli::parse();
    commands::dispatch(cli)
}
