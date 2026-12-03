use std::collections::BTreeSet;

use crate::error::Result;
use crate::pkgmanager::CommandRunner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    pub comm: String,
    pub cmdline: String,
}

/// Finds running processes matching any query term via `pgrep -fa -i --`,
/// excluding the current process, its ancestor tree, and any `retro-uninstaller` process.
pub fn find_running_processes(terms: &[String], runner: &dyn CommandRunner) -> Vec<RunningProcess> {
    if !runner.is_available("pgrep") {
        return Vec::new();
    }
    let excluded_pids = collect_self_and_ancestors();
    let self_exe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let mut seen_pids = BTreeSet::new();
    let mut out = Vec::new();

    for term in terms {
        let trimmed = term.trim();
        if trimmed.len() < 3 {
            continue;
        }
        let pattern = escape_pgrep_ere(trimmed);
        let Ok(res) = runner.run("pgrep", &["-fa", "-i", "--", &pattern]) else {
            continue;
        };
        if res.status_code != 0 {
            continue;
        }
        for line in res.stdout.lines() {
            let trimmed_line = line.trim();
            if trimmed_line.is_empty() {
                continue;
            }
            let mut parts = trimmed_line.splitn(2, char::is_whitespace);
            let Some(pid_str) = parts.next() else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            if excluded_pids.contains(&pid) || !seen_pids.insert(pid) {
                continue;
            }
            let cmdline = parts.next().unwrap_or("").trim().to_string();
            let first_tok = cmdline.split_whitespace().next().unwrap_or("");
            let comm = std::path::Path::new(first_tok)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(first_tok)
                .to_string();
            if comm == "retro-uninstaller"
                || cmdline.contains("retro-uninstaller")
                || exe_matches_self(pid, self_exe.as_deref())
            {
                continue;
            }
            out.push(RunningProcess { pid, comm, cmdline });
        }
    }

    out.sort_by_key(|p| p.pid);
    out
}

/// Re-verifies candidate PIDs via `find_running_processes` immediately before sending `SIGTERM`,
/// preventing kills against reused PIDs or unrelated processes that were not live with the same command.
pub fn stop_processes(
    procs: &[RunningProcess],
    terms: &[String],
    runner: &dyn CommandRunner,
) -> Result<Vec<u32>> {
    if procs.is_empty() {
        return Ok(Vec::new());
    }
    let live = find_running_processes(terms, runner);
    let mut stopped = Vec::new();
    for proc_info in procs {
        let still_matches = live.iter().any(|cur| {
            cur.pid == proc_info.pid
                && cur.comm == proc_info.comm
                && cur.cmdline == proc_info.cmdline
        });
        if !still_matches {
            continue;
        }
        let pid_str = proc_info.pid.to_string();
        if let Ok(out) = runner.run("kill", &["-TERM", &pid_str])
            && out.status_code == 0
        {
            stopped.push(proc_info.pid);
        }
    }
    Ok(stopped)
}

/// Filters running processes whose executable/command name matches one of `terms` directly
/// (case-insensitive) for unattended stopping without terminating arbitrary unrelated wrappers.
pub fn is_direct_process_match(proc_info: &RunningProcess, terms: &[String]) -> bool {
    let comm_lower = proc_info.comm.to_ascii_lowercase();
    terms.iter().any(|t| {
        let tl = t.trim().to_ascii_lowercase();
        !tl.is_empty()
            && (comm_lower == tl
                || comm_lower.starts_with(&format!("{tl}-"))
                || comm_lower.starts_with(&format!("{tl}.")))
    })
}

fn escape_pgrep_ere(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn collect_self_and_ancestors() -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let mut cur = Some(std::process::id());
    for _ in 0..64 {
        let Some(pid) = cur else {
            break;
        };
        if pid == 0 || !out.insert(pid) {
            break;
        }
        cur = read_ppid(pid);
    }
    out
}

fn read_ppid(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rparen = stat.rfind(')')?;
        let after = stat.get(rparen + 2..)?;
        let mut fields = after.split_whitespace();
        let _state = fields.next()?;
        fields.next()?.parse::<u32>().ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

fn exe_matches_self(pid: u32, self_exe: Option<&std::path::Path>) -> bool {
    let Some(expected) = self_exe else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .is_some_and(|p| p == expected)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, expected);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmanager::CommandOutput;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct MockProcRunner {
        bins: Vec<&'static str>,
        responses: HashMap<String, CommandOutput>,
        kill_calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl MockProcRunner {
        fn new(bins: Vec<&'static str>) -> Self {
            Self {
                bins,
                responses: HashMap::new(),
                kill_calls: Mutex::new(Vec::new()),
            }
        }

        fn with_cmd(mut self, program: &str, args: &[&str], code: i32, stdout: &str) -> Self {
            self.responses.insert(
                format!("{program} {}", args.join(" ")),
                CommandOutput {
                    status_code: code,
                    stdout: stdout.into(),
                    stderr: String::new(),
                },
            );
            self
        }
    }

    impl CommandRunner for MockProcRunner {
        fn is_available(&self, program: &str) -> bool {
            self.bins.contains(&program)
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            if program == "kill" {
                self.kill_calls.lock().unwrap().push((
                    program.to_string(),
                    args.iter().map(|s| (*s).to_string()).collect(),
                ));
                return Ok(CommandOutput {
                    status_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            let key = format!("{program} {}", args.join(" "));
            Ok(self.responses.get(&key).cloned().unwrap_or(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            }))
        }
    }

    #[test]
    fn finds_and_stops_matching_processes_excluding_self_and_retro_uninstaller() {
        let self_pid = std::process::id();
        let stdout = format!(
            "{self_pid} retro-uninstaller purge discord\n99991 /usr/bin/retro-uninstaller tui discord\n4201 /opt/discord/Discord --enable-crashpad\n4202 /usr/bin/discord-canary\n"
        );
        let runner = MockProcRunner::new(vec!["pgrep"]).with_cmd(
            "pgrep",
            &["-fa", "-i", "--", "discord"],
            0,
            &stdout,
        );

        let terms = vec!["discord".into(), "io".into()];
        let procs = find_running_processes(&terms, &runner);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].pid, 4201);
        assert_eq!(procs[0].comm, "Discord");
        assert_eq!(procs[1].pid, 4202);
        assert!(is_direct_process_match(&procs[0], &terms));
        assert!(is_direct_process_match(&procs[1], &terms));

        let unrelated = RunningProcess {
            pid: 5555,
            comm: "vim".into(),
            cmdline: "vim discord-notes.md".into(),
        };
        assert!(!is_direct_process_match(&unrelated, &terms));

        // Re-verification drops stale/reused PID entries before invoking kill
        let mut with_stale = procs.clone();
        with_stale.push(RunningProcess {
            pid: 9876,
            comm: "discord".into(),
            cmdline: "/usr/bin/discord".into(),
        });

        let stopped = stop_processes(&with_stale, &terms, &runner).unwrap();
        assert_eq!(stopped, vec![4201, 4202]);
        assert_eq!(
            *runner.kill_calls.lock().unwrap(),
            vec![
                ("kill".into(), vec!["-TERM".into(), "4201".into()]),
                ("kill".into(), vec!["-TERM".into(), "4202".into()])
            ]
        );
    }

    #[test]
    fn escapes_regex_metacharacters_for_pgrep_patterns() {
        let runner = MockProcRunner::new(vec!["pgrep"]).with_cmd(
            "pgrep",
            &["-fa", "-i", "--", r"foo\+\.bar"],
            0,
            "7771 /opt/foo+.bar/app\n",
        );
        let procs = find_running_processes(&["foo+.bar".into()], &runner);
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].pid, 7771);
    }
}
