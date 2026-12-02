use std::io::{BufRead, Write};

use crate::commands::AppContext;
use crate::error::Result;
use crate::pkgmanager::detect_available;

pub fn execute<R: BufRead, W: Write>(ctx: &mut AppContext<'_, R, W>) -> Result<()> {
    ctx.printer
        .banner(&format!("RETRO-UNINSTALLER v{}", env!("CARGO_PKG_VERSION")))?;
    ctx.printer.info(&format!(
        "Platform: {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))?;

    let managers = detect_available(ctx.runner);
    let mgr_names: Vec<&str> = managers.iter().map(|m| m.name()).collect();
    ctx.printer.info(&format!(
        "Detected package backends: {}",
        mgr_names.join(", ")
    ))?;
    ctx.printer.info(&format!(
        "Config file: {}",
        ctx.paths.display_path(&ctx.paths.app_config_file())
    ))?;
    ctx.printer.info(&format!(
        "Backup dir: {}",
        ctx.paths.display_path(&ctx.paths.backup_dir())
    ))?;
    Ok(())
}
