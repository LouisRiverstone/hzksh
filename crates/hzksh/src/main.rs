use std::process::ExitCode;

use hzksh::exec::run_line;
use hzksh::shell::{Shell, Vars};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let Some(source) = args.get(2).filter(|_| args[1] == "-c") else {
        println!("hzksh {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mut shell = Shell::new(Vars::from_env(), cwd);
    let status = run_line(&mut shell, source);
    ExitCode::from(u8::try_from(status & 0xff).unwrap_or(1))
}
