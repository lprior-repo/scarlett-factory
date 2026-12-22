use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use sql_fixture_loader::{parse_args, run};

fn main() -> ExitCode {
    let config = match parse_args(env::args().skip(1)) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(io::stderr(), "{err}");
            return ExitCode::from(2);
        }
    };

    match run(&config) {
        Ok(Some(rendered)) => {
            if let Err(err) = io::stdout().write_all(rendered.as_bytes()) {
                let _ = writeln!(io::stderr(), "{err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr(), "{err}");
            ExitCode::FAILURE
        }
    }
}
