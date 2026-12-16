use std::process::ExitCode;

fn main() -> ExitCode {
    hzksh::run(hzksh::bundled_plugins())
}
