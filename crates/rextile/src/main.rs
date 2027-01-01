mod actions;
mod config;
mod daemon;
#[cfg(test)]
mod docs;
mod events;
mod listing;
mod menu;
mod prompt;
mod status;
mod tty;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use config::Config;
use listing::ForwardEntry;
use rextile_ipc::{
    self as ipc, MoveTab, Native, NewHost, NewSession, Open, Place, Rename, Request, RunAction,
    SendWindow, Side, operate,
};
#[cfg(test)]
use rextile_wm::testing;
use rextile_wm::{changes, model, wm};

/// Shown below `--help`'s commands.
const NAMING: &str =
    "A session is named by ID, label or `label @ host`; a label several share is refused.";

/// Rex blocks as Hyprland or sway windows.
#[derive(Parser)]
#[command(version, after_help = NAMING)]
struct Cli {
    /// The Rex server's endpoint: `unix:///path` or a socket path.
    #[arg(long, env = "REX_SERVER", global = true)]
    server: Option<String>,

    /// Settings file; default `~/.config/rextile/config.toml`.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Keep a window per Rex pane, and a workspace per tab.
    Daemon,
    /// List sessions and their tabs.
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Print what `ls --json` gives, now and at each change, a line each.
    Watch,
    /// Print each event from now on, such as a tab coming to need you, a JSON line each.
    Events,
    /// Wait until the daemon is at rest: it took in all that Rex and the window manager told
    /// before this, and what it did about that is over. For scripts and tests.
    Settle {
        /// Give up after this many seconds, and say what the daemon waits for.
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Show a session's active tab, or a tab by ID. A minimized pane, by its layer's ID, comes back.
    Show { target: String },
    /// Hide a session's active tab, or a tab by ID.
    Hide { target: String },
    /// Show or hide a session's active tab, a tab by ID, or without a target the last shown tab.
    Toggle { target: Option<String> },
    /// Create a session with one shell, and show it.
    New {
        label: Option<String>,
        /// A host from `rex hosts` to create it on; default the configured server.
        #[arg(long)]
        host: Option<String>,
    },
    /// Open a tab with one shell in a session, and show it.
    NewTab { session: String },
    /// Destroy a session and every block in it.
    Kill { session: String },
    /// Close a tab by ID and every block in it, ending their programs.
    CloseTab { tab: String },
    /// Move a tab by ID before another, by default to the end, or to another session.
    MoveTab {
        tab: String,
        /// The tab to put it before.
        #[arg(long)]
        before: Option<String>,
        /// The session to move it to, on the same server; it keeps running and shows there.
        #[arg(long)]
        to: Option<String>,
    },
    /// Rename a session, or a tab by ID; without a label, back to Rex's own.
    Rename {
        target: String,
        #[arg(default_value = "")]
        label: String,
    },
    /// Open a shell beside the focused pane, and focus it.
    Split {
        #[arg(value_enum, default_value_t)]
        side: Side,
    },
    /// Return the focused pane to its tab, from wherever its window was moved, and show the tab.
    Back,
    /// Move the focused window of another program into a tab, and show it there. Rex isn't told.
    Send {
        /// A session, for its active tab, or a tab by ID; without one, pick in rofi, or the
        /// configured picker, which also offers to take the window out of its tab.
        target: Option<String>,
        /// Take it out of its tab.
        #[arg(long, conflicts_with = "target")]
        out: bool,
        /// Another window than the focused one, by the address `rextile actions` gives.
        #[arg(long)]
        window: Option<String>,
    },
    /// Close the focused pane's block. Its program ends 5 minutes later, unless `undo-close`
    /// brings it back.
    Close,
    /// Bring back the pane that `close` closed last.
    UndoClose,
    /// Float the focused pane over its tab, or put it back in the layout if it floats.
    Float,
    /// Have the focused pane fill its tab, or put it back. On Hyprland only.
    Zoom,
    /// Hide the focused floating pane. Its program runs on until `restore` brings it back.
    Minimize,
    /// Bring back the pane minimized last in the focused tab, or in the one shown last.
    Restore,
    /// Select and copy text in the focused pane by keyboard. In rextile-term only.
    CopyMode {
        /// Another step than entering it, named as in Rex's `pane.copy_mode` actions, such as
        /// `move`; `copy` is `pane.copy`.
        #[arg(default_value = "enter")]
        operation: String,
        /// The action's arguments, in JSON.
        #[arg(value_parser = json)]
        args: Option<serde_json::Value>,
    },
    /// List the ports panes' programs listen on.
    Ports {
        #[arg(long)]
        json: bool,
    },
    /// Open a URL here, as a program in the block would with `rex open`.
    Open {
        #[arg(long)]
        block: String,
        url: String,
    },
    /// List what can be done, and to what, as `rextile` commands.
    Actions {
        #[arg(long)]
        json: bool,
    },
    /// Run an action that Rex's configuration file defines with `rex.action`, on the focused pane
    /// if there is one.
    Run {
        name: String,
        /// A host from `rex hosts` whose action it is; default the configured server.
        #[arg(long)]
        host: Option<String>,
    },
    /// Have the next keys do what Rex's configuration file binds them to with `rex.bind`, in the
    /// focused pane. In rextile-term only.
    RexKey,
    /// Ask a question that an action asked; the daemon opens windows with it.
    #[command(hide = true)]
    Prompt { key: String },
    /// List the forwards the daemon keeps.
    Forwards {
        #[arg(long)]
        json: bool,
    },
    /// Stop the forward to this machine's port.
    Unforward { port: u16 },
    /// Add a host to the configured server's list.
    AddHost {
        label: String,
        #[arg(required = true)]
        endpoints: Vec<String>,
    },
    /// Remove a host from the configured server's list.
    RemoveHost { label: String },
    /// Pick a session or an action in rofi, or the configured picker.
    Menu,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // Exit now: the runtime would otherwise wait on blocking calls, such as a name lookup.
    match run(Cli::parse()).await {
        Ok(()) => std::process::exit(0),
        Err(err) => {
            eprintln!("rextile: {err:#}");
            std::process::exit(1)
        }
    }
}

/// Wait until the daemon is at rest, for `limit` at most.
async fn settle(limit: Option<Duration>) -> Result<()> {
    let settled = ipc::send(&Request::Settle);
    let Some(limit) = limit else {
        return settled.await.map(drop);
    };
    match tokio::time::timeout(limit, settled).await {
        Ok(settled) => settled.map(drop),
        Err(_) => {
            let why = ipc::send(&Request::Unsettled).await?;
            let why = why
                .as_str()
                .unwrap_or("it is yet to take in what it was told");
            bail!("the daemon is not at rest: {why}");
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let request = match cli.command {
        Command::Ls { json } => return print_list(ipc::send(&Request::Ls).await?, json),
        Command::Actions { json } => {
            return print_actions(ipc::send(&Request::Actions).await?, json);
        }
        Command::Watch => return ipc::follow(&Request::Subscribe).await,
        Command::Events => return ipc::follow(&Request::Events).await,
        Command::Settle { timeout } => return settle(timeout.map(Duration::from_secs)).await,
        Command::Show { target } => Request::Show(target),
        Command::Hide { target } => Request::Hide(target),
        Command::Toggle { target } => Request::Toggle(target),
        Command::New { label, host } => Request::New(NewSession { label, host }),
        Command::NewTab { session } => Request::NewTab(session),
        Command::Kill { session } => Request::Kill(session),
        Command::CloseTab { tab } => Request::CloseTab(tab),
        Command::MoveTab { tab, before, to } => Request::MoveTab(MoveTab { tab, before, to }),
        Command::Rename { target, label } => Request::Rename(Rename { target, label }),
        Command::Split { side } => Request::Split(side),
        Command::Back => Request::Back,
        Command::Send {
            target,
            out,
            window,
        } => {
            let to = match target {
                Some(target) => Place::Tab(target),
                None if out => Place::Out,
                None => {
                    let mut picker = menu::Picker::find(cli.config.as_deref()).await?;
                    return menu::send(&mut picker).await;
                }
            };
            let window = match window {
                Some(window) => window,
                None => {
                    let native = ipc::send(&Request::Native).await?;
                    serde_json::from_value::<Native>(native)?.window
                }
            };
            Request::Send(SendWindow { window, to })
        }
        Command::Close => Request::Close,
        Command::UndoClose => Request::UndoClose,
        Command::Float => Request::Float,
        Command::Zoom => Request::Zoom,
        Command::Minimize => Request::Minimize,
        Command::Restore => Request::Restore,
        Command::CopyMode { operation, args } => {
            Request::CopyMode(operate::operation(&operation, &args.unwrap_or_default())?)
        }
        Command::Ports { json } => return print_ports(ipc::send(&Request::Ports).await?, json),
        Command::Open { block, url } => Request::Open(Open {
            block,
            url,
            back: None,
        }),
        Command::Run { name, host } => Request::Run(RunAction { name, host }),
        Command::RexKey => Request::RexKey,
        Command::Prompt { key } => return prompt::run(key).await,
        Command::Forwards { json } => {
            return print_forwards(ipc::send(&Request::Forwards).await?, json);
        }
        Command::Unforward { port } => Request::Unforward(port),
        Command::AddHost { label, endpoints } => Request::AddHost(NewHost { label, endpoints }),
        Command::RemoveHost { label } => Request::RemoveHost(label),
        Command::Menu => {
            let mut picker = menu::Picker::find(cli.config.as_deref()).await?;
            return menu::run(&mut picker).await;
        }
        Command::Daemon => {
            let (endpoint, config) = settings(cli.server, cli.config)?;
            let launcher = daemon::Launcher {
                term: config.term,
                rex: config.rex,
                exe: std::env::current_exe()?,
                spawn_timeout: Duration::from_secs(config.spawn_timeout_secs),
                programs: Arc::new(config.programs),
            };
            return daemon::run(endpoint, launcher, config.hook, config.menu).await;
        }
    };
    ipc::send(&request).await.map(drop)
}

/// On its own, clap takes JSON for a string.
fn json(text: &str) -> serde_json::Result<serde_json::Value> {
    serde_json::from_str(text)
}

/// The Rex endpoint and the config, for the commands that talk to Rex.
fn settings(server: Option<String>, path: Option<PathBuf>) -> Result<(String, Config)> {
    let config = Config::load(path.as_deref())?;
    let endpoint = server
        .or(config.server.clone())
        .context("no Rex server: pass --server, set REX_SERVER or set server in the config")?;
    Ok((endpoint, config))
}

fn print_ports(ports: serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{ports}");
        return Ok(());
    }
    let ports: Vec<ipc::ListedPort> = serde_json::from_value(ports)?;
    for port in ports {
        let at = port.host.map(|h| format!(" @ {h}")).unwrap_or_default();
        let program = port.program.unwrap_or_default();
        println!(
            "{}  {program}  {} › {}{at}  {}",
            port.listener.port, port.session, port.tab, port.block
        );
    }
    Ok(())
}

fn print_actions(actions: serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{actions}");
        return Ok(());
    }
    let actions: Vec<actions::Action> = serde_json::from_value(actions)?;
    for action in actions {
        let detail = action.detail.map(|d| format!(" {d}")).unwrap_or_default();
        let subject = action
            .subject
            .map(|s| format!(" · {s}"))
            .unwrap_or_default();
        println!(
            "{}{detail}{subject}  rextile {}",
            action.label,
            action.command.join(" ")
        );
    }
    Ok(())
}

fn print_forwards(forwards: serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{forwards}");
        return Ok(());
    }
    let forwards: Vec<ForwardEntry> = serde_json::from_value(forwards)?;
    for forward in forwards {
        println!(
            "localhost:{}  →  {} on {}",
            forward.local, forward.port, forward.host
        );
    }
    Ok(())
}

fn print_list(list: serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }

    for session in list["sessions"].as_array().into_iter().flatten() {
        let label = session["label"].as_str().unwrap_or("");
        let id = session["session_id"].as_str().unwrap_or("");
        match session["host"].as_str() {
            Some(host) => println!("{label} @ {host}  {id}"),
            None => println!("{label}  {id}"),
        }
        for window in session["windows"].as_array().into_iter().flatten() {
            let mark = if window["shown"] == true { "*" } else { " " };
            let blocks = window["blocks"].as_array().map_or(0, Vec::len);
            println!(
                "  {mark} {}  {}  {blocks} panes",
                window["label"].as_str().unwrap_or(""),
                window["window_id"].as_str().unwrap_or("")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_step_of_copy_mode_takes_json() {
        let to_top = r#"{"to": "history_top"}"#;
        let cli = Cli::try_parse_from(["rextile", "copy-mode", "move", to_top]).unwrap();
        let Command::CopyMode { args, .. } = cli.command else {
            panic!("another command");
        };
        assert_eq!(args, Some(json!({"to": "history_top"})));
        assert!(Cli::try_parse_from(["rextile", "copy-mode", "move", "{"]).is_err());
    }
}
