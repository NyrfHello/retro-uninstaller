mod aliases_and_orphans;
mod desktop_and_systemd;
mod health;
mod residuals;

use super::*;
use crate::pkgmanager::{CommandOutput, CommandRunner};

struct EmptyRunner;
impl CommandRunner for EmptyRunner {
    fn is_available(&self, _program: &str) -> bool {
        false
    }
    fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput> {
        Ok(CommandOutput {
            status_code: 1,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}
