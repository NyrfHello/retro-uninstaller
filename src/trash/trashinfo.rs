use std::path::{Path, PathBuf};

pub(super) fn is_valid_trash_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

pub(super) fn encode_trash_path(path: &Path) -> String {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().as_bytes().to_vec();

    let mut out = String::with_capacity(bytes.len());
    for b in bytes {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_trash_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            if val == 0 {
                return None;
            }
            out.push(val);
            i += 3;
            continue;
        }
        if bytes[i] == 0 {
            return None;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if out.is_empty() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(OsString::from_vec(out)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(PathBuf::from)
    }
}

pub(super) fn parse_trashinfo(raw: &str, trash_root: &Path) -> Option<(PathBuf, String, u64)> {
    let mut in_section = false;
    let mut orig_path = None;
    let mut deletion_date = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "Path" => {
                    let p = decode_trash_path(v.trim())?;
                    if p == Path::new(".") || p == Path::new("..") {
                        return None;
                    }
                    orig_path = Some(if p.is_absolute() {
                        p
                    } else {
                        trash_root.join(p)
                    });
                }
                "DeletionDate" => deletion_date = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let path = orig_path?;
    let unix_secs = parse_iso_utc(&deletion_date);
    Some((path, deletion_date, unix_secs))
}

pub(super) fn format_iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}")
}

fn parse_iso_utc(s: &str) -> u64 {
    let (date_part, time_part) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => return 0,
    };
    let mut d_it = date_part.split('-');
    let Ok(year) = d_it.next().unwrap_or("").parse::<i64>() else {
        return 0;
    };
    let Ok(month) = d_it.next().unwrap_or("").parse::<u64>() else {
        return 0;
    };
    let Ok(day) = d_it.next().unwrap_or("").parse::<u64>() else {
        return 0;
    };
    let mut t_it = time_part.split(':');
    let hour = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let min = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let sec = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return 0;
    }
    (days as u64) * 86_400 + hour * 3_600 + min * 60 + sec
}
