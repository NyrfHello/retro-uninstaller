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

fn skip_env_prefix(tokens: &[String]) -> usize {
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let base = Path::new(tok)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tok);
        if idx == 0 && base == "env" {
            idx += 1;
            continue;
        }
        if tok == "-u" || tok == "--unset" {
            idx += 2;
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            idx += 1;
            continue;
        }
        if idx > 0 && tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    idx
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
    let tokens = parse_exec_args(raw_exec);
    let idx = skip_env_prefix(&tokens);
    if let Some(script) = extract_shell_inline_script(&tokens, idx)
        && !script.contains([';', '|', '&', '`', '\n'])
        && !script.contains("$(")
    {
        let inner = parse_exec_args(script);
        let mut inner_idx = skip_env_prefix(&inner);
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
            return Some((inner_bin.clone(), inner[inner_idx + 1..].to_vec()));
        }
    }
    let bin = tokens.get(idx)?.clone();
    if bin.is_empty() {
        return None;
    }
    Some((bin, tokens[idx + 1..].to_vec()))
}

pub(super) fn extract_wrapper_cmds(raw_exec: &str) -> Vec<String> {
    let tokens = parse_exec_args(raw_exec);
    let idx = skip_env_prefix(&tokens);
    let Some(script) = extract_shell_inline_script(&tokens, idx) else {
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

pub(super) fn binary_exists_in(bin: &str, work_dir: Option<&str>, paths: &SystemPaths) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.exists();
    }
    if let Some(wd) = work_dir {
        let wd_expanded = paths.expand_tilde(wd);
        if wd_expanded.join(bin).exists() {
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
        return p.exists();
    }
    let local_bin = paths.home.join(".local/bin");
    paths
        .path_dirs
        .iter()
        .chain(std::iter::once(&local_bin))
        .any(|dir| dir.join(bin).exists())
}
