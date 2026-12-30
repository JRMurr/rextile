//! `rextile menu`: pick a session, or an action from the daemon's catalog, in a dmenu-style
//! picker such as rofi, and run what was picked as a `rextile` command.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::actions::{Action, Input};
use crate::config::Config;
use rextile_ipc::{self as ipc, Native, Place, Request, SendWindow};

/// The picker reads the prompt from this variable.
const PROMPT_VAR: &str = "REXTILE_PROMPT";
/// How long the menu waits for the daemon's list before showing the server offline.
const LIST_TIMEOUT: Duration = Duration::from_secs(1);
/// Longer: the daemon asks every pane for its ports.
const ACTIONS_TIMEOUT: Duration = Duration::from_secs(3);

const TOP: &str = "rex";
const OFFLINE: &str = "Rex offline";
const FAILED: &str = "failed";
/// After a verb whose targets come next.
const MORE: &str = "…";
const BETWEEN: &str = " · ";
/// Picking a session or tab toggles it, rather than the catalog's `show`.
const TOGGLE: &str = "toggle";
const SHOW: &str = "show";
const SEND: &str = "send window to";
const OUT: &str = "← Out of this tab";
const YES: &str = "Yes";
const NO: &str = "No";
/// Marks the shown tab, and a session with a shown tab.
const SHOWN: &str = "●";
const HIDDEN: &str = " ";

/// The daemon's `ls` reply, as far as the menu reads it.
#[derive(Debug, Deserialize)]
pub struct Listing {
    pub sessions: Vec<ListedSession>,
}

#[derive(Debug, Deserialize)]
pub struct ListedSession {
    pub session_id: String,
    pub label: String,
    /// The host holding it; `None` on the configured server.
    #[serde(default)]
    pub host: Option<String>,
    pub windows: Vec<ListedWindow>,
}

#[derive(Debug, Deserialize)]
pub struct ListedWindow {
    pub window_id: String,
    /// What it reads as: its label, or for an unnamed tab its programs' name.
    pub name: String,
    pub blocks: Vec<serde_json::Value>,
    pub shown: bool,
}

/// A dmenu-style picker: shows entries under a prompt, returns the line picked or typed.
pub trait Pick {
    /// `None` when the picker was dismissed.
    fn pick(&mut self, prompt: &str, entries: &[String]) -> Option<String>;
}

/// Runs a shell command, such as `rofi -dmenu`, once per pick.
pub struct Picker {
    pub command: String,
}

impl Picker {
    /// The one in `config` when given; otherwise the running daemon's, whose settings may be
    /// elsewhere, or without a daemon the default settings file's.
    pub async fn find(config: Option<&Path>) -> Result<Self> {
        if config.is_none()
            && let Ok(command) = fetch(&Request::Picker, LIST_TIMEOUT).await
        {
            return Ok(Self { command });
        }
        let command = Config::load(config)?.menu;
        Ok(Self { command })
    }
}

impl Pick for Picker {
    fn pick(&mut self, prompt: &str, entries: &[String]) -> Option<String> {
        let run = || -> Result<Option<String>> {
            let mut child = Command::new("sh")
                .args(["-c", &self.command])
                .env(PROMPT_VAR, prompt)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .with_context(|| format!("running {}", self.command))?;

            let mut stdin = child.stdin.take().context("picker stdin")?;
            for entry in entries {
                writeln!(stdin, "{entry}")?;
            }
            drop(stdin);

            let output = child.wait_with_output()?;
            if !output.status.success() {
                return Ok(None);
            }
            let picked = String::from_utf8_lossy(&output.stdout);
            Ok(Some(picked.trim_end_matches('\n').to_string()))
        };
        run().unwrap_or_else(|err| {
            eprintln!("rextile: {err:#}");
            None
        })
    }
}

/// Show the menu, and run what was picked.
pub async fn run(picker: &mut impl Pick) -> Result<()> {
    let listing: Option<Listing> = fetch(&Request::Ls, LIST_TIMEOUT).await.ok();
    let actions: Vec<Action> = match listing {
        None => Vec::new(),
        Some(_) => match fetch(&Request::Actions, ACTIONS_TIMEOUT).await {
            Ok(actions) => actions,
            Err(err) => return failed(picker, &format!("{err:#}")),
        },
    };

    let Some(args) = choose(listing.as_ref(), &actions, picker) else {
        return Ok(());
    };
    // Shown in the picker: run from a key binding, nothing else would show it.
    let output = Command::new(std::env::current_exe()?)
        .args(&args)
        .output()?;
    if !output.status.success() {
        return failed(picker, &String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

/// Pick where the focused window of another program goes, and move it there.
pub async fn send(picker: &mut impl Pick) -> Result<()> {
    // First: the picker may take the focus.
    let native: Native = match fetch(&Request::Native, LIST_TIMEOUT).await {
        Ok(native) => native,
        Err(err) => return failed(picker, &format!("{err:#}")),
    };
    let listing: Listing = match fetch(&Request::Ls, LIST_TIMEOUT).await {
        Ok(listing) => listing,
        Err(err) => return failed(picker, &format!("{err:#}")),
    };

    let Some(to) = destination(&listing, &native, picker) else {
        return Ok(());
    };
    let window = native.window;
    if let Err(err) = ipc::send(&Request::Send(SendWindow { window, to })).await {
        return failed(picker, &format!("{err:#}"));
    }
    Ok(())
}

/// Out of the window's tab first, or else the tab shown last.
fn destination(listing: &Listing, native: &Native, picker: &mut impl Pick) -> Option<Place> {
    let sessions = listing.sessions.iter();
    let mut tabs: Vec<(&ListedSession, &ListedWindow)> = sessions
        .flat_map(|session| session.windows.iter().map(move |tab| (session, tab)))
        .filter(|(_, tab)| native.tab.as_ref() != Some(&tab.window_id))
        .collect();
    tabs.sort_by_key(|(_, tab)| native.last.as_ref() != Some(&tab.window_id));

    let mut lines: Vec<(String, &ListedWindow)> = Vec::new();
    for (session, tab) in tabs {
        let line = format!(
            "{} {}{BETWEEN}{}",
            mark(tab.shown),
            session_name(session),
            tab.name
        );
        let line = unique(|l| lines.iter().any(|(taken, _)| taken == l), line);
        lines.push((line, tab));
    }

    let out = native.tab.iter().map(|_| OUT.to_string());
    let entries: Vec<String> = out
        .chain(lines.iter().map(|(line, _)| line.clone()))
        .collect();
    let picked = picker.pick(SEND, &entries)?;
    if native.tab.is_some() && picked == OUT {
        return Some(Place::Out);
    }
    find(&lines, &picked).map(|tab| Place::Tab(tab.window_id.clone()))
}

async fn fetch<T: DeserializeOwned>(request: &Request, timeout: Duration) -> Result<T> {
    let value = tokio::time::timeout(timeout, ipc::send(request))
        .await
        .context("the daemon took too long")??;
    Ok(serde_json::from_value(value)?)
}

fn failed(picker: &mut impl Pick, error: &str) -> Result<()> {
    let lines: Vec<String> = error.lines().map(String::from).collect();
    picker.pick(FAILED, &lines);
    Ok(())
}

/// Walk the picker from the top menu to the `rextile` arguments to run. `None` when dismissed
/// or offline.
pub fn choose(
    listing: Option<&Listing>,
    actions: &[Action],
    picker: &mut impl Pick,
) -> Option<Vec<String>> {
    let Some(listing) = listing else {
        picker.pick(TOP, &[OFFLINE.to_string()]);
        return None;
    };

    let listed: Vec<Action> = actions.iter().filter(|a| a.listed).cloned().collect();
    let actions = listed.as_slice();

    let sessions = session_lines(listing);
    let general: Vec<(String, &Action)> = actions
        .iter()
        .filter(|a| a.target.is_none())
        .map(|a| (general_line(a), a))
        .collect();
    let verbs = verb_lines(actions);

    let mut top: Vec<String> = sessions.keys().cloned().collect();
    top.extend(general.iter().map(|(line, _)| line.clone()));
    top.extend(verbs.iter().map(|(line, _)| line.clone()));
    let picked = picker.pick(TOP, &top)?;

    if let Some(session) = sessions.get(&picked) {
        return navigate(picker, session);
    }
    if let Some(action) = find(&general, &picked) {
        return finish(picker, action);
    }

    let verb = find(&verbs, &picked)?;
    let action = pick_target(picker, actions, verb)?;
    finish(picker, action)
}

/// What sits beside `picked` among `lines`.
fn find<T: Copy>(lines: &[(String, T)], picked: &str) -> Option<T> {
    lines
        .iter()
        .find(|(line, _)| line == picked)
        .map(|(_, t)| *t)
}

/// An action on nothing in particular: its label and detail.
fn general_line(action: &Action) -> String {
    match &action.detail {
        Some(detail) => format!("{} {detail}", action.label),
        None => action.label.clone(),
    }
}

/// One line per targeted action ID, in the catalog's order, each with its first action.
fn verb_lines(actions: &[Action]) -> Vec<(String, &Action)> {
    let mut verbs: Vec<(String, &Action)> = Vec::new();
    for action in actions {
        let Some(_) = action.target else { continue };
        if action.id == SHOW || verbs.iter().any(|(_, a)| a.id == action.id) {
            continue;
        }
        verbs.push((format!("{}{MORE}", action.label), action));
    }
    verbs
}

/// One of the actions with `verb`'s ID.
fn pick_target<'a>(
    picker: &mut impl Pick,
    actions: &'a [Action],
    verb: &Action,
) -> Option<&'a Action> {
    let lines = target_lines(actions, &verb.id);
    let entries: Vec<String> = lines.iter().map(|(line, _)| line.clone()).collect();
    let picked = picker.pick(&verb.label, &entries)?;
    find(&lines, &picked)
}

/// Each action with this ID, by its detail and subject; unique even when those repeat.
fn target_lines<'a>(actions: &'a [Action], id: &str) -> Vec<(String, &'a Action)> {
    let mut lines: Vec<(String, &Action)> = Vec::new();
    for action in actions.iter().filter(|a| a.id == id) {
        let subject = action.subject.clone().unwrap_or_default();
        let line = match &action.detail {
            Some(detail) => format!("{detail}{BETWEEN}{subject}"),
            None => subject,
        };
        let line = unique(|l| lines.iter().any(|(taken, _)| taken == l), line);
        lines.push((line, action));
    }
    lines
}

/// Asks for the action's input and confirmation, then gives its arguments.
fn finish(picker: &mut impl Pick, action: &Action) -> Option<Vec<String>> {
    let typed = match &action.input {
        Input::None => String::new(),
        Input::Text { prompt, .. } | Input::Words { prompt } => picker.pick(prompt, &[])?,
    };
    let args = action.argv(&typed)?;

    if let Some(question) = &action.confirm {
        confirm(picker, question)?;
    }
    Some(args)
}

/// `Some` once Yes is picked.
fn confirm(picker: &mut impl Pick, prompt: &str) -> Option<()> {
    let sure = picker.pick(prompt, &[NO.to_string(), YES.to_string()])?;
    (sure == YES).then_some(())
}

/// Toggles a one-tab session at once; otherwise the tab picked.
fn navigate(picker: &mut impl Pick, session: &ListedSession) -> Option<Vec<String>> {
    let target = match session.windows.len() {
        0 | 1 => &session.session_id,
        _ => &pick_tab(picker, session)?.window_id,
    };
    Some(vec![TOGGLE.to_string(), target.clone()])
}

fn pick_tab<'a>(picker: &mut impl Pick, session: &'a ListedSession) -> Option<&'a ListedWindow> {
    let tabs = tab_lines(session);
    let picked = picker.pick(&session.label, &tabs.keys().cloned().collect::<Vec<_>>())?;
    tabs.get(&picked).copied()
}

/// Each session's line, unique even when labels repeat.
fn session_lines(listing: &Listing) -> BTreeMap<String, &ListedSession> {
    let mut lines = BTreeMap::new();
    for session in &listing.sessions {
        let shown = session.windows.iter().any(|w| w.shown);
        let tabs = match session.windows.len() {
            1 => "1 tab".to_string(),
            n => format!("{n} tabs"),
        };
        let line = format!("{} {}  ·  {tabs}", mark(shown), session_name(session));
        let line = unique(|l| lines.contains_key(l), line);
        lines.insert(line, session);
    }
    lines
}

/// A session's label, and its host when it isn't on the configured server.
fn session_name(session: &ListedSession) -> String {
    match &session.host {
        Some(host) => format!("{} @ {host}", session.label),
        None => session.label.clone(),
    }
}

fn tab_lines(session: &ListedSession) -> BTreeMap<String, &ListedWindow> {
    let mut lines = BTreeMap::new();
    for window in &session.windows {
        let panes = match window.blocks.len() {
            1 => "1 pane".to_string(),
            n => format!("{n} panes"),
        };
        let line = format!("{} {}  ·  {panes}", mark(window.shown), window.name);
        let line = unique(|l| lines.contains_key(l), line);
        lines.insert(line, window);
    }
    lines
}

fn mark(shown: bool) -> &'static str {
    if shown { SHOWN } else { HIDDEN }
}

/// `line`, or `line` numbered when other entries already read the same.
fn unique(taken: impl Fn(&str) -> bool, line: String) -> String {
    if !taken(&line) {
        return line;
    }
    (2..)
        .map(|n| format!("{line}  ({n})"))
        .find(|numbered| !taken(numbered))
        .expect("a free number")
}

#[cfg(test)]
mod tests;
