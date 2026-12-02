use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery, scan_dir_matches};

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    scan_dir_matches(
        &paths.system_etc,
        ArtifactCategory::System,
        query,
        collector,
        "System /etc configuration",
    );
    scan_dir_matches(
        &paths.system_opt,
        ArtifactCategory::System,
        query,
        collector,
        "System /opt installation directory",
    );
    for sub in ["log", "cache", "lib"] {
        scan_dir_matches(
            &paths.system_var.join(sub),
            ArtifactCategory::System,
            query,
            collector,
            "System /var residual",
        );
    }
}
