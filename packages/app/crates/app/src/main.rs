use std::process::ExitCode;

fn main() -> ExitCode {
    match devryan_app::options::Options::read(std::env::args().skip(1)) {
        Ok(options) => devryan_app::window::run(options),
        Err(refused) => {
            eprintln!("devryan-app: {refused}");
            ExitCode::from(64)
        }
    }
}
