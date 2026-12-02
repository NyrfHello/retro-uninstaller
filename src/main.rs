use clap::Parser;
use retro_uninstaller::cli::Cli;

fn main() {
    let cli = Cli::parse();
    if let Err(err) = retro_uninstaller::run(cli) {
        eprintln!("error: {err}");
        std::process::exit(err.exit_code());
    }
}
