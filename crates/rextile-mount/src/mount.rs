//! Shows a [`Tree`] through FUSE.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use fuser::{
    BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
    Generation, INodeNo, LockOwner, MountOption, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory,
    ReplyEmpty, ReplyEntry, ReplyOpen, Request, Session, SessionUnmounter,
};

use crate::tree::{self, Busy, Kind, Known, Tree};

/// Sizes change once the copies are here.
const UNCACHED: Duration = Duration::ZERO;
const BLOCK: u32 = 512;
const PREFERRED_READ: u32 = 128 << 10;
const FOLDER_MODE: u16 = 0o755;
const FILE_MODE: u16 = 0o644;

/// Mounted until dropped, which waits for apps to close their files.
pub struct Mounted {
    session: BackgroundSession,
    unmounter: SessionUnmounter,
}

impl Mounted {
    /// Unmount without waiting. Files still open work until this process ends.
    pub fn end(mut self) -> io::Result<()> {
        let unmounted = self.unmounter.unmount();
        std::mem::forget(self.session);
        unmounted
    }
}

pub fn spawn(tree: Arc<Tree>, at: &Path) -> io::Result<Mounted> {
    let owner = std::fs::metadata(at)?;
    let shown = Shown {
        tree,
        nodes: Arc::new(Mutex::new(Nodes(vec![PathBuf::new()]))),
        opened: Arc::default(),
        owner: (owner.uid(), owner.gid()),
    };
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
        // Also when this is killed.
        MountOption::AutoUnmount,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::FSName("rextile".into()),
    ];
    let mut session = Session::new(shown, at, &config)?;
    Ok(Mounted {
        unmounter: session.unmount_callable(),
        session: session.spawn()?,
    })
}

/// Paths from the top, by their inode numbers from 1.
struct Nodes(Vec<PathBuf>);

impl Nodes {
    fn path(&self, node: INodeNo) -> PathBuf {
        self.0[node.0 as usize - 1].clone()
    }

    fn number(&mut self, path: &Path) -> INodeNo {
        let known = self.0.iter().position(|known| known == path);
        let index = known.unwrap_or_else(|| {
            self.0.push(path.into());
            self.0.len() - 1
        });
        INodeNo(index as u64 + 1)
    }
}

#[derive(Default)]
struct Opened {
    last: u64,
    files: HashMap<u64, (Arc<tree::Opened>, Busy)>,
}

#[derive(Clone)]
struct Shown {
    tree: Arc<Tree>,
    nodes: Arc<Mutex<Nodes>>,
    opened: Arc<Mutex<Opened>>,
    owner: (u32, u32),
}

impl Shown {
    fn path(&self, node: INodeNo) -> PathBuf {
        self.nodes.lock().unwrap().path(node)
    }

    /// Do what may wait for the copies, without holding up the rest.
    fn wait(&self, work: impl FnOnce(&Self) + Send + 'static) {
        let shown = self.clone();
        let busy = self.tree.busy();
        if !self.tree.is_pending() {
            return work(&shown);
        }
        std::thread::spawn(move || {
            work(&shown);
            drop(busy);
        });
    }

    fn attr(&self, path: &Path) -> Option<FileAttr> {
        let known = match path.as_os_str().is_empty() {
            true => Known::Dragged(Kind::Directory, 0),
            false => self.tree.look(path)?,
        };
        let ino = self.nodes.lock().unwrap().number(path);
        let now = SystemTime::now();
        let (kind, perm, size, mtime) = match known {
            Known::Dragged(Kind::Directory, _) => (FileType::Directory, FOLDER_MODE, 0, now),
            Known::Dragged(Kind::File, size) => (FileType::RegularFile, FILE_MODE, size, now),
            Known::Copied(metadata) => (
                FileType::from_std(metadata.file_type())?,
                (metadata.mode() & 0o777) as u16,
                metadata.len(),
                metadata.modified().unwrap_or(now),
            ),
        };
        Some(FileAttr {
            ino,
            size,
            blocks: size.div_ceil(BLOCK.into()),
            atime: mtime,
            mtime,
            ctime: mtime,
            crtime: mtime,
            kind,
            perm,
            nlink: 1,
            uid: self.owner.0,
            gid: self.owner.1,
            rdev: 0,
            blksize: PREFERRED_READ,
            flags: 0,
        })
    }

    fn list(&self, folder: &Path, offset: u64, mut reply: ReplyDirectory) {
        let top = folder.as_os_str().is_empty();
        let names = match top {
            true => Some(self.tree.names()),
            false => self.tree.list(folder),
        };
        let Some(names) = names else {
            return reply.error(Errno::EIO);
        };
        for (index, name) in names.iter().enumerate().skip(offset as usize) {
            let Some(attr) = self.attr(&folder.join(name)) else {
                continue;
            };
            if reply.add(attr.ino, index as u64 + 1, attr.kind, name) {
                break;
            }
        }
        reply.ok();
    }
}

impl Filesystem for Shown {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let parent = self.path(parent);
        let path = parent.join(name);
        let look = move |shown: &Self| match shown.attr(&path) {
            Some(attr) => reply.entry(&UNCACHED, &attr, Generation(0)),
            None => reply.error(Errno::ENOENT),
        };
        match parent.as_os_str().is_empty() {
            true => look(self),
            false => self.wait(look),
        }
    }

    fn getattr(&self, _: &Request, node: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        // The kernel knows of nothing in a folder before the copies are here.
        match self.attr(&self.path(node)) {
            Some(attr) => reply.attr(&UNCACHED, &attr),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readlink(&self, _: &Request, node: INodeNo, reply: ReplyData) {
        match self.tree.link(&self.path(node)) {
            Some(target) => reply.data(target.as_os_str().as_bytes()),
            None => reply.error(Errno::EIO),
        }
    }

    fn open(&self, _: &Request, node: INodeNo, _: OpenFlags, _: bool, reply: ReplyOpen) {
        let path = self.path(node);
        self.wait(move |shown| {
            let Some(file) = shown.tree.open(&path) else {
                return reply.error(Errno::EIO);
            };
            let mut opened = shown.opened.lock().unwrap();
            opened.last += 1;
            let handle = opened.last;
            let busy = shown.tree.busy();
            opened.files.insert(handle, (Arc::new(file), busy));
            reply.opened(FileHandle(handle), FopenFlags::empty());
        });
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let opened = self.opened.lock().unwrap();
        let Some(file) = opened.files.get(&handle.0).map(|(file, _)| file.clone()) else {
            return reply.error(Errno::EBADF);
        };
        drop(opened);

        self.wait(move |shown| {
            let mut data = vec![0; size as usize];
            // The kernel takes less than it asked for as the end.
            match shown.tree.read(&file, &mut data, offset) {
                Ok(read) => reply.data(&data[..read]),
                Err(err) => reply.error(err.into()),
            }
        });
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        let closed = self.opened.lock().unwrap().files.remove(&handle.0);
        drop(closed);
        reply.ok();
    }

    fn readdir(
        &self,
        _: &Request,
        node: INodeNo,
        _: FileHandle,
        offset: u64,
        reply: ReplyDirectory,
    ) {
        let folder = self.path(node);
        match folder.as_os_str().is_empty() {
            true => self.list(&folder, offset, reply),
            false => self.wait(move |shown| shown.list(&folder, offset, reply)),
        }
    }
}
