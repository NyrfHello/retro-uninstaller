use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use crate::error::{Result, SmflError};
use crate::safety::SafetyGuard;

use super::TrashItem;
use super::trashinfo::is_valid_trash_id;

pub(super) fn validate_trash_item_paths(item: &TrashItem) -> Result<()> {
    if !is_valid_trash_id(&item.id) {
        return Err(SmflError::SafetyViolation {
            path: item.data_path.clone(),
            reason: format!("invalid trash item id '{}'", item.id),
        });
    }
    let ends_with_dot = |p: &Path| {
        let s = p.as_os_str().to_string_lossy();
        s == "." || s == ".." || s.ends_with("/.") || s.ends_with("\\.")
    };
    let has_parent_dir = |p: &Path| {
        p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    };
    if ends_with_dot(&item.data_path)
        || ends_with_dot(&item.info_path)
        || has_parent_dir(&item.data_path)
        || has_parent_dir(&item.info_path)
    {
        return Err(SmflError::SafetyViolation {
            path: item.data_path.clone(),
            reason: "refusing trash operation on path with traversal components".into(),
        });
    }
    let data_parent = item.data_path.parent();
    let info_parent = item.info_path.parent();
    let expected_info = format!("{}.trashinfo", item.id);
    let data_ok = data_parent.and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("files"))
        && item.data_path.file_name().and_then(|n| n.to_str()) == Some(item.id.as_str());
    let info_ok = info_parent.and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("info"))
        && item.info_path.file_name().and_then(|n| n.to_str()) == Some(expected_info.as_str());
    let same_trash_root = data_parent.and_then(|p| p.parent())
        == info_parent.and_then(|p| p.parent())
        && data_parent.and_then(|p| p.parent()).is_some();
    if !data_ok || !info_ok || !same_trash_root {
        return Err(SmflError::SafetyViolation {
            path: item.data_path.clone(),
            reason: "trash item paths must reside directly under Trash/{files,info}".into(),
        });
    }
    Ok(())
}

pub(super) fn canonical_preserving_leaf(path: &Path) -> PathBuf {
    let norm = crate::safety::normalize_lexical(path).unwrap_or_else(|| path.to_path_buf());
    let is_symlink = fs::symlink_metadata(&norm)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if is_symlink {
        match (norm.parent(), norm.file_name()) {
            (Some(parent), Some(name)) => resolve_existing_prefix(parent).join(name),
            _ => norm,
        }
    } else {
        resolve_existing_prefix(&norm)
    }
}

pub(super) fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cursor) {
            let mut out = canon;
            for seg in tail.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub(super) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

pub(super) fn reserve_trash_slot(
    files_dir: &Path,
    info_dir: &Path,
    base_name: &str,
    is_dir: bool,
) -> Result<(String, PathBuf, PathBuf, fs::File)> {
    let (stem, ext) = split_stem_ext(base_name);
    for idx in 0..10_000u32 {
        let id = if idx == 0 {
            base_name.to_string()
        } else if let Some(ext) = ext {
            format!("{stem}.{idx}.{ext}")
        } else {
            format!("{stem}.{idx}")
        };
        let data_path = files_dir.join(&id);
        if fs::symlink_metadata(&data_path).is_ok() {
            continue;
        }
        let info_path = info_dir.join(format!("{id}.trashinfo"));
        let info_file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(SmflError::Io(e)),
        };

        let data_reserve = if is_dir {
            fs::create_dir(&data_path)
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&data_path)
                .map(|_| ())
        };
        match data_reserve {
            Ok(()) => return Ok((id, data_path, info_path, info_file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                drop(info_file);
                let _ = fs::remove_file(&info_path);
                continue;
            }
            Err(e) => {
                drop(info_file);
                let _ = fs::remove_file(&info_path);
                return Err(SmflError::Io(e));
            }
        }
    }
    Err(SmflError::InvalidTarget(format!(
        "too many filename collisions in Trash for '{base_name}'"
    )))
}

pub(super) fn remove_reserved_placeholder(data_path: &Path, is_dir: bool) {
    if is_dir {
        let _ = fs::remove_dir(data_path);
    } else {
        let _ = fs::remove_file(data_path);
    }
}

fn split_stem_ext(name: &str) -> (&str, Option<&str>) {
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
    {
        return (stem, Some(ext));
    }
    (name, None)
}

pub(super) fn move_entry_preserving_symlinks(
    src: &Path,
    dst: &Path,
    guard: Option<&SafetyGuard>,
) -> Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            if let Err(copy_err) = copy_recursive_preserving_symlinks(src, dst) {
                let _ = remove_any(dst);
                return Err(copy_err);
            }
            if let Err(rm_err) = match guard {
                Some(g) => g.safe_remove(src),
                None => remove_any(src),
            } {
                let _ = remove_any(dst);
                return Err(rm_err);
            }
            Ok(())
        }
        Err(e) => Err(SmflError::Io(e)),
    }
}

fn is_cross_device(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

pub(super) fn copy_recursive_preserving_symlinks(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let link_target = fs::read_link(src)?;
        #[cfg(unix)]
        {
            if fs::symlink_metadata(dst).is_ok() {
                let parent = dst.parent().ok_or_else(|| {
                    SmflError::InvalidTarget(format!(
                        "invalid symlink destination {}",
                        dst.display()
                    ))
                })?;
                let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("link");
                let pid = std::process::id();
                let mut tmp_link = None;
                for attempt in 0..32u32 {
                    let cand = parent.join(format!(".{name}.smfl-link.{pid}.{attempt}"));
                    match std::os::unix::fs::symlink(&link_target, &cand) {
                        Ok(()) => {
                            tmp_link = Some(cand);
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(SmflError::Io(e)),
                    }
                }
                let tmp = tmp_link.ok_or_else(|| {
                    SmflError::InvalidTarget(
                        "failed creating temporary symlink during trash move".into(),
                    )
                })?;
                if let Err(err) = fs::rename(&tmp, dst) {
                    let _ = fs::remove_file(&tmp);
                    return Err(SmflError::Io(err));
                }
            } else {
                std::os::unix::fs::symlink(link_target, dst)?;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = link_target;
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_dst = dst.join(entry.file_name());
            copy_recursive_preserving_symlinks(&entry.path(), &child_dst)?;
        }
        let _ = fs::set_permissions(dst, meta.permissions());
        return Ok(());
    }
    if !meta.is_file() {
        return Err(SmflError::SafetyViolation {
            path: src.to_path_buf(),
            reason: "refusing to copy non-regular special file (FIFO, socket, or device)".into(),
        });
    }
    fs::copy(src, dst)?;
    let _ = fs::set_permissions(dst, meta.permissions());
    Ok(())
}

fn remove_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => fs::remove_file(path)?,
        Ok(_) => fs::remove_dir_all(path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(SmflError::Io(e)),
    }
    Ok(())
}
