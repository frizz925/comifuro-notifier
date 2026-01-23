use std::{io::Write, process::ExitCode, sync::mpsc::channel};

use comifuro_notifier::{cmd, config::Config, logging, messages::load_messages};
use tracing::error;

const DEFAULT_PROGRAM: &str = "comifuro-notifier";

fn main() -> ExitCode {
    dotenv::dotenv().ok();
    logging::setup_logging();

    let (tx, rx) = channel();
    ctrlc::set_handler(move || tx.send(()).unwrap()).unwrap();

    let cfg = Config::load().unwrap();
    let messages = load_messages().unwrap();

    let mut args = std::env::args();
    let program = args.next().unwrap_or(DEFAULT_PROGRAM.to_string());
    let result = match args.next().as_deref() {
        Some("event-notifier") => cmd::event_notifier::run(cfg, messages, rx),
        Some("websocket-listener") => cmd::websocket_listener::run(cfg, messages, rx),
        _ => {
            let mut stderr = std::io::stderr();
            writeln!(stderr, "Usage: {program} <command>").unwrap();
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            error!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
