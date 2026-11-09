use std::process::ExitCode;

use clap::Parser;
use stenora::cli::{Cli, Command};

fn main() -> ExitCode {
    // Parsing (and clap's own usage/help exits) belongs in the binary, not in
    // the library: `run_ts` returns typed errors rather than exiting.
    let cli = Cli::parse();

    let result = match cli.command {
        Command::Ts(args) => stenora::cli::run_ts(args),
        Command::Config(args) => stenora::cli::run_config(args),
        Command::Play(args) => stenora::cli::run_play(args),
        Command::Serve(args) => stenora::cli::run_serve(args),
        Command::Tui(args) => stenora::cli::run_tui(args),
        Command::Db(args) => stenora::cli::run_db(args),
        Command::Queue(args) => stenora::cli::run_queue(args),
        Command::Client(args) => stenora::cli::run_client(args),
        Command::GenerateOxt(args) => stenora::cli::run_generate_oxt(args),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
