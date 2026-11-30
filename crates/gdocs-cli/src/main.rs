//! `gdocs` binary entry point.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let json = gdocs_cli::args_request_json(std::env::args_os());
    match gdocs_cli::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                println!("{}", gdocs_cli::error_envelope(&err).to_json_string());
                return ExitCode::FAILURE;
            }
            if let Some(clap_err) = err.downcast_ref::<clap::Error>() {
                let _ = clap_err.print();
                let code = u8::try_from(clap_err.exit_code()).unwrap_or(2);
                return ExitCode::from(code);
            }
            eprintln!("Error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
