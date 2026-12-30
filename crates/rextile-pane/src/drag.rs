//! Files dragged between a pane and other apps. Rex tells what is under the pointer and takes
//! what is dropped; the window starts and receives the drags.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use rex_client::{
    Server,
    control::{Block, Control, Refusal},
    cp, data,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::mount::{self, Mount};

/// A cell, counted from 0 at the top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub x: u16,
    pub y: u16,
}

pub(crate) const FILE: &str = "file";
const DIRECTORY: &str = "directory";
const FILE_SCHEME: &str = "file://";
const TERMINAL_CREATOR: &str = "com.superlogical.terminal";
const BROWSER_CREATOR: &str = "com.superlogical.fs";
/// Of a dropped file or folder sent to another machine: it is held in memory.
const LARGEST_DROP: usize = 100 << 20;

/// Files of this machine for other apps.
#[derive(Debug, PartialEq)]
pub struct Offer {
    pub files: Vec<PathBuf>,
    /// Shows files of another machine.
    pub mount: Option<Mount>,
}

/// What becomes of an offer later.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// How far the files' copying is, for the user.
    Copying(String),
    /// The copying ended, well or not.
    Copied,
    Trouble(String),
}

impl Offer {
    /// Nobody will read from it.
    pub fn withdraw(self) {
        if let Some(mount) = self.mount {
            mount.stop();
        }
    }
}

/// Whether a block's files are this machine's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Here,
    Elsewhere,
    /// On a host that only its server reaches.
    Beyond,
}

/// How a block takes part in drags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub place: Place,
    pub gives: Gives,
    pub takes: Takes,
}

/// What can be dragged out of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    Files,
    Nothing,
}

/// What a block does with files dropped on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// Rex's file browser copies them into the folder it shows.
    Copies,
    /// It does with them as it likes.
    Files,
    /// It knows nothing of drops. A program in it may take their paths, such as a shell.
    Paths,
}

/// A block with files to drag, or that takes some.
#[derive(Clone)]
pub struct Files {
    pub control: Control,
    pub block: Block,
    pub server: Server,
    pub place: Place,
    pub takes: Takes,
}

/// `block`'s part in drags; `None` if its session lacks it.
pub async fn part(server: &Server, control: &Control, block: &Block) -> Result<Option<Part>> {
    #[derive(Deserialize)]
    struct Blocks {
        blocks: Option<Vec<Listed>>,
    }
    #[derive(Deserialize)]
    struct Listed {
        block_id: String,
        #[serde(default)]
        creator_name: String,
        #[serde(default)]
        drag: bool,
        drop: Option<Vec<String>>,
        host: Option<String>,
    }
    let blocks: Blocks = control
        .call("session.list_blocks", json!({"session_id": block.session}))
        .await?;
    let mut blocks = blocks.blocks.unwrap_or_default().into_iter();
    let listed = blocks.find(|listed| listed.block_id == block.id);
    Ok(listed.map(|listed| Part {
        place: match listed.host {
            Some(_) => Place::Beyond,
            None if server.is_here() => Place::Here,
            None => Place::Elsewhere,
        },
        gives: match listed.drag {
            true => Gives::Files,
            false => Gives::Nothing,
        },
        takes: match (listed.creator_name.as_str(), listed.drop.as_deref()) {
            // A shell takes drops too, but then types the paths itself.
            (TERMINAL_CREATOR, _) => Takes::Paths,
            (BROWSER_CREATOR, _) if listed.drag => Takes::Copies,
            (_, None | Some([])) => Takes::Paths,
            _ => Takes::Files,
        },
    }))
}

impl Files {
    /// The files at `at`; `None` when there is nothing to drag. What becomes of them
    /// later is told to `news`.
    pub async fn grab(self, at: Cell, news: mpsc::UnboundedSender<News>) -> Result<Option<Offer>> {
        #[derive(Deserialize)]
        struct Dragged {
            items: Option<Vec<Item>>,
        }
        let args = json!({"at": {"x": at.x, "y": at.y}});
        let dragged: Dragged = self.control.terminal(&self.block, "drag", args).await?;
        let items = dragged.items.unwrap_or_default().into_iter();
        let items: Vec<Item> = items.filter(|item| item.path.is_some()).collect();
        if items.is_empty() {
            return Ok(None);
        }

        let offer = match self.place {
            Place::Here => {
                let paths = items.into_iter().filter_map(|item| item.path);
                Offer {
                    files: paths.map(PathBuf::from).collect(),
                    mount: None,
                }
            }
            Place::Beyond => bail!("can't drag from another host yet"),
            Place::Elsewhere => mount::show(&self.server, &items, news).await?,
        };
        Ok(Some(offer))
    }

    /// Give the block the files dropped at `at`, or pasted. What to tell the user, if anything.
    pub async fn put(self, at: Option<Cell>, files: &[PathBuf]) -> Result<Option<String>> {
        ensure!(!files.is_empty(), "only files can be dropped here");
        let Self {
            control,
            block,
            server,
            place,
            takes,
        } = &self;

        match (place, takes) {
            (Place::Here, _) | (_, Takes::Files) => self.give(at, files).await,
            (Place::Beyond, _) => bail!("can't copy to another host yet"),
            (Place::Elsewhere, _) => {
                let folder = folder(control, block).await?;
                for file in files {
                    let name = file.file_name().context("a file without a name")?;
                    let name = name.to_string_lossy();
                    ensure!(
                        is_free(control, block, format!("{folder}/{name}")).await?,
                        "{name} is already there"
                    );
                }
                let mut args: Vec<OsString> = files.iter().map(Into::into).collect();
                args.push(format!(":{folder}/").into());
                cp::run(server, &args).await?;
                // The browser doesn't notice them by itself. Before Rex 1.1.0-preview.3 it can't be told.
                let _ = control.terminal::<Value>(block, "reload", json!({})).await;
                let copied = names(files.iter().map(|file| file.to_string_lossy()));
                Ok(Some(format!("{copied} copied")))
            }
        }
    }

    /// Tell a block which files were dropped on it, and send those whose content it asks for: it
    /// may be on another machine, or not allowed to read them.
    async fn give(&self, at: Option<Cell>, files: &[PathBuf]) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Answer {
            send: Option<Vec<Wanted>>,
        }
        let items: Vec<_> = files.iter().map(|file| self.item(file)).collect();
        let at = at.map(|at| json!({"x": at.x, "y": at.y}));
        let args = json!({"at": at, "items": items});
        let answer: Option<Answer> = self.control.terminal(&self.block, "drop", args).await?;
        let wanted = answer.and_then(|answer| answer.send).unwrap_or_default();
        // It shows what it does with them in the pane.
        if wanted.is_empty() {
            return Ok(None);
        }

        for Wanted { item, data_ref } in wanted {
            let file = files.get(item).context("Rex wants a file not dropped")?;
            let name = file.display();
            let packed = pack(file.clone())
                .await
                .with_context(|| format!("can't read {name}"))?;
            data::deliver(&self.server, &self.control, &self.block, &data_ref, &packed)
                .await
                .with_context(|| format!("can't send {name}"))?;
        }
        let sent = names(files.iter().map(|file| file.to_string_lossy()));
        Ok(Some(format!("{sent} sent")))
    }

    /// A dropped file as the block is told of it.
    fn item(&self, file: &Path) -> Value {
        let mut item = item(file);
        if self.place == Place::Here {
            return item;
        }
        // Its machine has no such file, or another.
        item.as_object_mut().expect("an object").remove("path");
        if let Ok(about) = file.metadata()
            && about.is_file()
        {
            item["size"] = json!(about.len());
        }
        item
    }
}

/// A dropped item whose content a block wants.
#[derive(Deserialize)]
struct Wanted {
    /// Which of those it was told of.
    item: usize,
    #[serde(rename = "ref")]
    data_ref: String,
}

/// A tar of a file or folder, as Rex takes what is dropped.
async fn pack(file: PathBuf) -> Result<Vec<u8>> {
    let pack = move || {
        let name = file.file_name().context("a file without a name")?;
        // Links in a folder stay links, but not the one that was dropped.
        let source = file.canonicalize()?;
        let mut tar = tar::Builder::new(Limited(Vec::new()));
        tar.follow_symlinks(false);
        match source.is_dir() {
            true => tar.append_dir_all(name, &source)?,
            false => tar.append_path_with_name(&source, name)?,
        }
        Ok(tar.into_inner()?.0)
    };
    tokio::task::spawn_blocking(pack).await?
}

/// Holds up to [`LARGEST_DROP`] bytes.
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > LARGEST_DROP {
            let limit = format!("it has more than {} MiB", LARGEST_DROP >> 20);
            return Err(io::Error::other(limit));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What Rex tells of a file under the pointer.
#[derive(Deserialize, Serialize)]
pub(crate) struct Item {
    pub(crate) kind: String,
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) size: u64,
}

fn item(file: &Path) -> Value {
    json!({
        "kind": if file.is_dir() { DIRECTORY } else { FILE },
        "name": file.file_name().map(OsStr::to_string_lossy),
        "path": file.to_string_lossy(),
    })
}

/// The folder a file browser shows.
async fn folder(control: &Control, block: &Block) -> Result<String> {
    let answer: Value = control.terminal(block, "pwd", json!({})).await?;
    let url = answer["pwd"].as_str().context("the pane has no folder")?;
    let path = path(url).context("the pane's folder has no path")?;
    let path = path.to_str().context("the pane's folder isn't UTF-8")?;
    Ok(path.trim_end_matches('/').into())
}

/// Whether nothing has this path yet: `rex cp` would replace it.
async fn is_free(control: &Control, block: &Block, path: String) -> Result<bool> {
    // Prepares a download, which Rex gives up when nobody comes for it. It refuses paths that
    // don't exist.
    let args = json!({
        "ref": format!("download:{}", Uuid::new_v4()),
        "paths": [cp::literal(&path)],
        "recursive": true,
    });
    match control
        .terminal::<Value>(block, "download_begin", args)
        .await
    {
        Ok(_) => Ok(false),
        Err(err) if err.is::<Refusal>() => Ok(true),
        Err(err) => Err(err),
    }
}

/// The names at the end of some paths.
fn names(paths: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let names = paths.into_iter().map(|path| {
        let path = path.as_ref();
        path.rsplit('/').next().unwrap_or(path).to_string()
    });
    names.collect::<Vec<_>>().join(", ")
}

/// The path of a `file://` URL, whatever host it names.
pub fn path(url: &str) -> Option<PathBuf> {
    let rest = url.trim().strip_prefix(FILE_SCHEME)?;
    let path = &rest[rest.find('/')?..];
    let path: Vec<u8> = percent_decode_str(path).collect();
    Some(OsString::from_vec(path).into())
}
