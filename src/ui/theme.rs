use crate::config::ThemeName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub theme: ThemeName,
}

impl Palette {
    pub fn new(theme: ThemeName) -> Self {
        Self { theme }
    }

    pub fn resolve(cli_choice: Option<ThemeName>, config_theme: ThemeName, no_color: bool) -> Self {
        let theme = match cli_choice {
            Some(chosen) => chosen,
            None if no_color => ThemeName::Plain,
            None => config_theme,
        };
        Self { theme }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.theme == ThemeName::Plain {
            text.to_string()
        } else {
            format!("\x1b[{code}m{text}\x1b[0m")
        }
    }

    pub fn primary(&self, text: &str) -> String {
        let code = match self.theme {
            ThemeName::RetroGreen => "32",
            ThemeName::Amber => "33",
            ThemeName::Cyber => "36",
            ThemeName::Plain => "",
        };
        self.paint(code, text)
    }

    pub fn accent(&self, text: &str) -> String {
        let code = match self.theme {
            ThemeName::RetroGreen => "1;92",
            ThemeName::Amber => "1;93",
            ThemeName::Cyber => "1;95",
            ThemeName::Plain => "",
        };
        self.paint(code, text)
    }

    pub fn warn(&self, text: &str) -> String {
        let code = match self.theme {
            ThemeName::RetroGreen => "1;33",
            ThemeName::Amber => "1;38;5;214",
            ThemeName::Cyber => "1;33",
            ThemeName::Plain => "",
        };
        self.paint(code, text)
    }

    pub fn danger(&self, text: &str) -> String {
        let code = match self.theme {
            ThemeName::RetroGreen | ThemeName::Amber | ThemeName::Cyber => "1;91",
            ThemeName::Plain => "",
        };
        self.paint(code, text)
    }

    pub fn dim(&self, text: &str) -> String {
        let code = match self.theme {
            ThemeName::RetroGreen => "2;32",
            ThemeName::Amber => "2;33",
            ThemeName::Cyber => "2;36",
            ThemeName::Plain => "",
        };
        self.paint(code, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_theme_emits_no_ansi_escape_sequences() {
        let p = Palette::new(ThemeName::Plain);
        assert_eq!(p.primary("hello"), "hello");
        assert_eq!(p.warn("warn"), "warn");
        assert_eq!(p.danger("err"), "err");
        assert!(!p.accent("ok").contains('\x1b'));
    }

    #[test]
    fn colored_themes_emit_ansi_and_respect_no_color_unless_overridden() {
        let auto_plain = Palette::resolve(None, ThemeName::RetroGreen, true);
        assert_eq!(auto_plain.theme, ThemeName::Plain);

        let forced_amber = Palette::resolve(Some(ThemeName::Amber), ThemeName::RetroGreen, true);
        assert_eq!(forced_amber.theme, ThemeName::Amber);
        assert!(forced_amber.primary("hi").contains('\x1b'));
    }
}
