//! How the daemon starts a pane's window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::plan::Pane;
use crate::model::Programs;
use crate::model::{PROMPT_CLASS, block_class};

/// The width of a question's window, in cells.
const PROMPT_COLUMNS: u16 = 90;

#[derive(Clone)]
pub struct Launcher {
    /// The `rextile-term` command.
    pub term: String,
    /// The `rex` command.
    pub rex: String,
    /// This executable.
    pub exe: PathBuf,
    /// How long a spawned window may take to open before it is asked for again.
    pub spawn_timeout: Duration,
    /// The user's own commands, which open in place of `rextile-term`.
    pub programs: Arc<Programs>,
}

impl Launcher {
    /// The shell command for a pane's window, reaching its host at `endpoints`, in order.
    pub(super) fn command(&self, pane: &Pane, endpoints: &[String]) -> String {
        let class = quote(&block_class(&pane.block));
        match &pane.program {
            Some(program) => run(program, pane, endpoints),
            None => format!("{} --class={class} {}", self.term, reach(pane, endpoints)),
        }
    }

    /// The shell command for the window, `height` lines high, that asks the question held under
    /// `key`.
    pub(super) fn prompt(&self, key: &str, height: usize) -> String {
        format!(
            "{} --class={PROMPT_CLASS} --columns={PROMPT_COLUMNS} --rows={height} -- {} prompt {}",
            self.term,
            quote(&self.exe.to_string_lossy()),
            quote(key)
        )
    }

    /// The shell command that ends every `rextile-term` but those of the configured build.
    pub(super) fn replace(&self) -> String {
        format!("{} --replace", self.term)
    }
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

    fn launcher(term: &str) -> Launcher {
        Launcher {
            term: term.into(),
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
    fn a_pane_opens_in_rextile_term() {
        let launcher = launcher("rextile-term --font 'Fira Code'");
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
    fn a_question_is_asked_in_rextile_term() {
        assert_eq!(
            words(&launcher("rextile-term").prompt("it's 1", 7)),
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
    fn tells_a_program_its_pane() {
        let program = r#"printf '%s\n' "$REXTILE_CLASS" "$REX_SERVER" "$REX_SESSION" "$REX_BLOCK""#;
        let endpoints = ["unix:///run/it's/rex.sock".to_string(), "studio".into()];

        // The user's own comes before rextile's.
        let command = launcher("rextile-term").command(&pane(Some(program)), &endpoints);
        assert_eq!(
            sh(&command),
            "dev.rextile.b01a2-b\nunix:///run/it's/rex.sock\nsession:a\nblock:01a2-b\n"
        );
    }
}
