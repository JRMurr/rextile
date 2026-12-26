//! The files of a drag. What the drag tells of them is known at once; anything more needs the
//! copies. A file that takes a while is read as it arrives.

use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Directory,
}

/// How long the copies may take before files are read as they arrive. Only a whole file has its
/// mode and time, which apps look at first.
const SOON: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1000 });
/// `rex cp` doesn't tell what has arrived.
const POLL: Duration = Duration::from_millis(10);

/// A dragged file or folder.
#[derive(Clone, Debug, Deserialize)]
pub struct Item {
    pub kind: Kind,
    /// On its own machine.
    pub path: String,
    /// Rex leaves out a folder's.
    #[serde(default)]
    pub size: u64,
}

/// What is known of a file.
pub enum Known {
    /// Before it is copied.
    Dragged(Kind, u64),
    Copied(Metadata),
}

/// An open file.
pub enum Opened {
    Whole(File),
    /// Of so many bytes, as the drag told.
    Arriving(PathBuf, u64),
}

pub struct Tree {
    items: Vec<(OsString, Item)>,
    copies: PathBuf,
    copy: Box<dyn Fn() -> Result<()> + Send + Sync>,
    /// When the first file was opened.
    begun: OnceLock<Instant>,
    copied: OnceLock<bool>,
    used: Mutex<Use>,
}

struct Use {
    last: Instant,
    /// How many are reading, or waiting for the copies.
    busy: usize,
}

/// Keeps the tree from being idle.
pub struct Busy(Arc<Tree>);

impl Drop for Busy {
    fn drop(&mut self) {
        let mut used = self.0.used.lock().unwrap();
        used.busy -= 1;
        used.last = Instant::now();
    }
}

impl Tree {
    /// Items that `copy` puts in `copies`.
    pub fn new(
        items: Vec<Item>,
        copies: PathBuf,
        copy: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let named = items.into_iter().filter_map(|item| {
            let name = Path::new(&item.path).file_name()?.to_owned();
            Some((name, item))
        });
        let items: Vec<_> = named.collect();
        ensure!(!items.is_empty(), "nothing to show");

        let used = Use {
            last: Instant::now(),
            busy: 0,
        };
        Ok(Arc::new(Self {
            items,
            copies,
            copy: Box::new(copy),
            begun: OnceLock::new(),
            copied: OnceLock::new(),
            used: Mutex::new(used),
        }))
    }

    pub fn busy(self: &Arc<Self>) -> Busy {
        self.used.lock().unwrap().busy += 1;
        Busy(self.clone())
    }

    /// For how long nothing has used the files.
    pub fn idle(&self) -> Duration {
        let used = self.used.lock().unwrap();
        match used.busy {
            0 => used.last.elapsed(),
            _ => Duration::ZERO,
        }
    }

    /// Whether [`Tree::copied`] would have to wait.
    pub fn is_pending(&self) -> bool {
        self.copied.get().is_none()
    }

    /// Whether the copies are here, once that is known. Only the first call copies.
    fn copied(&self) -> bool {
        *self.copied.get_or_init(|| (self.copy)().is_ok())
    }

    /// The names at the top.
    pub fn names(&self) -> Vec<OsString> {
        self.items.iter().map(|(name, _)| name.clone()).collect()
    }

    /// What is at `path`, from the top. Waits for the copies if it is in a dragged folder.
    pub fn look(&self, path: &Path) -> Option<Known> {
        if let Some((_, item)) = self.items.iter().find(|(name, _)| path == Path::new(name)) {
            let copied = self.copied.get() == Some(&true);
            let copied = copied.then(|| fs::symlink_metadata(self.copies.join(path)));
            return match copied {
                Some(Ok(metadata)) => Some(Known::Copied(metadata)),
                _ => Some(Known::Dragged(item.kind, item.size)),
            };
        }

        let metadata = fs::symlink_metadata(self.copy_of(path)?).ok()?;
        Some(Known::Copied(metadata))
    }

    /// Waits for the copies, or for the start of a file that takes longer.
    pub fn open(self: &Arc<Self>, path: &Path) -> Option<Opened> {
        if let Some(size) = self.size(path) {
            let begun = self.begin();
            while self.is_pending() {
                if begun.elapsed() > SOON && self.arriving(path).is_some() {
                    return Some(Opened::Arriving(path.into(), size));
                }
                sleep(POLL);
            }
        }
        File::open(self.copy_of(path)?).ok().map(Opened::Whole)
    }

    /// Fills `data`, up to the file's end. Waits for that part of the file.
    pub fn read(&self, file: &Opened, data: &mut [u8], offset: u64) -> io::Result<usize> {
        let (path, size) = match file {
            Opened::Whole(file) => return read_full(file, data, offset),
            Opened::Arriving(path, size) => (path, *size),
        };
        let end = size.min(offset + data.len() as u64);
        loop {
            // Before the read, which then has all there will be.
            let copied = self.copied.get();
            let file = self.arriving(path).ok_or(io::ErrorKind::NotFound.into());
            let read = file.and_then(|file| read_full(&File::open(file)?, data, offset));
            match (copied, read) {
                (Some(true), read) => return read,
                (_, Ok(read)) if offset + read as u64 >= end => return Ok(read),
                (Some(false), _) => return Err(io::Error::other("not copied")),
                (None, _) => sleep(POLL),
            }
        }
    }

    /// Where a file is as it arrives. `rex cp` has it in a hidden folder until it is whole.
    fn arriving(&self, name: &Path) -> Option<PathBuf> {
        let whole = self.copies.join(name);
        if is_file(&whole) {
            return Some(whole);
        }
        let entries = fs::read_dir(&self.copies).ok()?.flatten();
        let hidden = entries.filter(|entry| entry.file_name().as_bytes().starts_with(b"."));
        let mut parts = hidden.map(|entry| entry.path().join(name));
        parts.find(|part| is_file(part))
    }

    /// Of a dragged file; `None` for anything else, and where the drag may not know it.
    fn size(&self, path: &Path) -> Option<u64> {
        let mut items = self.items.iter();
        let (_, item) = items.find(|(name, _)| path == Path::new(name))?;
        (item.kind == Kind::File && item.size > 0).then_some(item.size)
    }

    /// Copy without waiting for it. Gives when that began.
    fn begin(self: &Arc<Self>) -> Instant {
        *self.begun.get_or_init(|| {
            let tree = self.clone();
            spawn(move || tree.copied());
            Instant::now()
        })
    }

    pub fn link(&self, path: &Path) -> Option<PathBuf> {
        fs::read_link(self.copy_of(path)?).ok()
    }

    /// The names in a dragged folder.
    pub fn list(&self, path: &Path) -> Option<Vec<OsString>> {
        let entries = fs::read_dir(self.copy_of(path)?).ok()?;
        let mut names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
        // The kernel may ask for them in parts.
        names.sort();
        Some(names)
    }

    /// Waits for the copy. `None` if there is none.
    fn copy_of(&self, path: &Path) -> Option<PathBuf> {
        let top = path.iter().next()?;
        let dragged = self.items.iter().any(|(name, _)| name == top);
        (dragged && self.copied()).then(|| self.copies.join(path))
    }
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// Fills `data`, up to the file's end.
fn read_full(file: &File, data: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut filled = 0;
    while filled < data.len() {
        match file.read_at(&mut data[filled..], offset + filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use anyhow::bail;
    use hegel::generators::{booleans, integers, vecs};
    use rex_fake::scratch;

    use super::*;

    const DISK_SIZE: u64 = 48 << 30;

    fn items() -> Vec<Item> {
        let items = r#"[{"kind": "file", "name": "disk.img", "path": "/srv/disk.img", "size": 51539607552},
            {"kind": "directory", "name": "photos", "path": "/srv/photos"}]"#;
        serde_json::from_str(items).unwrap()
    }

    /// A tree, and how often it was copied.
    fn tree(name: &str) -> (Arc<Tree>, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let (counted, copies) = (count.clone(), scratch(name));
        let tree = Tree::new(items(), copies.clone(), move || {
            counted.fetch_add(1, Ordering::Relaxed);
            fs::write(copies.join("disk.img"), "disk")?;
            fs::create_dir(copies.join("photos"))?;
            fs::write(copies.join("photos/beach.jpg"), "sea")?;
            Ok(())
        });
        (tree.unwrap(), count)
    }

    #[test]
    fn what_a_drag_tells_needs_no_copy() {
        let (tree, copied) = tree("mount-look");
        assert_eq!(tree.names(), ["disk.img", "photos"]);
        let disk = tree.look(Path::new("disk.img"));
        assert!(matches!(disk, Some(Known::Dragged(Kind::File, DISK_SIZE))));
        let photos = tree.look(Path::new("photos"));
        assert!(matches!(photos, Some(Known::Dragged(Kind::Directory, 0))));
        // As file managers look for in each folder.
        assert!(tree.look(Path::new(".hidden")).is_none());
        assert_eq!(copied.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_first_read_copies_once() {
        let (tree, copied) = tree("mount-read");
        let readers = [(); 4].map(|()| {
            let tree = tree.clone();
            std::thread::spawn(move || {
                let disk = tree.open(Path::new("disk.img")).unwrap();
                let mut data = [0; 8];
                let read = tree.read(&disk, &mut data, 0).unwrap();
                String::from_utf8(data[..read].into()).unwrap()
            })
        });
        for reader in readers {
            assert_eq!(reader.join().unwrap(), "disk");
        }
        assert_eq!(tree.list(Path::new("photos")).unwrap(), ["beach.jpg"]);
        assert_eq!(copied.load(Ordering::Relaxed), 1);

        // As it was when copied, which may be later than the drag.
        let Some(Known::Copied(disk)) = tree.look(Path::new("disk.img")) else {
            panic!("not copied");
        };
        assert_eq!(disk.len(), 4);
    }

    #[test]
    fn a_failed_copy_can_be_seen_but_not_read() {
        let tree = Tree::new(items(), scratch("mount-fail"), || bail!("no room")).unwrap();
        assert!(tree.open(Path::new("disk.img")).is_none());
        assert!(tree.list(Path::new("photos")).is_none());
        assert!(tree.look(Path::new("disk.img")).is_some());
    }

    /// What `rex cp` does with a file.
    enum Sent {
        Part(Vec<u8>),
        End,
        Break,
    }

    /// A tree with one file, `movie.mkv`, which arrives as it is sent.
    fn arriving(name: &str, size: usize) -> (Arc<Tree>, mpsc::Sender<Sent>) {
        let (send, parts) = mpsc::channel::<Sent>();
        let parts = Mutex::new(parts);
        let copies = scratch(name);
        let items = format!(r#"[{{"kind": "file", "path": "/srv/movie.mkv", "size": {size}}}]"#);
        let items = serde_json::from_str(&items).unwrap();
        let tree = Tree::new(items, copies.clone(), move || {
            let hidden = copies.join(".rex-fs-A1");
            fs::create_dir(&hidden)?;
            let mut file = File::create(hidden.join("movie.mkv"))?;
            loop {
                match parts.lock().unwrap().recv()? {
                    Sent::Part(part) => file.write_all(&part)?,
                    Sent::End => break,
                    Sent::Break => bail!("broke off"),
                }
            }
            fs::rename(hidden.join("movie.mkv"), copies.join("movie.mkv"))?;
            Ok(fs::remove_dir(hidden)?)
        });
        (tree.unwrap(), send)
    }

    #[test]
    fn a_slow_file_is_read_as_it_arrives() {
        let (tree, send) = arriving("mount-slow", 8);
        send.send(Sent::Part(b"open".into())).unwrap();
        let movie = tree.open(Path::new("movie.mkv")).unwrap();
        let mut data = [0; 4];
        assert_eq!(tree.read(&movie, &mut data, 0).unwrap(), 4);
        assert_eq!(&data, b"open");
        assert!(tree.is_pending());

        let later = {
            let tree = tree.clone();
            spawn(move || {
                // Past the end, as the kernel asks.
                let mut data = [0; 16];
                let read = tree.read(&movie, &mut data, 4).unwrap();
                data[..read].to_vec()
            })
        };
        send.send(Sent::Part(b"ing".into())).unwrap();
        send.send(Sent::Part(b"!".into())).unwrap();
        assert_eq!(later.join().unwrap(), b"ing!");
    }

    #[test]
    fn a_file_that_breaks_off_fails_and_doesnt_just_end() {
        let (tree, send) = arriving("mount-broken", 8);
        send.send(Sent::Part(b"open".into())).unwrap();
        let movie = tree.open(Path::new("movie.mkv")).unwrap();
        send.send(Sent::Break).unwrap();
        let mut data = [0; 8];
        assert!(tree.read(&movie, &mut data, 0).is_err());
        assert!(tree.open(Path::new("movie.mkv")).is_none());
    }

    /// Whatever the parts it comes in and is read in, and though it changed since the drag.
    #[hegel::test(test_cases = 40)]
    fn a_file_reads_as_it_was_sent(tc: hegel::TestCase) {
        let parts: Vec<Vec<u8>> = tc.draw(vecs(vecs(integers::<u8>()).max_size(50)).max_size(6));
        let whole = parts.concat();
        let told = match tc.draw(booleans()) {
            true => whole.len(),
            false => tc.draw(integers::<usize>().min_value(1).max_value(400)),
        };
        let step = tc.draw(integers::<usize>().min_value(1).max_value(90));

        let (tree, send) = arriving("mount-parts", told);
        let sender = spawn(move || {
            for part in parts {
                send.send(Sent::Part(part)).unwrap();
                sleep(SOON / 4);
            }
            send.send(Sent::End).unwrap();
        });
        let movie = tree.open(Path::new("movie.mkv")).unwrap();
        let mut read: Vec<u8> = Vec::new();
        // The kernel reads no further than the size it was told.
        while read.len() < told {
            let mut data = vec![0; step.min(told - read.len())];
            let got = tree.read(&movie, &mut data, read.len() as u64).unwrap();
            if got == 0 {
                break;
            }
            read.extend(&data[..got]);
        }
        assert_eq!(read, whole[..told.min(whole.len())]);
        sender.join().unwrap();
        // The next case has the same folder.
        assert!(tree.copied());
    }

    #[test]
    fn a_tree_in_use_isnt_idle() {
        let (tree, _) = tree("mount-idle");
        let busy = tree.busy();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(tree.idle(), Duration::ZERO);
        drop(busy);
        std::thread::sleep(Duration::from_millis(5));
        assert!(tree.idle() >= Duration::from_millis(5));
    }
}
