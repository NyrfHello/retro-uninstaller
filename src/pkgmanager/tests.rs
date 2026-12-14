use super::*;
use std::collections::HashMap;

mod aliases_and_owners;
mod managers;

struct FakeRunner {
    bins: Vec<&'static str>,
    responses: HashMap<String, CommandOutput>,
}

impl FakeRunner {
    fn new(bins: Vec<&'static str>) -> Self {
        Self {
            bins,
            responses: HashMap::new(),
        }
    }

    fn with_cmd(mut self, program: &str, args: &[&str], code: i32, stdout: &str) -> Self {
        let key = format!("{program} {}", args.join(" "));
        self.responses.insert(
            key,
            CommandOutput {
                status_code: code,
                stdout: stdout.to_string(),
                stderr: String::new(),
            },
        );
        self
    }
}

impl CommandRunner for FakeRunner {
    fn is_available(&self, program: &str) -> bool {
        self.bins.contains(&program)
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let key = format!("{program} {}", args.join(" "));
        Ok(self.responses.get(&key).cloned().unwrap_or(CommandOutput {
            status_code: 1,
            stdout: String::new(),
            stderr: "not mocked".into(),
        }))
    }
}
