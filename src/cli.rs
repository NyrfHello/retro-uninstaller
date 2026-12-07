use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

use crate::config::ThemeName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    RetroGreen,
    Amber,
    #[value(alias = "cyan")]
    Cyber,
    Plain,
}

impl From<ColorChoice> for ThemeName {
    fn from(value: ColorChoice) -> Self {
        match value {
            ColorChoice::RetroGreen => ThemeName::RetroGreen,
            ColorChoice::Amber => ThemeName::Amber,
            ColorChoice::Cyber => ThemeName::Cyber,
            ColorChoice::Plain => ThemeName::Plain,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct GlobalOpts {
    /// Enable deep heuristic scanning (searches custom dotfiles and XDG paths)
    #[arg(short = 'd', long = "deep", global = true)]
    pub deep: bool,

    /// Simulate uninstallation and print matching files without deleting
    #[arg(short = 'n', long = "dry-run", global = true)]
    pub dry_run: bool,

    /// Create a compressed rollback archive before deletion
    #[arg(
        short = 'b',
        long = "backup",
        global = true,
        conflicts_with = "no_backup"
    )]
    pub backup: bool,

    /// Skip automatic rollback backup creation
    #[arg(long = "no-backup", global = true)]
    pub no_backup: bool,

    /// Skip interactive confirmation prompt (scripting mode)
    #[arg(short = 'y', long = "yes", global = true)]
    pub yes: bool,

    /// Display DiskTree hierarchy before asking for confirmation
    #[arg(short = 't', long = "tree", global = true)]
    pub tree: bool,

    /// Verbose output with fine-grained scan logs
    #[arg(short = 'v', long = "verbose", global = true)]
    pub verbose: bool,

    /// Terminal theme: 'retro-green', 'amber', 'cyber', or 'plain'
    #[arg(short = 'c', long = "color", global = true, value_enum)]
    pub color: Option<ColorChoice>,

    /// Path to custom config.toml
    #[arg(long = "config", global = true)]
    pub config: Option<PathBuf>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Launch interactive ncdu-style TUI explorer & uninstaller (default if no command given)
    Tui {
        /// Optional directory path or package name to open
        target: Option<String>,
    },
    /// Uninstall software and purge all lingering data/config/cache
    Purge {
        /// Package or application name to purge
        pkg: String,
        /// Skip native package manager uninstall and scan residuals only
        #[arg(long = "skip-native")]
        skip_native: bool,
    },
    /// Render an interactive DiskTree (TUI in terminal, ASCII with --ascii/--dry-run)
    Tree {
        /// Package name or directory path to analyze
        target: String,
        /// Force static ASCII tree output instead of full-screen TUI
        #[arg(long = "ascii")]
        ascii: bool,
    },
    /// Scan system for orphaned packages, broken configs, and dead links
    Scan {
        /// Focus specifically on orphaned residuals and packages
        #[arg(long = "orphans")]
        orphans: bool,
    },
    /// Quick-clean known application cache and temp folders
    Clean {
        /// Optional package/app filter to clean caches for
        target: Option<String>,
    },
    /// Restore purged files from a previous rollback archive (or list stored backups)
    Restore {
        /// Path or filename of rollback .tar.gz archive
        #[arg(required_unless_present = "list")]
        file: Option<PathBuf>,
        /// List available rollback archives in the backup directory
        #[arg(short = 'l', long = "list")]
        list: bool,
    },
    /// List or prune stored .tar.gz rollback archives
    Backups {
        #[command(subcommand)]
        action: Option<BackupsAction>,
    },
    /// Print retro-uninstaller version details
    Version,
}

#[derive(Subcommand, Debug, Clone)]
pub enum BackupsAction {
    /// List stored rollback archives and total backup storage size
    List,
    /// Remove older rollback archives to reclaim disk space
    Prune {
        /// Keep at least this many newest rollback archives (defaults to 5 if --older-than is unset)
        #[arg(long = "keep")]
        keep: Option<usize>,
        /// Only prune archives older than this many days
        #[arg(long = "older-than")]
        older_than: Option<u64>,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "retro-uninstaller",
    version,
    about = "The deep, residual-hunting uninstaller & ncdu-style DiskTree explorer for Linux"
)]
pub struct Cli {
    #[command(flatten)]
    pub opts: GlobalOpts,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_flags_after_subcommand() {
        let cli = Cli::try_parse_from([
            "retro-uninstaller",
            "purge",
            "discord",
            "--dry-run",
            "--backup",
            "-d",
            "-c",
            "amber",
        ])
        .unwrap();

        assert!(cli.opts.dry_run);
        assert!(cli.opts.backup);
        assert!(cli.opts.deep);
        assert_eq!(cli.opts.color, Some(ColorChoice::Amber));
        match cli.command {
            Some(Command::Purge { pkg, skip_native }) => {
                assert_eq!(pkg, "discord");
                assert!(!skip_native);
            }
            _ => panic!("expected Purge subcommand"),
        }
    }

    #[test]
    fn parses_scan_orphans_and_cyan_alias() {
        let cli =
            Cli::try_parse_from(["retro-uninstaller", "-c", "cyan", "scan", "--orphans"]).unwrap();

        assert_eq!(cli.opts.color, Some(ColorChoice::Cyber));
        assert!(matches!(cli.command, Some(Command::Scan { orphans: true })));
    }

    #[test]
    fn parses_no_subcommand_as_none_for_tui_launch() {
        let cli = Cli::try_parse_from(["retro-uninstaller"]).unwrap();
        assert!(cli.command.is_none());

        let tui_cli = Cli::try_parse_from(["retro-uninstaller", "tui", "/tmp"]).unwrap();
        assert!(matches!(
            tui_cli.command,
            Some(Command::Tui { target: Some(t) }) if t == "/tmp"
        ));
    }

    #[test]
    fn parses_restore_list_and_backups_prune_flags() {
        let list_cli = Cli::try_parse_from(["retro-uninstaller", "restore", "--list"]).unwrap();
        assert!(matches!(
            list_cli.command,
            Some(Command::Restore {
                file: None,
                list: true
            })
        ));

        let prune_cli = Cli::try_parse_from([
            "retro-uninstaller",
            "backups",
            "prune",
            "--keep",
            "3",
            "--older-than",
            "14",
        ])
        .unwrap();
        assert!(matches!(
            prune_cli.command,
            Some(Command::Backups {
                action: Some(BackupsAction::Prune {
                    keep: Some(3),
                    older_than: Some(14)
                })
            })
        ));
    }
}
