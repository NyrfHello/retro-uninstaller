use clap::Parser;
use smfl::cli::Cli;

fn main() {
    let cli = Cli::parse();
    if let Err(err) = smfl::run(cli) {
        eprintln!("error: {err}");
        std::process::exit(err.exit_code());
    }
}
