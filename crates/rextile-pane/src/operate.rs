//! What a pane's window is asked to do from outside it.

use std::time::Duration;

use anyhow::{Context, Result};
use rextile_vt::copying::Operation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::sleep;

use crate::ipc::{self, Request};
use crate::leader::Binding;

/// Between tries while the daemon is away.
const RETRY: Duration = Duration::from_secs(1);

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Task {
    /// For its copy mode.
    Copying(Operation),
    /// Take the next keys for these.
    Lead { bindings: Vec<Binding> },
}

/// The operation that a Rex action does, by its name without `pane.` or `pane.copy_mode.`.
pub fn operation(name: &str, args: &Value) -> Result<Operation> {
    let none = args.is_null() || args.as_object().is_some_and(|args| args.is_empty());
    let mut asked = json!({"operation": name});
    if !none {
        asked["args"] = args.clone();
    }
    serde_json::from_value(asked).with_context(|| format!("copy mode can't {name} {args}"))
}

/// What the daemon asks of one block's window. It is asked again once it is back.
pub struct Asked {
    request: Request,
    open: Option<(Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf)>,
}

impl Asked {
    pub fn of(block: String) -> Self {
        Self {
            request: Request::Operations(block),
            open: None,
        }
    }

    pub async fn next(&mut self) -> Task {
        loop {
            let Some((lines, _)) = &mut self.open else {
                self.open = ipc::open(&self.request).await.ok();
                if self.open.is_none() {
                    sleep(RETRY).await;
                }
                continue;
            };
            let Ok(Some(line)) = lines.next_line().await else {
                self.open = None;
                sleep(RETRY).await;
                continue;
            };
            match serde_json::from_str(&line) {
                Ok(task) => return task,
                // Of another version.
                Err(err) => eprintln!("rextile: a task: {err}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rextile_vt::copying::{Direction, Find, Kind, Move, To};

    use super::*;

    #[test]
    fn tasks_are_told_apart() {
        let binding = Binding {
            keys: vec!["ctrl+b".into(), "u".into()],
            action: "hello".into(),
            args: Value::Null,
            mode: None,
        };
        let lead = Task::Lead {
            bindings: vec![binding],
        };
        for task in [Task::Copying(Operation::Enter), lead] {
            let line = serde_json::to_string(&task).unwrap();
            assert_eq!(serde_json::from_str::<Task>(&line).unwrap(), task);
        }
    }

    #[test]
    fn rex_actions_are_operations() {
        let asked = |name, args| operation(name, &args).unwrap();
        for none in [Value::Null, json!({})] {
            assert_eq!(asked("enter", none.clone()), Operation::Enter);
            assert_eq!(asked("copy_to_line_end", none), Operation::CopyToLineEnd);
        }
        let top = Move {
            to: To::ScreenTop,
            count: None,
            select: false,
        };
        assert_eq!(
            asked("move", json!({"to": "screen_top"})),
            Operation::Move(top)
        );
        let down = json!({"to": "down", "count": 5, "select": true});
        let down = asked("move", down);
        assert_eq!(
            down,
            Operation::Move(Move {
                to: To::Down,
                count: Some(5),
                select: true
            })
        );
        let line = asked("select", json!({"mode": "line"}));
        assert_eq!(line, Operation::Select { mode: Kind::Line });
        let find = Find {
            direction: Direction::Backward,
            till: false,
        };
        assert_eq!(
            asked("find", json!({"direction": "backward"})),
            Operation::Find(find)
        );
    }

    #[test]
    fn what_isn_t_one_is_refused() {
        for (name, args) in [
            ("move", Value::Null),
            ("move", json!({"to": "moon"})),
            ("fly", Value::Null),
        ] {
            let refused = operation(name, &args).unwrap_err().to_string();
            assert!(refused.contains(name), "{refused}");
        }
    }
}
