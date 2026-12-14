use crate::error::Result;
use crate::pkgmanager::{CommandOutput, CommandRunner};

mod basic;
mod batch;

struct FakeAppsRunner;
impl CommandRunner for FakeAppsRunner {
    fn is_available(&self, program: &str) -> bool {
        program == "flatpak"
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        if program == "flatpak" && args.contains(&"list") {
            return Ok(CommandOutput {
                status_code: 0,
                stdout: "com.discordapp.Discord\tDiscord\n".into(),
                stderr: String::new(),
            });
        }
        Ok(CommandOutput {
            status_code: 1,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}
