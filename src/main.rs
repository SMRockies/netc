use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match netc::cli::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{} {:#}", netc::util::red("netc:"), error);
            ExitCode::from(1)
        }
    }
}
