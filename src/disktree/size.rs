use std::collections::HashSet;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use walkdir::WalkDir;

pub fn format_unix_timestamp(secs: u64) -> String {
    if secs == 0 {
        return "---- -- --".to_string();
    }
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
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
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

pub fn path_size(path: &Path) -> u64 {
    let mut seen_inodes = HashSet::new();
    path_size_with_seen(path, &mut seen_inodes)
}

fn record_inode_len(
    len: u64,
    #[cfg(unix)] nlink_dev_ino: (u64, u64, u64),
    seen_inodes: &mut HashSet<(u64, u64)>,
) -> u64 {
    #[cfg(unix)]
    {
        let (nlink, dev, ino) = nlink_dev_ino;
        if nlink > 1 && !seen_inodes.insert((dev, ino)) {
            return 0;
        }
    }
    #[cfg(not(unix))]
    let _ = seen_inodes;
    len
}

pub fn record_file_size(meta: &std::fs::Metadata, seen_inodes: &mut HashSet<(u64, u64)>) -> u64 {
    #[cfg(unix)]
    {
        record_inode_len(
            meta.len(),
            (meta.nlink(), meta.dev(), meta.ino()),
            seen_inodes,
        )
    }
    #[cfg(not(unix))]
    record_inode_len(meta.len(), seen_inodes)
}

pub fn path_size_with_seen(path: &Path, seen_inodes: &mut HashSet<(u64, u64)>) -> u64 {
    #[cfg(unix)]
    use walkdir::os::unix::MetadataExt as WalkdirMetadataExt;

    let Ok(root_meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if root_meta.file_type().is_symlink() || root_meta.is_file() {
        return record_file_size(&root_meta, seen_inodes);
    }

    let mut total = 0u64;
    for entry in WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            #[cfg(unix)]
            let added = record_inode_len(
                meta.len(),
                (meta.nlink(), meta.dev(), meta.ino()),
                seen_inodes,
            );
            #[cfg(not(unix))]
            let added = record_inode_len(meta.len(), seen_inodes);
            total = total.saturating_add(added);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn formats_human_readable_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn path_size_sums_nested_files_and_does_not_follow_symlinks() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.bin"), vec![b'x'; 400]).unwrap();
        std::fs::write(dir.path().join("b.bin"), vec![b'y'; 600]).unwrap();

        let outside = TempDir::new().unwrap();
        std::fs::write(outside.path().join("huge.bin"), vec![b'z'; 10_000]).unwrap();
        symlink(outside.path(), dir.path().join("loop_link")).unwrap();

        assert_eq!(path_size(dir.path()), 1000);
    }

    #[test]
    fn path_size_deduplicates_hardlinked_inodes() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        std::fs::write(&a, vec![b'x'; 500]).unwrap();
        std::fs::hard_link(&a, &b).unwrap();

        assert_eq!(path_size(dir.path()), 500);
    }
}
