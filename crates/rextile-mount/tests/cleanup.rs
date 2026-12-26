//! Runs `rextile-mount` with a stand-in for `rex`, and sees that it leaves nothing behind. Needs
//! FUSE: `cargo nextest run -p rextile-mount --run-ignored only`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

use hegel::generators::{sampled_from, vecs};
use rex_fake::{PATIENCE, scratch};
use rustix::process::{Pid, Signal, kill_process};

const IDLE: Duration = Duration::from_millis(80);
const ITEMS: &str = r#"[{"kind": "file", "path": "/srv/disk.img", "size": SIZE},
    {"kind": "directory", "path": "/srv/photos"}]"#;

const HALF: usize = 1 << 20;

/// What becomes of `rex cp`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Copying {
    Works,
    Fails,
    Hangs,
    /// Halfway through the disk, until the test has it go on.
    Pauses,
}

/// What another app does with the files.
#[derive(Clone, Copy, Debug)]
enum Step {
    Look,
    LookForMissing,
    Read,
    List,
    /// Opens a file, and keeps it open.
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The files are dropped, or the pane is gone.
    Released,
    Terminated,
    Interrupted,
    HungUp,
    Killed,
}

struct Rig {
    home: PathBuf,
    mount: Child,
    shown: PathBuf,
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(5));
    }
}

fn start(home: &Path, copying: Copying) -> Rig {
    let copy = match copying {
        Copying::Works => {
            r#"for to; do :; done
            echo disk > "$to/disk.img"; mkdir "$to/photos"; echo sea > "$to/photos/beach.jpg""#
        }
        Copying::Fails => "echo 'no room' >&2; exit 1",
        Copying::Hangs => "exec sleep 60",
        Copying::Pauses => {
            r#"for to; do :; done
            half() { head -c 1048576 /dev/zero | tr '\0' "$1" >> "$parts/disk.img"; }
            parts="$to/.rex-fs-A1"; mkdir "$parts"
            half a; until [ -e "$(dirname "$0")/go" ]; do sleep 0.01; done; half b
            mv "$parts/disk.img" "$to"; rmdir "$parts""#
        }
    };
    let size = if copying == Copying::Pauses {
        2 * HALF
    } else {
        4
    };
    let items = ITEMS.replace("SIZE", &size.to_string());
    let rex = home.join("rex");
    let script = format!(
        "#!/bin/sh\necho $$ >> '{}/copies'\n{copy}\n",
        home.display()
    );
    fs::write(&rex, script).unwrap();
    fs::set_permissions(&rex, PermissionsExt::from_mode(0o755)).unwrap();

    let path = format!("{}:{}", home.display(), std::env::var("PATH").unwrap());
    let mut mount = Command::new(env!("CARGO_BIN_EXE_rextile-mount"))
        .args([
            "--endpoint",
            "unix:///nowhere",
            &items,
            "--progress",
            "--idle-ms",
        ])
        .arg(IDLE.as_millis().to_string())
        .env("PATH", path)
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut shown = String::new();
    // Left open: it may tell more.
    let output = mount.stdout.as_mut().unwrap();
    BufReader::with_capacity(1, output)
        .read_line(&mut shown)
        .unwrap();
    let shown = PathBuf::from(shown.trim_end());
    assert!(shown.starts_with(home), "{shown:?}");
    Rig {
        home: home.into(),
        mount,
        shown,
    }
}

impl Rig {
    /// Does a step as another app would, which may have to wait. Gives a file it holds.
    fn step(&self, step: Step) -> JoinHandle<Option<File>> {
        let shown = self.shown.clone();
        spawn(move || {
            match step {
                Step::Look => drop(fs::metadata(shown.join("disk.img"))),
                Step::LookForMissing => drop(fs::metadata(shown.join(".hidden"))),
                Step::Read => drop(fs::read(shown.join("photos/beach.jpg"))),
                Step::List => drop(fs::read_dir(shown.join("photos")).map(Iterator::count)),
                Step::Hold => {
                    let mut file = File::open(shown.join("disk.img")).ok()?;
                    let _ = file.read(&mut [0]);
                    return Some(file);
                }
            }
            None
        })
    }

    fn runs(&mut self) -> bool {
        self.mount.try_wait().unwrap().is_none()
    }

    fn signal(&self, signal: Signal) {
        let id = Pid::from_raw(self.mount.id() as i32).unwrap();
        kill_process(id, signal).unwrap();
    }

    fn is_mounted(&self) -> bool {
        let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
        mounts.contains(self.shown.to_str().unwrap())
    }

    /// The folders of all mounts, and their copies.
    fn left(&self) -> usize {
        let folders = ["run/rextile", "cache/rextile"].map(|folder| self.home.join(folder));
        let entries = folders
            .iter()
            .filter_map(|folder| fs::read_dir(folder).ok());
        entries.map(Iterator::count).sum()
    }

    fn is_copying(&self) -> bool {
        let copies = fs::read_to_string(self.home.join("copies")).unwrap_or_default();
        copies
            .lines()
            .any(|id| Path::new("/proc").join(id).exists())
    }

    fn wait(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        while self.runs() {
            assert!(Instant::now() < deadline, "still runs");
            sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Rig {
    /// For when a test fails.
    fn drop(&mut self) {
        let _ = self.mount.kill();
        let _ = self.mount.wait();
    }
}

/// A folder per case.
fn home(name: &str) -> PathBuf {
    static CASES: AtomicUsize = AtomicUsize::new(0);
    scratch(&format!("{name}-{}", CASES.fetch_add(1, Ordering::Relaxed)))
}

/// Whatever apps do with the files, whether or not they arrive, and however it ends.
#[hegel::test(test_cases = 100)]
#[ignore = "mounts with FUSE"]
fn nothing_is_left_behind(tc: hegel::TestCase) {
    let copying = tc.draw(sampled_from(vec![
        Copying::Works,
        Copying::Fails,
        Copying::Hangs,
    ]));
    let all = [
        Step::Look,
        Step::LookForMissing,
        Step::Read,
        Step::List,
        Step::Hold,
    ];
    let steps = tc.draw(vecs(sampled_from(all.to_vec())).max_size(5));
    let ends = [
        End::Released,
        End::Terminated,
        End::Interrupted,
        End::HungUp,
        End::Killed,
    ];
    let end = tc.draw(sampled_from(ends.to_vec()));
    let pause = tc.draw(sampled_from(vec![0, 1, 30]));

    let home = home("mount-clean");
    let mut rig = start(&home, copying);
    assert!(rig.is_mounted());
    let apps: Vec<_> = steps.iter().map(|&step| rig.step(step)).collect();
    sleep(Duration::from_millis(pause));

    match end {
        End::Released => drop(rig.mount.stdin.take()),
        End::Terminated => rig.signal(Signal::TERM),
        End::Interrupted => rig.signal(Signal::INT),
        End::HungUp => rig.signal(Signal::HUP),
        End::Killed => rig.signal(Signal::KILL),
    }
    let waits = steps
        .iter()
        .any(|step| !matches!(step, Step::Look | Step::LookForMissing));
    if end == End::Released && copying == Copying::Hangs && waits {
        // As long as the copy may still come.
        sleep(IDLE * 2);
        assert!(rig.runs());
        rig.signal(Signal::TERM);
    }

    // None waits forever.
    let held: Vec<_> = apps
        .into_iter()
        .filter_map(|app| app.join().unwrap())
        .collect();
    if end == End::Released && !held.is_empty() {
        sleep(IDLE * 2);
        assert!(rig.runs(), "ended with a file open");
    }
    // A signal ends it even so.
    if end == End::Released {
        drop(held);
    }
    rig.wait();
    eventually("still mounted", || !rig.is_mounted());

    if end == End::Killed {
        // The next one cleans up after it.
        let mut next = start(&home, copying);
        next.signal(Signal::TERM);
        next.wait();
    } else {
        eventually("still copying", || !rig.is_copying());
    }
    assert_eq!(rig.left(), 0);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
#[ignore = "mounts with FUSE"]
fn a_drag_may_take_its_time() {
    let mut rig = start(&home("mount-held"), Copying::Works);
    sleep(IDLE * 5);
    assert!(rig.runs());
    assert_eq!(fs::read(rig.shown.join("disk.img")).unwrap(), b"disk\n");
    drop(rig.mount.stdin.take());
    rig.wait();
}

/// Such as at logout, which would wait for it.
#[test]
#[ignore = "mounts with FUSE"]
fn a_signal_ends_it_at_once_with_a_file_open() {
    const PROMPTLY: Duration = Duration::from_secs(2);

    let mut rig = start(&home("mount-prompt"), Copying::Works);
    let held = rig.step(Step::Hold).join().unwrap();
    assert!(held.is_some());

    let told = Instant::now();
    rig.signal(Signal::TERM);
    rig.wait();
    assert!(told.elapsed() < PROMPTLY, "{:?}", told.elapsed());
}

/// The app's own progress bar moves, then.
#[test]
#[ignore = "mounts with FUSE"]
fn a_big_file_is_read_while_it_is_copied() {
    let home = home("mount-big");
    let mut rig = start(&home, Copying::Pauses);
    let mut disk = File::open(rig.shown.join("disk.img")).unwrap();
    let mut half = vec![0; HALF];
    disk.read_exact(&mut half).unwrap();
    assert!(rig.is_copying());
    let mut told = BufReader::new(rig.mount.stdout.take().unwrap()).lines();
    let mut tells = |line: String| told.any(|told| told.unwrap() == line);
    assert!(tells(format!(r#"{{"copying":{HALF}}}"#)));

    fs::write(home.join("go"), "").unwrap();
    let mut rest = Vec::new();
    disk.read_to_end(&mut rest).unwrap();
    assert_eq!((half, rest), (vec![b'a'; HALF], vec![b'b'; HALF]));
    assert!(tells(r#""over""#.into()));
    drop((disk, rig.mount.stdin.take()));
    rig.wait();
}

/// One that runs isn't what another cleans up.
#[test]
#[ignore = "mounts with FUSE"]
fn mounts_leave_each_other_alone() {
    let home = home("mount-two");
    let mut first = start(&home, Copying::Works);
    assert_eq!(fs::read(first.shown.join("disk.img")).unwrap(), b"disk\n");
    let mut second = start(&home, Copying::Works);
    second.signal(Signal::TERM);
    second.wait();
    assert!(first.runs());
    assert_eq!(
        fs::read(first.shown.join("photos/beach.jpg")).unwrap(),
        b"sea\n"
    );
}
