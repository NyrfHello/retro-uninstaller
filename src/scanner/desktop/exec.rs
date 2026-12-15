use std::path::Path;

use crate::paths::SystemPaths;

pub(crate) fn parse_exec_args(raw_exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in raw_exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn unwrap_env_tokens(tokens: &[String], depth: usize) -> (Vec<String>, Option<String>) {
    if depth >= 4 {
        return (tokens.to_vec(), None);
    }
    let Some(first) = tokens.first() else {
        return (Vec::new(), None);
    };
    let first_base = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first);
    let in_env = first_base == "env";
    let mut idx = usize::from(in_env);
    let mut env_chdir: Option<String> = None;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        if in_env {
            if tok == "--" {
                idx += 1;
                break;
            }
            if tok == "-u" || tok == "--unset" || tok == "-a" || tok == "--argv0" {
                idx += 2;
                continue;
            }
            if tok.starts_with("--unset=") || tok.starts_with("--argv0=") {
                idx += 1;
                continue;
            }
            if tok == "-C" || tok == "--chdir" {
                if let Some(dir) = tokens.get(idx + 1) {
                    env_chdir = Some(dir.clone());
                }
                idx += 2;
                continue;
            }
            if let Some(dir) = tok
                .strip_prefix("--chdir=")
                .or_else(|| tok.strip_prefix("-C").filter(|r| !r.is_empty()))
            {
                env_chdir = Some(dir.to_string());
                idx += 1;
                continue;
            }
            let split_arg: Option<(&str, usize)> = if tok == "-S" || tok == "--split-string" {
                tokens.get(idx + 1).map(|s| (s.as_str(), idx + 2))
            } else if let Some(s) = tok
                .strip_prefix("--split-string=")
                .or_else(|| tok.strip_prefix("-S").filter(|r| !r.is_empty()))
            {
                Some((s, idx + 1))
            } else {
                None
            };
            if let Some((raw_split, next_idx)) = split_arg {
                let mut combined = Vec::with_capacity(tokens.len() + 4);
                combined.push("env".to_string());
                combined.extend(parse_exec_args(raw_split));
                if next_idx < tokens.len() {
                    combined.extend_from_slice(&tokens[next_idx..]);
                }
                let (inner, inner_chdir) = unwrap_env_tokens(&combined, depth + 1);
                return (inner, inner_chdir.or(env_chdir));
            }
            if tok.starts_with('-') && !tok.starts_with("--") && tok.len() > 2 {
                if let Some(last) = tok.chars().last()
                    && matches!(last, 'u' | 'C' | 'S')
                {
                    if last == 'S'
                        && let Some(raw_split) = tokens.get(idx + 1)
                    {
                        let mut combined = Vec::with_capacity(tokens.len() + 4);
                        combined.push("env".to_string());
                        combined.extend(parse_exec_args(raw_split));
                        if idx + 2 < tokens.len() {
                            combined.extend_from_slice(&tokens[idx + 2..]);
                        }
                        let (inner, inner_chdir) = unwrap_env_tokens(&combined, depth + 1);
                        return (inner, inner_chdir.or(env_chdir));
                    }
                    if last == 'C'
                        && let Some(dir) = tokens.get(idx + 1)
                    {
                        env_chdir = Some(dir.clone());
                    }
                    idx += 2;
                    continue;
                }
                idx += 1;
                continue;
            }
            if tok.starts_with('-') {
                idx += 1;
                continue;
            }
        }
        if tok.contains('=') && !tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    (tokens[idx.min(tokens.len())..].to_vec(), env_chdir)
}

pub(super) fn is_shell_binary(bin: &str) -> bool {
    let base = Path::new(bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(bin);
    matches!(base, "sh" | "bash" | "dash" | "zsh")
}

fn is_shell_builtin_or_keyword(tok: &str) -> bool {
    matches!(
        tok,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "do"
            | "done"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "["
            | "[["
            | "test"
            | "export"
            | "unset"
            | "eval"
            | "cd"
            | "exit"
            | "return"
            | "true"
            | "false"
            | ":"
            | "echo"
            | "printf"
            | "exec"
            | "command"
            | "env"
    )
}

fn extract_shell_inline_script(tokens: &[String], idx: usize) -> Option<&str> {
    let bin = tokens.get(idx)?;
    if !is_shell_binary(bin) {
        return None;
    }
    let flag = tokens.get(idx + 1)?;
    if flag.starts_with('-') && flag.contains('c') {
        tokens.get(idx + 2).map(String::as_str)
    } else {
        None
    }
}

pub(crate) fn extract_exec_cmd_and_args(raw_exec: &str) -> Option<(String, Vec<String>)> {
    let (bin, args, _) = extract_exec_cmd_args_and_chdir(raw_exec)?;
    Some((bin, args))
}

pub(super) fn extract_exec_cmd_args_and_chdir(
    raw_exec: &str,
) -> Option<(String, Vec<String>, Option<String>)> {
    let raw_tokens = parse_exec_args(raw_exec);
    let (tokens, env_chdir) = unwrap_env_tokens(&raw_tokens, 0);
    if let Some(script) = extract_shell_inline_script(&tokens, 0)
        && !script.contains([';', '|', '&', '`', '\n'])
        && !script.contains("$(")
    {
        let inner_raw = parse_exec_args(script);
        let (inner, inner_chdir) = unwrap_env_tokens(&inner_raw, 0);
        let mut inner_idx = 0usize;
        while inner
            .get(inner_idx)
            .is_some_and(|t| matches!(t.as_str(), "exec" | "command"))
        {
            inner_idx += 1;
            while inner.get(inner_idx).is_some_and(|t| t.starts_with('-')) {
                inner_idx += 1;
            }
        }
        if let Some(inner_bin) = inner.get(inner_idx)
            && !inner_bin.is_empty()
            && !is_shell_builtin_or_keyword(inner_bin)
        {
            return Some((
                inner_bin.clone(),
                inner[inner_idx + 1..].to_vec(),
                inner_chdir.or(env_chdir),
            ));
        }
    }
    let bin = tokens.first()?.clone();
    if bin.is_empty() {
        return None;
    }
    Some((bin, tokens[1..].to_vec(), env_chdir))
}

pub(super) fn extract_wrapper_cmds(raw_exec: &str) -> Vec<String> {
    let raw_tokens = parse_exec_args(raw_exec);
    let (tokens, _) = unwrap_env_tokens(&raw_tokens, 0);
    let Some(script) = extract_shell_inline_script(&tokens, 0) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for part in script.split([';', '&', '|', '\n']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let inner = parse_exec_args(trimmed);
        let mut i = 0usize;
        while i < inner.len() {
            let tok = inner[i].as_str();
            if tok.contains('=') && !tok.starts_with('-') {
                i += 1;
                continue;
            }
            if matches!(tok, "exec" | "command" | "env") {
                i += 1;
                while inner.get(i).is_some_and(|t| t.starts_with('-')) {
                    i += 1;
                }
                continue;
            }
            if is_shell_builtin_or_keyword(tok) || is_shell_binary(tok) {
                break;
            }
            if !tok.is_empty() && !out.iter().any(|x| x == tok) {
                out.push(tok.to_string());
            }
            break;
        }
    }
    out
}

fn is_executable_regular_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(super) fn binary_exists_in(bin: &str, work_dir: Option<&str>, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return is_executable_regular_file(p);
    }
    if let Some(wd) = work_dir {
        let wd_expanded = paths.expand_tilde(wd);
        if is_executable_regular_file(&wd_expanded.join(bin)) {
            return true;
        }
    }
    binary_exists(bin, paths)
}

pub(super) fn extract_flatpak_run_app_id(args: &[String]) -> Option<&str> {
    const VALUE_FLAGS: &[&str] = &[
        "--branch",
        "--arch",
        "--command",
        "--commit",
        "--runtime",
        "--runtime-version",
        "--env",
        "--filesystem",
        "--share",
        "--unshare",
        "--socket",
        "--nosocket",
        "--device",
        "--own-name",
        "--talk-name",
        "--system-own-name",
        "--system-talk-name",
        "--persist",
        "--parent-pid",
        "--installation",
    ];
    let run_pos = args.iter().position(|t| t == "run")?;
    let mut i = run_pos + 1;
    while i < args.len() {
        let tok = args[i].as_str();
        if tok == "--" {
            return args
                .get(i + 1)
                .map(String::as_str)
                .filter(|s| !s.starts_with("@@"));
        }
        if tok.starts_with('-') {
            if !tok.contains('=') && VALUE_FLAGS.contains(&tok) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if tok.starts_with("@@") {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

pub(crate) fn binary_exists(bin: &str, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return is_executable_regular_file(p);
    }
    if bin.contains('/') {
        return false;
    }
    let local_bin = paths.home.join(".local/bin");
    paths
        .path_dirs
        .iter()
        .chain(std::iter::once(&local_bin))
        .any(|dir| is_executable_regular_file(&dir.join(bin)))
}
