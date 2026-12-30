//! How the daemon starts a pane bridge window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use rustix::process::{Pid, Signal, kill_process};

use super::plan::Pane;
use crate::model::Programs;
use crate::model::{PROMPT_CLASS, block_class};

/// The width of a question's window, in cells.
const PROMPT_COLUMNS: u16 = 90;
/// Closing the window only detaches, the program runs on in Rex.
const NO_CONFIRM: &str = "--confirm-close-surface=false";

#[derive(Clone)]
pub struct Launcher {
    /// The terminal command, such as `ghostty`.
    pub terminal: String,
    /// The `rextile-term` command, which opens in place of `terminal`.
    pub term: Option<String>,
    /// The `rex` command.
    pub rex: String,
    /// This executable.
    pub exe: PathBuf,
    /// How long a spawned window may take to open before it is asked for again.
    pub spawn_timeout: Duration,
    /// The user's own commands, which open in place of the terminal.
    pub programs: Arc<Programs>,
}

impl Launcher {
    /// The shell command for a pane's window, reaching its host at `endpoints`, in order.
    pub(super) fn command(&self, pane: &Pane, endpoints: &[String]) -> String {
        let class = quote(&block_class(&pane.block));
        match (&pane.program, &self.term) {
            (Some(program), _) => run(program, pane, endpoints),
            (None, Some(term)) => format!("{term} --class={class} {}", reach(pane, endpoints)),
            (None, None) => format!(
                "{} --class={class} {NO_CONFIRM} -e {} pane {}",
                self.terminal,
                self.rextile(),
                reach(pane, endpoints)
            ),
        }
    }

    /// The shell command for the window, `height` lines high, that asks the question held under
    /// `key`.
    pub(super) fn prompt(&self, key: &str, height: usize) -> String {
        let ask = format!("{} prompt {}", self.rextile(), quote(key));
        match &self.term {
            Some(term) => format!(
                "{term} --class={PROMPT_CLASS} --columns={PROMPT_COLUMNS} --rows={height} -- {ask}"
            ),
            None => format!(
                "{} --class={PROMPT_CLASS} --title=Rex {NO_CONFIRM} \
                 --window-width={PROMPT_COLUMNS} --window-height={height} -e {ask}",
                self.terminal,
            ),
        }
    }

    /// The shell command that ends every `rextile-term` but those of the configured build.
    pub(super) fn replace(&self) -> Option<String> {
        self.term.as_ref().map(|term| format!("{term} --replace"))
    }

    fn rextile(&self) -> String {
        quote(&self.exe.to_string_lossy())
    }
}

/// Kill process `pid` if it is a terminal opened for one pane, of `class`. Others may hold more:
/// `rextile-term` has every pane, and a user's program may be asking whether to save.
pub(super) fn kill_terminal(pid: i32, class: &str) -> Result<()> {
    let Ok(line) = std::fs::read_to_string(format!("/proc/{pid}/cmdline")) else {
        return Ok(());
    };
    if !is_terminal(&line.split('\0').collect::<Vec<_>>(), class) {
        return Ok(());
    }

    eprintln!("rextile: {class}'s terminal ignored being closed; killing it");
    let pid = Pid::from_raw(pid).context("no such process")?;
    kill_process(pid, Signal::KILL).context("killing a terminal")
}

/// Whether `words` are of a command that opens a pane of `class` in the configured terminal.
fn is_terminal(words: &[&str], class: &str) -> bool {
    let class = format!("--class={class}");
    words.contains(&class.as_str()) && words.contains(&NO_CONFIRM)
}

/// The arguments that name a pane and where its host is.
fn reach(pane: &Pane, endpoints: &[String]) -> String {
    let endpoints = endpoints.iter().flat_map(|at| ["--endpoint", at]);
    let pane = [pane.session.as_str(), pane.block.as_str()];
    let words = endpoints.chain(pane).map(quote);
    words.collect::<Vec<_>>().join(" ")
}

/// The shell command for a user's program. `rex` reads the `REX_` variables too, so that it acts
/// on the pane by default.
fn run(program: &str, pane: &Pane, endpoints: &[String]) -> String {
    let server = endpoints.first().map_or("", String::as_str);
    let env = [
        ("REXTILE_CLASS", block_class(&pane.block)),
        ("REX_SERVER", server.into()),
        ("REX_SESSION", pane.session.clone()),
        ("REX_BLOCK", pane.block.clone()),
    ];
    let env = env.map(|(name, value)| format!("{name}={}", quote(&value)));
    format!("env {} sh -c {}", env.join(" "), quote(program))
}

/// One shell word.
pub(super) fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::Manner;

    const ENDPOINTS: [&str; 2] = [
        "unix:///run/user/1000/it's/server.sock",
        "studio.tail1234.ts.net",
    ];

    fn launcher(term: Option<&str>) -> Launcher {
        Launcher {
            terminal: "ghostty".into(),
            term: term.map(Into::into),
            rex: "rex".into(),
            exe: "/nix/store/x-rextile/bin/rextile".into(),
            spawn_timeout: Duration::from_secs(1),
            programs: Arc::default(),
        }
    }

    fn pane(program: Option<&str>) -> Pane {
        Pane {
            manner: Manner::Tiled,
            host: "host:studio".into(),
            session: "session:a".into(),
            block: "block:01a2-b".into(),
            workspace: "rex-a-b".into(),
            program: program.map(Into::into),
        }
    }

    fn sh(command: &str) -> String {
        let output = std::process::Command::new("sh")
            .args(["-c", command])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    /// The words a shell takes `command` for.
    fn words(command: &str) -> Vec<String> {
        let printed = sh(&format!("printf '%s\\n' {command}"));
        printed.lines().map(Into::into).collect()
    }

    #[test]
    fn launches_the_pane_bridge_in_a_tagged_terminal() {
        let command = launcher(None).command(&pane(None), &ENDPOINTS.map(Into::into));
        assert_eq!(
            words(&command),
            [
                "ghostty",
                "--class=dev.rextile.b01a2-b",
                "--confirm-close-surface=false",
                "-e",
                "/nix/store/x-rextile/bin/rextile",
                "pane",
                "--endpoint",
                ENDPOINTS[0],
                "--endpoint",
                ENDPOINTS[1],
                "session:a",
                "block:01a2-b",
            ]
        );
    }

    #[test]
    fn rextile_term_opens_panes_in_place_of_the_terminal() {
        let launcher = launcher(Some("rextile-term --font 'Fira Code'"));
        let command = launcher.command(&pane(None), &ENDPOINTS.map(Into::into));
        assert_eq!(
            words(&command),
            [
                "rextile-term",
                "--font",
                "Fira Code",
                "--class=dev.rextile.b01a2-b",
                "--endpoint",
                ENDPOINTS[0],
                "--endpoint",
                ENDPOINTS[1],
                "session:a",
                "block:01a2-b",
            ]
        );
    }

    #[test]
    fn rextile_term_asks_questions_in_place_of_the_terminal() {
        assert_eq!(
            words(&launcher(Some("rextile-term")).prompt("it's 1", 7)),
            [
                "rextile-term",
                "--class=dev.rextile.prompt",
                "--columns=90",
                "--rows=7",
                "--",
                "/nix/store/x-rextile/bin/rextile",
                "prompt",
                "it's 1",
            ]
        );
    }

    #[test]
    fn only_a_pane_s_own_terminal_is_killed() {
        let killed = |term, program, block| {
            let command = launcher(term).command(&pane(program), &[]);
            let words = words(&command);
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            is_terminal(&words, &block_class(block))
        };
        assert!(killed(None, None, "block:01a2-b"));
        assert!(!killed(None, None, "block:other"));
        assert!(!killed(Some("rextile-term"), None, "block:01a2-b"));
        assert!(!killed(None, Some("my-canvas"), "block:01a2-b"));
    }

    #[test]
    fn tells_a_program_its_pane() {
        let program = r#"printf '%s\n' "$REXTILE_CLASS" "$REX_SERVER" "$REX_SESSION" "$REX_BLOCK""#;
        let endpoints = ["unix:///run/it's/rex.sock".to_string(), "studio".into()];

        // The user's own comes before rextile's.
        let command = launcher(Some("rextile-term")).command(&pane(Some(program)), &endpoints);
        assert_eq!(
            sh(&command),
            "dev.rextile.b01a2-b\nunix:///run/it's/rex.sock\nsession:a\nblock:01a2-b\n"
        );
    }
}
