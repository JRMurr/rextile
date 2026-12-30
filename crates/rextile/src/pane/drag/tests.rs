use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hegel::generators::{binary, vecs};
use tokio::time::timeout;

use super::*;
use crate::testing::{Answer, PATIENCE, fake_rex, scratch};
use rex_client::control::Role;
use rextile_pane::drag::Place;
use serde_json::{Value, json};

const AT: Cell = Cell { x: 5, y: 2 };
const NOTES: &str = "/srv/new files/notes [1].txt";

/// What the fake Rex was asked: methods and their arguments.
type Calls = Arc<Mutex<Vec<(String, Value)>>>;

struct Rig {
    drags: Drags,
    outcomes: mpsc::UnboundedReceiver<Outcome>,
    control: Control,
    calls: Calls,
}

fn block() -> Block {
    Block {
        session: "session:a".into(),
        id: "block:1".into(),
    }
}

/// A file browser's pane, with `NOTES` under the pointer.
async fn rig(name: &str, place: Place) -> Rig {
    let browser = json!({
        "block_id": "block:1", "creator_name": "com.superlogical.fs",
        "drag": true, "drop": ["file", "directory"],
    });
    let mut rig = listed(name, browser).await;
    let part = rig.drags.part.as_mut().unwrap();
    assert_eq!(part.place, Place::Here);
    part.place = place;
    rig
}

/// The pane of a block that Rex lists as `listed`.
async fn listed(name: &str, listed: Value) -> Rig {
    let calls = Calls::default();
    let seen = calls.clone();
    let endpoint = fake_rex(&scratch(name), move |method, payload| {
        if method == "session.list_blocks" {
            return Answer::Ok(json!({"blocks": [listed]}));
        }
        let asked = payload["method"].as_str().unwrap_or(method).to_string();
        let args = payload["args"].clone();
        seen.lock().unwrap().push((asked.clone(), args.clone()));
        match asked.as_str() {
            "drag" => Answer::Ok(json!({"items": [{"kind": "file", "path": NOTES, "size": 6}]})),
            "pwd" => Answer::Ok(json!({"pwd": "file://studio/srv/new%20files"})),
            // Only this one exists.
            "download_begin" if args["paths"][0] != r"/srv/new files/notes \[1\].txt" => {
                Answer::Refuse("not_found")
            }
            "download_begin" => Answer::Ok(json!({"size": 6})),
            _ => Answer::Ok(json!({})),
        }
    });
    let server = Server::parse(&endpoint);
    let (control, _events) = Control::subscribe(&server, Role::Other).await.unwrap();
    let (mut drags, outcomes) = Drags::new(server);
    drags.look(&control, &block()).await.unwrap();
    Rig {
        drags,
        outcomes,
        control,
        calls,
    }
}

impl Rig {
    fn tell(&mut self, event: Event) -> String {
        let answer = self.drags.event(event, &self.control, &block());
        String::from_utf8(answer).unwrap()
    }

    async fn outcome(&mut self) -> Outcome {
        let outcome = timeout(PATIENCE, self.outcomes.recv()).await;
        outcome.expect("an outcome in time").unwrap()
    }

    fn drop_files(&mut self, list: &str) {
        let files = Files::At(1);
        assert_eq!(
            self.tell(Event::Dropped { at: AT, files }),
            "\x1b]72;t=r:x=1\x1b\\"
        );
        self.tell(Event::Data(list.into()));
        assert_eq!(self.tell(Event::Data(vec![])), "\x1b]72;t=r:o=1\x1b\\");
    }

    /// The arguments of the first drop that the block is told of.
    async fn taken(&self) -> Value {
        let told = async {
            loop {
                if let Some(args) = self.asked("drop").pop() {
                    return args;
                }
                tokio::task::yield_now().await;
            }
        };
        timeout(PATIENCE, told).await.expect("a drop")
    }

    fn asked(&self, method: &str) -> Vec<Value> {
        let calls = self.calls.lock().unwrap();
        let asked = calls.iter().filter(|(asked, _)| asked == method);
        asked.map(|(_, args)| args.clone()).collect()
    }
}

/// Makes `program` a script, and hides all others.
fn stand_in(name: &str, program: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::var("PATH").unwrap();
    let bin = scratch(name);
    std::fs::write(
        bin.join(program),
        format!("#!/bin/sh\nPATH='{path}'\n{script}\n"),
    )
    .unwrap();
    std::fs::set_permissions(bin.join(program), PermissionsExt::from_mode(0o755)).unwrap();
    // SAFETY: each test has a process of its own, and nothing else reads the environment yet.
    unsafe { std::env::set_var("PATH", &bin) };
}

#[tokio::test]
async fn a_file_of_this_machine_is_offered_as_it_is() {
    let mut rig = rig("drag-here", Place::Here).await;
    rig.tell(Event::Grabbed(AT));
    let offer = Outcome::Offer(Offer {
        files: vec![NOTES.into()],
        mount: None,
    });
    assert_eq!(rig.outcome().await, offer);
    assert_eq!(rig.asked("drag"), [json!({"at": {"x": 5, "y": 2}})]);
}

/// Stands in for `rextile-mount`: logs what it is asked, and when its drag ends or it is stopped.
fn mount_script(log: &Path) -> String {
    let log = log.display();
    format!(
        r#"printf '%s\n' "$@" > '{log}'; trap "echo stopped >> '{log}'; exit" TERM
        echo /run/user/1000/rextile/drag-1; echo "no room"
        read -r _; echo released >> '{log}'
        for wait in $(seq 200); do sleep 0.05; done"#
    )
}

async fn logs(log: &Path, wanted: &str) {
    let found = async {
        while !std::fs::read_to_string(log).is_ok_and(|text| text.contains(wanted)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, found).await.expect(wanted);
}

#[tokio::test]
async fn another_machines_file_is_offered_from_a_mount() {
    let mut rig = rig("drag-mount", Place::Elsewhere).await;
    let log = scratch("drag-mount-log").join("args");
    stand_in("drag-mount-bin", "rextile-mount", &mount_script(&log));
    rig.tell(Event::Grabbed(AT));
    // What goes wrong later, as when the copy fails, may come first here.
    let (first, second) = (rig.outcome().await, rig.outcome().await);
    let (offer, said) = match first {
        Outcome::Offer(_) => (first, second),
        Outcome::Say(_) => (second, first),
    };
    assert_eq!(said, Outcome::Say("no room".into()));
    let Outcome::Offer(offer) = offer else {
        panic!("not offered");
    };
    let shown = PathBuf::from("/run/user/1000/rextile/drag-1/notes [1].txt");
    assert_eq!(offer.files, [shown]);
    logs(&log, r#""path":"/srv/new files/notes [1].txt","size":6"#).await;

    rig.drags.outcome(Outcome::Offer(offer));
    rig.tell(Event::Ended(End::Cancelled));
    logs(&log, "stopped").await;
}

#[tokio::test]
async fn a_mount_outlives_its_drop() {
    let mut rig = rig("drag-drop", Place::Elsewhere).await;
    let log = scratch("drag-drop-log").join("args");
    let script = mount_script(&log).replace(r#"echo "no room""#, ":");
    stand_in("drag-drop-bin", "rextile-mount", &script);
    rig.tell(Event::Grabbed(AT));
    let offer = rig.outcome().await;
    assert!(matches!(offer, Outcome::Offer(_)));
    rig.drags.outcome(offer);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let held = std::fs::read_to_string(&log).unwrap();
    assert!(!held.contains("released"), "{held}");

    rig.tell(Event::Ended(End::Dropped));
    logs(&log, "released").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = std::fs::read_to_string(&log).unwrap();
    assert!(!log.contains("stopped"), "{log}");
}

#[tokio::test]
async fn without_the_mount_program_the_user_is_told() {
    let mut rig = rig("drag-none", Place::Elsewhere).await;
    stand_in("drag-none-bin", "none", "");
    rig.tell(Event::Grabbed(AT));
    let Outcome::Say(said) = rig.outcome().await else {
        panic!("offered");
    };
    assert!(said.contains("rextile-mount"), "{said}");
}

#[tokio::test]
async fn rex_takes_files_dropped_on_this_machine() {
    let mut rig = rig("drop-here", Place::Here).await;
    rig.drop_files("# from Thunar\r\nfile:///home/ada/new%20plan.txt\r\n");
    let items = json!([{"kind": "file", "name": "new plan.txt", "path": "/home/ada/new plan.txt"}]);
    assert_eq!(
        rig.taken().await,
        json!({"at": {"x": 5, "y": 2}, "items": items})
    );
}

#[tokio::test]
async fn a_block_can_take_files_and_have_none_to_drag() {
    let table =
        json!({"block_id": "block:1", "creator_name": "com.example.table", "drop": ["file"]});
    let mut rig = listed("drop-table", table).await;
    assert_eq!(rig.drags.setup(), drag::TAKE_DROPS);
    rig.tell(Event::Grabbed(AT));
    rig.drop_files("file:///home/ada/plan.txt\r\n");
    assert_eq!(rig.taken().await["items"][0]["path"], "/home/ada/plan.txt");
    assert!(rig.asked("drag").is_empty());
}

#[tokio::test]
async fn a_shell_takes_no_part_in_drags() {
    let shell = json!({
        "block_id": "block:1", "creator_name": "com.superlogical.terminal", "drop": ["file"],
    });
    let rig = listed("drop-shell", shell).await;
    assert!(rig.drags.setup().is_empty());
}

#[tokio::test]
async fn files_dropped_for_another_machine_replace_nothing() {
    let mut rig = rig("drop-copy", Place::Elsewhere).await;
    let log = scratch("drop-copy-log").join("args");
    stand_in(
        "drop-copy-bin",
        "rex",
        &format!(r#"printf '%s\n' "$@" > '{}'"#, log.display()),
    );
    rig.drop_files("file:///home/ada/plan.txt\r\n");
    assert_eq!(rig.outcome().await, Outcome::Say("plan.txt copied".into()));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(
        args.ends_with("/home/ada/plan.txt\n:/srv/new files/\n"),
        "{args}"
    );
    // The browser doesn't notice them by itself.
    assert_eq!(rig.asked("reload").len(), 1);

    std::fs::remove_file(&log).unwrap();
    rig.drop_files("file:///home/ada/notes%20[1].txt\r\n");
    let said = Outcome::Say("notes [1].txt is already there".into());
    assert_eq!(rig.outcome().await, said);
    assert!(!log.exists());
}

#[tokio::test]
async fn a_pane_refuses_its_own_drag_and_what_isnt_files() {
    let mut rig = rig("drop-own", Place::Here).await;
    let refused = "\x1b]72;t=m:o=0\x1b\\";
    let over = |files| Event::Over { files: Some(files) };
    assert_eq!(rig.tell(over(Files::None)), refused);
    assert_ne!(rig.tell(over(Files::At(1))), refused);
    // As before, when the terminal leaves the types out.
    assert_ne!(rig.tell(Event::Over { files: None }), refused);

    rig.drags.outcome(Outcome::Offer(Offer {
        files: vec![NOTES.into()],
        mount: None,
    }));
    assert_eq!(rig.tell(over(Files::At(1))), refused);
    rig.tell(Event::Ended(End::Dropped));
    assert_ne!(rig.tell(over(Files::At(1))), refused);
}

#[hegel::test]
fn a_file_list_names_its_files(tc: hegel::TestCase) {
    let names = tc.draw(vecs(binary().max_size(12)).max_size(4));
    let files = names.into_iter().map(|name| {
        let name = name.into_iter().filter(|&byte| byte != 0);
        PathBuf::from(OsString::from_vec(
            [b"/nowhere/".to_vec(), name.collect()].concat(),
        ))
    });
    let files: Vec<_> = files.collect();
    assert_eq!(dropped(file_list(&files).as_bytes()), files);
}
