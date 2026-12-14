use std::collections::BTreeSet;

const GENERIC_REVERSE_DNS_TAILS: &[&str] = &[
    "desktop", "app", "client", "gui", "cli", "linux", "bin", "browser",
];

const PKG_VARIANT_SUFFIXES: &[&str] = &[
    "-appimage",
    "-nightly",
    "-stable",
    "-unstable",
    "-snapshot",
    "-developer",
    "-beta",
    "-dev",
    "-canary",
    "-bin",
    "-git",
    "-esr",
    "-hg",
    "-svn",
    "-fresh",
    "-still",
    "-electron",
    "-wayland",
    "-x11",
    "-gtk",
    "-gtk3",
    "-gtk4",
    "-qt",
    "-qt5",
    "-qt6",
    "-lts",
    "-oss",
    "-nogui",
    "-headless",
];

const RDNS_PREFIXES: &[&str] = &[
    "com.", "org.", "net.", "io.", "dev.", "app.", "me.", "uk.", "de.", "fr.", "ch.", "ru.", "jp.",
    "tv.", "im.", "sh.", "cc.", "co.", "edu.", "gov.", "re.", "xyz.", "page.", "ink.", "one.",
    "rocks.", "social.", "studio.", "cloud.", "cafe.", "moe.", "pm.", "eu.", "nl.", "se.", "fi.",
    "ca.", "au.", "br.",
];

fn is_reverse_dns(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains('.') && RDNS_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

const GENERIC_REVERSE_DNS_NAMESPACES: &[&str] = &[
    "gnome",
    "kde",
    "plasma",
    "xfce",
    "lxqt",
    "mate",
    "cinnamon",
    "freedesktop",
    "gtk",
    "qt",
    "mozilla",
    "google",
    "microsoft",
    "apple",
    "gnu",
    "linux",
    "xdg",
    "system",
    "org",
    "com",
    "net",
    "io",
    "dev",
    "app",
];

/// Extracts the meaningful app identifier segment from a reverse-DNS ID,
/// stepping back one segment when the final token is generic (e.g. `org.telegram.desktop` -> `telegram`),
/// while refusing to promote broad desktop/vendor namespace prefixes like `gnome` or `kde`.
pub(crate) fn reverse_dns_app_token(id_lower: &str) -> Option<&str> {
    if !is_reverse_dns(id_lower) {
        return None;
    }
    let mut segs = id_lower.rsplit('.');
    let last = segs.next()?;
    if GENERIC_REVERSE_DNS_TAILS.contains(&last) {
        let prev = segs.next()?;
        if segs.next().is_some()
            && prev.len() >= 2
            && !GENERIC_REVERSE_DNS_NAMESPACES.contains(&prev)
        {
            return Some(prev);
        }
        return None;
    }
    (!GENERIC_REVERSE_DNS_NAMESPACES.contains(&last) && last.len() >= 2).then_some(last)
}

pub(crate) fn is_generic_launcher_exec(bin_lower: &str) -> bool {
    matches!(
        bin_lower,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "env"
            | "python"
            | "python3"
            | "perl"
            | "ruby"
            | "node"
            | "nodejs"
            | "electron"
            | "java"
            | "javaw"
            | "wine"
            | "wine64"
            | "pkexec"
            | "sudo"
            | "xdg-open"
            | "gio"
            | "flatpak"
            | "snap"
            | "steam-runtime"
            | "files"
            | "terminal"
    )
}

const BROWSER_FAMILY_PREFIX_ALIASES: &[(&str, &[&str])] = &[
    ("brave", &["bravesoftware", "brave", "brave-browser"]),
    ("google-chrome", &["google-chrome", "chrome"]),
    ("chromium", &["chromium", "chromium-browser"]),
    ("microsoft-edge", &["microsoft-edge", "edge"]),
    ("vivaldi", &["vivaldi"]),
    ("opera", &["opera"]),
];

const EXACT_APP_ALIASES: &[(&str, &[&str])] = &[
    ("firefox", &["mozilla", "firefox"]),
    ("firefox-developer-edition", &["mozilla", "firefox"]),
    ("firefox-esr", &["mozilla", "firefox"]),
    ("firefox-nightly", &["mozilla", "firefox"]),
    ("firefox-beta", &["mozilla", "firefox"]),
    ("chrome", &["google-chrome", "chrome"]),
    ("ungoogled-chromium", &["chromium", "chromium-browser"]),
    ("chromium-browser", &["chromium"]),
    ("edge", &["microsoft-edge", "edge"]),
    ("librewolf", &["librewolf"]),
    ("librewolf-community", &["librewolf"]),
    ("floorp", &["floorp"]),
    ("thorium", &["thorium", "thorium-browser"]),
    ("thorium-browser", &["thorium", "thorium-browser"]),
    ("waterfox", &["waterfox"]),
    ("helium", &["helium", "helium-browser"]),
    ("helium-browser", &["helium", "helium-browser"]),
    ("torbrowser", &["torbrowser", "tor-browser", "tor browser"]),
    (
        "torbrowser-launcher",
        &["torbrowser", "tor-browser", "tor browser"],
    ),
    ("tor-browser", &["torbrowser", "tor-browser", "tor browser"]),
    ("zen", &["zen", "zen-browser"]),
    ("zen-browser", &["zen", "zen-browser"]),
    ("zen_browser", &["zen", "zen-browser"]),
    ("zen-twilight", &["zen", "zen-browser"]),
    ("visual-studio-code", &["code"]),
    ("vscode", &["code"]),
    ("vscodium", &["codium", "vscode-oss"]),
    ("codium", &["vscodium", "vscode-oss"]),
    ("zed-editor", &["zed"]),
    ("spotify-launcher", &["spotify"]),
    ("anki", &["anki2"]),
    ("davinci-resolve", &["resolve"]),
    ("virtualbox", &["virtualbox vm", "virtualbox vms"]),
    ("vmware-workstation", &["vmware"]),
    ("vmware-player", &["vmware"]),
    ("docker-desktop", &["docker"]),
    ("podman-desktop", &["podman"]),
    ("teamspeak3", &["ts3client"]),
    ("proton-vpn-gtk-app", &["protonvpn", "proton"]),
    ("betterbird", &["betterbird", "thunderbird"]),
    ("hyprland", &["hypr"]),
    ("neovim", &["nvim"]),
    ("heroic-games-launcher", &["heroic"]),
    ("com.heroicgameslauncher.hgl", &["heroic"]),
    ("obs-studio", &["obs"]),
    ("jetbrains-toolbox", &["jetbrains"]),
    ("intellij-idea-community", &["jetbrains"]),
    ("intellij-idea-ultimate", &["jetbrains"]),
    ("pycharm", &["jetbrains"]),
    ("pycharm-community", &["jetbrains"]),
    ("pycharm-professional", &["jetbrains"]),
    ("clion", &["jetbrains"]),
    ("webstorm", &["jetbrains"]),
    ("goland", &["jetbrains"]),
    ("rustrover", &["jetbrains"]),
    ("rider", &["jetbrains"]),
    ("datagrip", &["jetbrains"]),
    ("phpstorm", &["jetbrains"]),
    ("rubymine", &["jetbrains"]),
    ("unityhub", &["unity3d", "unity-hub", "unityhub", "unity"]),
    ("unity", &["unity3d", "unity-hub", "unityhub", "unity"]),
    ("agy", &["antigravity", "agy"]),
    ("antigravity", &["antigravity", "agy"]),
    ("mysql", &["mysqldb", "mysql"]),
    ("mysqld", &["mysqldb", "mysql"]),
    ("mariadb", &["mysqldb", "mysql"]),
    ("mariadbd", &["mysqldb", "mysql"]),
    ("lampp", &["mysqldb", "mysql"]),
    ("cachyos-kernel-manager", &["cachyos-km", "cachyos"]),
];

fn is_generic_pkg_subtoken(tok: &str) -> bool {
    matches!(
        tok,
        "gtk"
            | "gtk2"
            | "gtk3"
            | "gtk4"
            | "qt"
            | "qt5"
            | "qt6"
            | "qtbase"
            | "configtool"
            | "common"
            | "data"
            | "bin"
            | "lib"
            | "libs"
            | "devel"
            | "dev"
            | "headers"
            | "doc"
            | "docs"
            | "utils"
            | "tools"
            | "plugins"
            | "plugin"
            | "theme"
            | "themes"
            | "icons"
            | "wayland"
            | "x11"
            | "chinese-addons"
            | "table-extra"
    )
}

fn expand_ecosystem_prefix_aliases(key: &str, out: &mut BTreeSet<String>) {
    for distro in [
        "cachyos",
        "garuda",
        "endeavouros",
        "manjaro",
        "nobara",
        "bazzite",
    ] {
        if key.starts_with(distro) && key.as_bytes().get(distro.len()) == Some(&b'-') {
            out.insert(distro.to_string());
        }
    }
    for ime_prefix in ["fcitx5-", "fcitx-", "ibus-"] {
        if let Some(rest) = key.strip_prefix(ime_prefix)
            && rest.len() >= 2
            && !is_generic_pkg_subtoken(rest)
        {
            out.insert(rest.to_string());
        }
    }
    for runtime_prefix in [
        "python-", "python3-", "ruby-", "perl-", "lua-", "lua51-", "lua53-", "lua54-", "luajit-",
        "nodejs-",
    ] {
        if let Some(rest) = key.strip_prefix(runtime_prefix)
            && rest.len() >= 4
            && !is_generic_pkg_subtoken(rest)
            && !is_generic_launcher_exec(rest)
        {
            out.insert(rest.to_string());
        }
    }
    if let Some(rest) = key.strip_prefix("lib")
        && rest.len() >= 4
        && !is_generic_pkg_subtoken(rest)
    {
        out.insert(rest.to_string());
    }
    if matches!(
        key,
        "qt5" | "qt6" | "qt5ct" | "qt6ct" | "qt5-base" | "qt6-base"
    ) {
        out.insert("qtproject".to_string());
    }
    for qt_prefix in ["qt5-", "qt6-"] {
        if let Some(rest) = key.strip_prefix(qt_prefix)
            && rest.len() >= 3
            && !is_generic_pkg_subtoken(rest)
        {
            out.insert(format!("qt{rest}"));
        }
    }
}

/// Collapses separator-heavy identifiers (`sublime-text`, `Sublime Text`, `Code - OSS`)
/// to lowercase ASCII alphanumerics when safe and non-generic (`len >= 4`).
pub(crate) fn collapse_alnum(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if !lower.contains([' ', '-', '_']) {
        return None;
    }
    let collapsed: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    (collapsed.len() >= 4
        && !is_generic_pkg_subtoken(&collapsed)
        && !is_generic_launcher_exec(&collapsed))
    .then_some(collapsed)
}

/// Expands a lowercased installed package/binary identifier with its reverse-DNS app token,
/// iteratively stripped packaging suffixes (e.g. `foo-bin-git` -> `foo-bin`, `foo`),
/// ecosystem/library/IME/runtime prefixes (`fcitx5-mozc`, `python-yt-dlp`, `libqalculate`),
/// well-known XDG folder / browser aliases, and separator-collapsed equivalents.
pub(crate) fn expand_installed_aliases(id_lower: &str, out: &mut BTreeSet<String>) {
    out.insert(id_lower.to_string());
    let mut keys: Vec<&str> = vec![id_lower];
    if let Some(tok) = reverse_dns_app_token(id_lower) {
        out.insert(tok.to_string());
        keys.push(tok);
    }
    let mut cur = id_lower;
    loop {
        let mut stripped_any = false;
        for suffix in PKG_VARIANT_SUFFIXES {
            if let Some(stripped) = cur.strip_suffix(suffix)
                && stripped.len() >= 2
                && !is_generic_pkg_subtoken(stripped)
                && !is_generic_launcher_exec(stripped)
            {
                out.insert(stripped.to_string());
                cur = stripped;
                keys.push(cur);
                stripped_any = true;
                break;
            }
        }
        if !stripped_any {
            break;
        }
    }
    for key in keys {
        expand_ecosystem_prefix_aliases(key, out);
        for (prefix, aliases) in BROWSER_FAMILY_PREFIX_ALIASES {
            if key
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            {
                for alias in *aliases {
                    out.insert((*alias).to_string());
                }
            }
        }
        for (exact, aliases) in EXACT_APP_ALIASES {
            if key == *exact {
                for alias in *aliases {
                    out.insert((*alias).to_string());
                }
            }
        }
    }
    let snapshot: Vec<String> = out.iter().cloned().collect();
    for item in snapshot {
        if !is_reverse_dns(&item)
            && let Some(collapsed) = collapse_alnum(&item)
        {
            out.insert(collapsed);
        }
    }
}
