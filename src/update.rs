use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use serde::Deserialize;
use tar::{Archive, EntryType};

use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, RealCommandRunner};

pub const RELEASE_API_URL: &str =
    "https://api.github.com/repos/NyrfHello/smfl-linux/releases/latest";
pub const CHANGELOG_URL: &str = "https://github.com/NyrfHello/smfl-linux/blob/main/CHANGELOG.md";
const RELEASES_PAGE_URL: &str = "https://github.com/NyrfHello/smfl-linux/releases";
const UPDATE_COOLDOWN_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub new_version: String,
    pub installed_version: String,
    pub download_url: String,
    pub asset_size_bytes: Option<u64>,
    pub sha256_url: Option<String>,
}

impl UpdateInfo {
    pub fn size_label(&self) -> String {
        match self.asset_size_bytes {
            Some(bytes) => format_iec_size(bytes),
            None => "unknown".to_string(),
        }
    }
}

pub fn format_iec_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MiB", b / MIB)
    } else {
        format!("{:.2} GiB", b / GIB)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    is_prerelease: bool,
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let no_build = stripped.split('+').next()?.trim();
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p)),
        Some(_) => return None,
        None => (no_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        is_prerelease: pre.is_some(),
    })
}

pub fn is_strictly_newer(candidate: &str, installed: &str) -> bool {
    let Some(cand) = parse_semver(candidate) else {
        return false;
    };
    let Some(inst) = parse_semver(installed) else {
        return false;
    };
    if cand.is_prerelease {
        return false;
    }
    let cand_tuple = (cand.major, cand.minor, cand.patch);
    let inst_tuple = (inst.major, inst.minor, inst.patch);
    if inst.is_prerelease {
        cand_tuple >= inst_tuple
    } else {
        cand_tuple > inst_tuple
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

pub fn parse_release_json(json: &str, installed_version: &str, arch: &str) -> Option<UpdateInfo> {
    let release: GhRelease = serde_json::from_str(json).ok()?;
    let new_ver = release
        .tag_name
        .trim()
        .strip_prefix('v')
        .or_else(|| release.tag_name.trim().strip_prefix('V'))
        .unwrap_or(release.tag_name.trim())
        .to_string();
    if !is_strictly_newer(&new_ver, installed_version) {
        return None;
    }
    let exact_name = format!("smfl-linux-{arch}.tar.gz");
    let delimited_suffix = format!("-{arch}.tar.gz");
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == exact_name)
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|a| a.name.contains("linux") && a.name.ends_with(&delimited_suffix))
        })?;
    if !asset.browser_download_url.starts_with("https://") {
        return None;
    }
    let sha256_url = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt" && a.browser_download_url.starts_with("https://"))
        .map(|a| a.browser_download_url.clone());

    Some(UpdateInfo {
        new_version: new_ver,
        installed_version: installed_version.to_string(),
        download_url: asset.browser_download_url.clone(),
        asset_size_bytes: asset.size,
        sha256_url,
    })
}

pub fn update_cache_path(paths: &SystemPaths) -> PathBuf {
    paths.cache_dir.join("smfl").join("update-check")
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn is_disabled_env_val(val: Option<&OsStr>) -> bool {
    val == Some(OsStr::new("1"))
}

pub fn is_update_check_disabled() -> bool {
    is_disabled_env_val(std::env::var_os("SMFL_NO_UPDATE_CHECK").as_deref())
}

pub fn should_skip_update_check(paths: &SystemPaths, now_secs: u64) -> bool {
    let cache_file = update_cache_path(paths);
    let Ok(meta) = fs::symlink_metadata(&cache_file) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    let Ok(raw) = fs::read_to_string(&cache_file) else {
        return false;
    };
    let Ok(ts) = raw.trim().parse::<u64>() else {
        return false;
    };
    ts <= now_secs && now_secs - ts < UPDATE_COOLDOWN_SECS
}

pub fn record_update_cooldown(paths: &SystemPaths) -> io::Result<()> {
    record_update_cooldown_at(paths, current_unix_secs())
}

pub(crate) fn record_update_cooldown_at(paths: &SystemPaths, ts_secs: u64) -> io::Result<()> {
    let cache_file = update_cache_path(paths);
    let Some(dir) = cache_file.parent() else {
        return Ok(());
    };
    if let Ok(meta) = fs::symlink_metadata(dir)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::other("refusing symlink update cache directory"));
    }
    fs::create_dir_all(dir)?;
    if let Ok(meta) = fs::symlink_metadata(&cache_file)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::other("refusing symlink update cache file"));
    }
    let (tmp, mut f) = reserve_temp_file(dir, ".update-check.tmp")?;
    let write_res = writeln!(f, "{ts_secs}").and_then(|()| f.flush());
    drop(f);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &cache_file) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn spawn_update_check(paths: SystemPaths) -> Option<Receiver<Option<UpdateInfo>>> {
    if is_update_check_disabled() || should_skip_update_check(&paths, current_unix_secs()) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = fetch_latest_update(&paths);
        let _ = tx.send(res);
    });
    Some(rx)
}

fn fetch_latest_update(paths: &SystemPaths) -> Option<UpdateInfo> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "2",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: smfl",
            RELEASE_API_URL,
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body = String::from_utf8(out.stdout).ok()?;
    match parse_release_json(&body, env!("CARGO_PKG_VERSION"), std::env::consts::ARCH) {
        Some(info) => Some(info),
        None => {
            // Valid JSON response confirming no newer version applies: cache for 24h.
            if serde_json::from_str::<GhRelease>(&body).is_ok() {
                let _ = record_update_cooldown(paths);
            }
            None
        }
    }
}

pub fn open_changelog() -> std::result::Result<(), String> {
    let mut child = Command::new("xdg-open")
        .arg(CHANGELOG_URL)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn exe_target_and_dir() -> Result<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| SmflError::Environment("current executable has no parent directory".into()))?
        .to_path_buf();
    Ok((exe, dir))
}

pub fn is_dir_writable(dir: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    match reserve_temp_file(dir, ".smfl-write-probe") {
        Ok((probe, file)) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn package_manager_update_notice(exe_dir: &Path) -> String {
    format!(
        "Cannot write to {} (likely installed via a system package manager).\n\
         Update smfl using your package manager, or download a release manually from:\n\
         {RELEASES_PAGE_URL}",
        exe_dir.display()
    )
}

pub fn perform_self_update(info: &UpdateInfo, target_exe: &Path, exe_dir: &Path) -> Result<()> {
    println!("[smfl] Downloading v{}...", info.new_version);
    let _ = io::stdout().flush();

    let mut cleanup = TempCleanup::default();
    let (archive_path, archive_file) = reserve_temp_file(exe_dir, ".smfl-update.tar.gz")?;
    cleanup.push(archive_path.clone());
    download_to_reserved_file(&info.download_url, archive_file, 120)?;

    if let Some(ref sha_url) = info.sha256_url
        && is_command_available("sha256sum")
    {
        let (sums_path, sums_file) = reserve_temp_file(exe_dir, ".smfl-SHA256SUMS.txt")?;
        cleanup.push(sums_path.clone());
        download_to_reserved_file(sha_url, sums_file, 15)?;
        let asset_name = info
            .download_url
            .rsplit('/')
            .next()
            .unwrap_or("smfl-linux.tar.gz");
        verify_sha256sum_file(&sums_path, asset_name, &archive_path)?;
    }

    let (tmp_bin, tmp_bin_file) = reserve_temp_file(exe_dir, ".smfl.new")?;
    cleanup.push(tmp_bin.clone());
    extract_binary_into_file(&archive_path, tmp_bin_file)?;

    fs::rename(&tmp_bin, target_exe)?;
    println!(
        "[smfl] Updated v{} -> v{} at {}. Restart smfl to run the new version.",
        info.installed_version,
        info.new_version,
        target_exe.display()
    );
    Ok(())
}

#[derive(Default)]
struct TempCleanup(Vec<PathBuf>);

impl TempCleanup {
    fn push(&mut self, path: PathBuf) {
        self.0.push(path);
    }
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

fn reserve_temp_file(dir: &Path, prefix: &str) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    for attempt in 0..64u32 {
        let cand = dir.join(format!("{prefix}.{pid}.{attempt}"));
        match OpenOptions::new().write(true).create_new(true).open(&cand) {
            Ok(file) => return Ok((cand, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temp filename",
    ))
}

fn download_to_reserved_file(url: &str, dest_file: File, timeout_secs: u64) -> Result<()> {
    let max_time = timeout_secs.to_string();
    let status = Command::new("curl")
        .args(["-fsSL", "--max-time", &max_time, url])
        .stdin(Stdio::null())
        .stdout(Stdio::from(dest_file))
        .status()
        .map_err(|e| SmflError::Environment(format!("failed running curl: {e}")))?;
    if !status.success() {
        return Err(SmflError::Environment(format!(
            "curl download failed for {url} (exit {status})"
        )));
    }
    Ok(())
}

fn is_command_available(name: &str) -> bool {
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    RealCommandRunner { path_dirs }.is_available(name)
}

fn verify_sha256sum_file(sums_path: &Path, asset_name: &str, archive_path: &Path) -> Result<()> {
    let sums_raw = fs::read_to_string(sums_path)?;
    let expected = sums_raw
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            (name == asset_name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| {
            SmflError::Environment(format!("'{asset_name}' checksum missing in SHA256SUMS.txt"))
        })?;
    let out = Command::new("sha256sum")
        .arg(archive_path)
        .output()
        .map_err(|e| SmflError::Environment(format!("failed running sha256sum: {e}")))?;
    if !out.status.success() {
        return Err(SmflError::Environment("sha256sum check failed".into()));
    }
    let actual = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if actual != expected {
        return Err(SmflError::Environment(format!(
            "SHA-256 mismatch for {asset_name}: expected {expected}, got {actual}"
        )));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn extract_binary_from_tarball(archive_path: &Path, dest_path: &Path) -> Result<()> {
    let out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)?;
    extract_binary_into_file(archive_path, out)
}

pub(crate) fn extract_binary_into_file(archive_path: &Path, mut out: File) -> Result<()> {
    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);
    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let path = entry.path()?;
        let normalized = path.strip_prefix("./").unwrap_or(&path);
        if normalized != Path::new("smfl") {
            continue;
        }
        let etype = entry.header().entry_type();
        if !matches!(etype, EntryType::Regular | EntryType::Continuous) {
            return Err(SmflError::Restore(
                "release archive 'smfl' entry is not a regular file".into(),
            ));
        }
        let copied = io::copy(&mut entry, &mut out)?;
        if copied == 0 {
            return Err(SmflError::Restore(
                "extracted 'smfl' binary from release archive is empty".into(),
            ));
        }
        out.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        return Ok(());
    }
    Err(SmflError::NotFound(
        "release archive did not contain 'smfl' binary".into(),
    ))
}

#[cfg(test)]
mod tests;
