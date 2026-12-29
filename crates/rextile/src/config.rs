//! `~/.config/rextile/config.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::model::Programs;

const DEFAULT_TERMINAL: &str = "ghostty";
const DEFAULT_REX: &str = "rex";
const DEFAULT_SPAWN_TIMEOUT_SECS: u64 = 10;
/// dmenu-style: entries on stdin, the pick on stdout. The prompt is in `$REXTILE_PROMPT`.
const DEFAULT_MENU: &str = r#"rofi -dmenu -i -p "$REXTILE_PROMPT""#;

#[derive(Debug, Deserialize, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The Rex server's endpoint; `--server` and `REX_SERVER` override it.
    pub server: Option<String>,
    /// The Ghostty command: panes open with options only Ghostty takes.
    pub terminal: String,
    /// The `rextile-term` command, which opens panes and questions in place of `terminal`.
    pub term: Option<String>,
    /// The `rex` command, which forwards ports and copies files from other machines.
    pub rex: String,
    /// The picker `rextile menu` runs through `sh -c`.
    pub menu: String,
    /// Seconds a pane window may take to open before the daemon spawns it again.
    pub spawn_timeout_secs: u64,
    /// Run through `sh -c` at each event, given it as JSON on stdin and its name in
    /// `$REXTILE_EVENT`.
    pub hook: Option<String>,
    /// Run through `sh -c` in place of the terminal, for these types of pane.
    pub programs: Programs,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: None,
            terminal: DEFAULT_TERMINAL.into(),
            term: None,
            rex: DEFAULT_REX.into(),
            menu: DEFAULT_MENU.into(),
            spawn_timeout_secs: DEFAULT_SPAWN_TIMEOUT_SECS,
            hook: None,
            programs: Programs::new(),
        }
    }
}

impl Config {
    /// Read `path`, or the default file. A missing default file means the defaults.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let (path, required) = match path {
            Some(path) => (path.to_path_buf(), true),
            None => (default_path(), false),
        };

        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if !required && err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
    }
}

fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("rextile").join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_settings_and_defaults_the_rest() {
        let config: Config = toml::from_str(r#"server = "unix:///run/rex/server.sock""#).unwrap();
        assert_eq!(
            config,
            Config {
                server: Some("unix:///run/rex/server.sock".into()),
                terminal: "ghostty".into(),
                term: None,
                rex: DEFAULT_REX.into(),
                menu: DEFAULT_MENU.into(),
                spawn_timeout_secs: DEFAULT_SPAWN_TIMEOUT_SECS,
                hook: None,
                programs: Programs::new(),
            }
        );
    }

    #[test]
    fn reads_the_program_of_a_pane_type() {
        let config: Config = toml::from_str(
            r#"
            [programs]
            "com.superlogical.fs.browser" = "my-files"
            "#,
        )
        .unwrap();
        assert_eq!(config.programs["com.superlogical.fs.browser"], "my-files");
    }

    #[test]
    fn rejects_unknown_settings() {
        assert!(toml::from_str::<Config>("termnial = \"foot\"").is_err());
    }
}
