use std::io::Write;

use crate::error::Result;
use crate::ui::theme::Palette;

#[derive(Debug, Clone, Copy)]
pub struct ArtifactRow<'a> {
    pub kind: &'a str,
    pub size: &'a str,
    pub path: &'a str,
}

pub struct Printer<W: Write> {
    writer: W,
    palette: Palette,
}

impl<W: Write> Printer<W> {
    pub fn new(writer: W, palette: Palette) -> Self {
        Self { writer, palette }
    }

    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    pub fn banner(&mut self, title: &str) -> Result<()> {
        writeln!(
            self.writer,
            "{}",
            self.palette.accent(&format!("[{title}]"))
        )?;
        self.separator()
    }

    pub fn separator(&mut self) -> Result<()> {
        writeln!(self.writer, "{}", self.palette.dim(&"-".repeat(73)))?;
        Ok(())
    }

    pub fn phase(&mut self, num: usize, title: &str) -> Result<()> {
        writeln!(
            self.writer,
            "\n{}",
            self.palette.accent(&format!("[*] Phase {num}: {title}"))
        )?;
        Ok(())
    }

    pub fn info(&mut self, msg: &str) -> Result<()> {
        writeln!(self.writer, "{} {msg}", self.palette.primary("[*]"))?;
        Ok(())
    }

    pub fn substep(&mut self, msg: &str) -> Result<()> {
        writeln!(self.writer, "    {} {msg}", self.palette.dim("->"))?;
        Ok(())
    }

    pub fn warn(&mut self, msg: &str) -> Result<()> {
        writeln!(self.writer, "{} {msg}", self.palette.warn("[!]"))?;
        Ok(())
    }

    pub fn plus(&mut self, msg: &str) -> Result<()> {
        writeln!(self.writer, "{} {msg}", self.palette.accent("[+]"))?;
        Ok(())
    }

    pub fn success(&mut self, msg: &str) -> Result<()> {
        writeln!(
            self.writer,
            "\n{} {}",
            self.palette.accent("[★]"),
            self.palette.accent(msg)
        )?;
        Ok(())
    }

    pub fn removed(&mut self, path: &str) -> Result<()> {
        writeln!(
            self.writer,
            "    {} Removed {path}",
            self.palette.accent("✓")
        )?;
        Ok(())
    }

    pub fn line(&mut self, text: &str) -> Result<()> {
        writeln!(self.writer, "{text}")?;
        Ok(())
    }

    pub fn artifact_table(&mut self, rows: &[ArtifactRow<'_>], total_human: &str) -> Result<()> {
        let header = format!("    {:<8} {:<10} {}", "TYPE", "SIZE", "PATH");
        writeln!(self.writer, "{}", self.palette.accent(&header))?;
        writeln!(self.writer, "    {}", self.palette.dim(&"-".repeat(69)))?;

        for row in rows {
            writeln!(
                self.writer,
                "    {} {:<10} {}",
                self.palette.primary(&format!("{:<8}", row.kind)),
                row.size,
                row.path
            )?;
        }

        writeln!(self.writer, "    {}", self.palette.dim(&"-".repeat(69)))?;
        writeln!(
            self.writer,
            "    {}",
            self.palette
                .accent(&format!("Total Reclaimable Space: {total_human}"))
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeName;

    #[test]
    fn renders_banner_and_artifact_table_matching_readme_layout() {
        let mut buf = Vec::new();
        let mut p = Printer::new(&mut buf, Palette::new(ThemeName::Plain));

        p.banner("RETRO-UNINSTALLER v0.1.0").unwrap();
        p.phase(2, "Deep Scanning Residual Artifacts...").unwrap();
        p.artifact_table(
            &[
                ArtifactRow {
                    kind: "CONFIG",
                    size: "4.2 MB",
                    path: "~/.config/discord",
                },
                ArtifactRow {
                    kind: "CACHE",
                    size: "842.1 MB",
                    path: "~/.cache/discord",
                },
            ],
            "846.3 MB",
        )
        .unwrap();

        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("[RETRO-UNINSTALLER v0.1.0]"));
        assert!(out.contains("[*] Phase 2: Deep Scanning Residual Artifacts..."));
        assert!(out.contains("TYPE"));
        assert!(out.contains("CONFIG"));
        assert!(out.contains("~/.config/discord"));
        assert!(out.contains("Total Reclaimable Space: 846.3 MB"));
    }

    #[test]
    fn colored_artifact_table_pads_kind_column_before_ansi_codes() {
        let mut buf = Vec::new();
        let mut p = Printer::new(&mut buf, Palette::new(ThemeName::RetroGreen));
        p.artifact_table(
            &[
                ArtifactRow {
                    kind: "CONFIG",
                    size: "4.2 MB",
                    path: "~/.config/discord",
                },
                ArtifactRow {
                    kind: "DATA",
                    size: "1.0 MB",
                    path: "~/.local/share/discord",
                },
            ],
            "5.2 MB",
        )
        .unwrap();

        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("CONFIG  \x1b[0m 4.2 MB"));
        assert!(out.contains("DATA    \x1b[0m 1.0 MB"));
    }
}
