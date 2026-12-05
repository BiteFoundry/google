//! `gdocs` binary entry point.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::process::ExitCode;

use bitefoundry_runtime::cli::{
    needs_multi_thread_runtime, run_with_adaptive_runtime, try_fast_help_or_version,
};

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if let Some(version_line) =
        try_fast_help_or_version(&raw_args, "gdocs", env!("CARGO_PKG_VERSION"))
    {
        println!("{version_line}");
        return ExitCode::SUCCESS;
    }

    let json = gdocs_cli::args_request_json(std::env::args_os());
    let multi_thread = needs_multi_thread_runtime(
        std::env::args_os(),
        gdocs_cli::FLAGS_WITH_VALUE,
        gdocs_cli::MULTI_THREAD_CMDS,
    );
    match run_with_adaptive_runtime(multi_thread, gdocs_cli::run) {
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
