use std::io::{BufRead, Write};

use crate::commands::{AppContext, execute_removal_plan};
use crate::error::Result;
use crate::safety::SafetyGuard;
use crate::scanner::scan_cleanable_caches;

pub fn execute<R: BufRead, W: Write>(
    target: Option<&str>,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    let validated = match target {
        Some(t) => Some(SafetyGuard::validate_package_query(t)?),
        None => None,
    };

    ctx.printer.banner("RETRO-UNINSTALLER CACHE CLEANER")?;
    ctx.printer.info("Scanning user cache directories...")?;

    let scan = scan_cleanable_caches(validated, ctx.paths, ctx.guard)?;
    let label = validated.unwrap_or("cache");
    let explicit_backup = ctx.opts.backup && !ctx.opts.no_backup;
    execute_removal_plan(
        label,
        &scan.artifacts,
        "Cache directories are already clean.",
        explicit_backup,
        ctx,
    )
}
