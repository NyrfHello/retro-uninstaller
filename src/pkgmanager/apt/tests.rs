use super::*;
use crate::pkgmanager::CommandOutput;

struct StubRunner(Vec<(&'static str, Vec<&'static str>, i32, &'static str)>);

impl CommandRunner for StubRunner {
    fn is_available(&self, program: &str) -> bool {
        self.0.iter().any(|(p, _, _, _)| *p == program)
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        for (p, a, code, out) in &self.0 {
            if *p == program && a.as_slice() == args {
                return Ok(CommandOutput {
                    status_code: *code,
                    stdout: (*out).to_string(),
                    stderr: String::new(),
                });
            }
        }
        Ok(CommandOutput {
            status_code: 1,
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn run_interactive(&self, _program: &str, _args: &[&str]) -> Result<i32> {
        Ok(0)
    }
}

#[test]
fn coalesces_multiarch_duplicate_packages_and_sums_sizes() {
    let runner = StubRunner(vec![
        (
            "dpkg-query",
            vec![
                "-W",
                "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
            ],
            0,
            "installed\tlibfoo\t100\ninstalled\tlibfoo\t80\ndeinstall\told\t50\ninstalled\tvlc\t200\n",
        ),
        (
            "dpkg-query",
            vec!["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
            0,
            "installed\tlibfoo\ninstalled\tlibfoo\ninstalled\tvlc\n",
        ),
        (
            "dpkg-query",
            vec!["-W", "-f=${Status}\\t${Installed-Size}\\n", "libfoo"],
            0,
            "install ok installed\t100\ninstall ok installed\t80\n",
        ),
        ("apt-mark", vec!["showmanual"], 0, "libfoo:i386\n"),
    ]);

    let paths = SystemPaths::from_root(std::path::Path::new("/__smfl_nonexistent__"));
    let batch = list_batch_packages(&runner, &paths).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0].name, "libfoo");
    assert_eq!(batch[0].installed_size_bytes, 180 * 1024);
    assert!(batch[0].explicit);
    assert_eq!(batch[1].name, "vlc");
    assert!(!batch[1].explicit);

    let names = AptManager.list_installed_names(&runner, &paths);
    assert_eq!(names, vec!["libfoo".to_string(), "vlc".to_string()]);

    let found = AptManager.find_package("libfoo", &runner, &paths).unwrap();
    assert_eq!(found.installed_size_bytes, 180 * 1024);
}

#[test]
fn list_batch_packages_populates_desktop_stems_and_filelists() {
    let runner = StubRunner(vec![
        (
            "dpkg-query",
            vec![
                "-W",
                "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
            ],
            0,
            "installed\tgoogle-chrome-stable\t250000\n",
        ),
        (
            "dpkg-query",
            vec!["-S", "/usr/share/applications/*.desktop"],
            0,
            "google-chrome-stable: /usr/share/applications/google-chrome.desktop\n",
        ),
        (
            "dpkg-query",
            vec!["-S", "/opt/*"],
            0,
            "google-chrome-stable: /opt/google/chrome/google-chrome\n",
        ),
    ]);

    let paths = SystemPaths::from_root(std::path::Path::new("/__smfl_nonexistent__"));
    let batch = list_batch_packages(&runner, &paths).unwrap();
    assert_eq!(batch.len(), 1);
    assert!(
        batch[0].desktop_stems.iter().any(|s| s == "google-chrome"),
        "expected desktop stem from apt batch scan, got {:?}",
        batch[0].desktop_stems
    );
    assert!(
        batch[0].extra_identifiers.iter().any(|s| s == "chrome"),
        "expected /opt/google/chrome identifier, got {:?}",
        batch[0].extra_identifiers
    );
}

#[test]
fn find_package_resolves_case_insensitively_and_batch_reads_dpkg_info_dir() {
    let dir = tempfile::TempDir::new().unwrap();
    let paths = SystemPaths::from_root(dir.path());
    let info_dir = paths.system_var.join("lib/dpkg/info");
    std::fs::create_dir_all(&info_dir).unwrap();
    std::fs::write(
        info_dir.join("mytool:amd64.list"),
        "/usr/local/bin/mytool\n/usr/share/applications/mytool.desktop\n",
    )
    .unwrap();

    // Note: no `dpkg-query -S` stubs needed because `.list` manifests exist on disk
    let runner = StubRunner(vec![
        (
            "dpkg-query",
            vec![
                "-W",
                "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
            ],
            0,
            "installed\tmytool\t50\n",
        ),
        (
            "dpkg-query",
            vec!["-W", "-f=${db:Status-Status}\\t${Package}\\n"],
            0,
            "installed\tMyTool\n",
        ),
        (
            "dpkg-query",
            vec!["-W", "-f=${Status}\\t${Installed-Size}\\n", "MyTool"],
            0,
            "install ok installed\t10\n",
        ),
    ]);

    let batch = list_batch_packages(&runner, &paths).unwrap();
    assert_eq!(batch.len(), 1);
    assert!(batch[0].extra_identifiers.iter().any(|s| s == "mytool"));
    assert!(batch[0].desktop_stems.iter().any(|s| s == "mytool"));

    let found = AptManager.find_package("mytool", &runner, &paths).unwrap();
    assert_eq!(found.canonical_id, "MyTool");
    assert_eq!(found.installed_size_bytes, 10 * 1024);
}
