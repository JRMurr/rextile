//! Files dragged between a pane and other apps. Rex tells what is under the pointer and takes
//! what is dropped; the local terminal starts and receives the drags.

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use anyhow::Result;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};
use rex_client::{
    Server,
    control::{Block, Control},
};
use rextile_pane::drag::{self as files, FILE_SCHEME, Gives, News, Offer, Part, Takes, path};
use rextile_vt::drag::{self, Cell, End, Event, Files, Verdict};
use tokio::sync::mpsc;

/// What a path keeps as it is in a URL.
const IN_PATHS: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// What came of asking Rex, or of a copy.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Offer(Offer),
    /// Something to tell the user.
    Say(String),
}

pub struct Drags {
    server: Server,
    outcomes: mpsc::UnboundedSender<Outcome>,
    /// `None` for a block that neither has files to drag nor takes any.
    part: Option<Part>,
    /// The drag that began in this pane.
    own: Option<Offer>,
    /// What another app's drag has.
    over: Files,
    /// Where a drop landed, and as much of its file list as arrived.
    drop: Option<(Cell, Vec<u8>)>,
}

impl Drags {
    pub fn new(server: Server) -> (Self, mpsc::UnboundedReceiver<Outcome>) {
        let (outcomes, received) = mpsc::unbounded_channel();
        let drags = Self {
            server,
            outcomes,
            part: None,
            own: None,
            over: Files::None,
            drop: None,
        };
        (drags, received)
    }

    /// Learn whether the block has files to drag, or takes some.
    pub async fn look(&mut self, control: &Control, block: &Block) -> Result<()> {
        let part = files::part(&self.server, control, block).await?;
        self.part = part.filter(|part| part.gives == Gives::Files || part.takes != Takes::Paths);
        Ok(())
    }

    /// What has the local terminal take part, after each reset.
    pub fn setup(&self) -> Vec<u8> {
        let Some(part) = self.part else {
            return Vec::new();
        };
        let offers = match part.gives {
            Gives::Files => drag::OFFER_DRAGS,
            Gives::Nothing => &[],
        };
        let takes = match part.takes {
            Takes::Copies | Takes::Files => drag::TAKE_DROPS,
            Takes::Paths => &[],
        };
        [offers, takes].concat()
    }

    /// Act on what the terminal tells. Gives the answer to it.
    pub fn event(&mut self, event: Event, control: &Control, block: &Block) -> Vec<u8> {
        let Some(part) = self.part else {
            return Vec::new();
        };
        match event {
            Event::Grabbed(_) if part.gives == Gives::Nothing => {}
            Event::Grabbed(at) => {
                let files = self.files(part, control, block);
                let news = self.news();
                self.spawn(async move {
                    let offer = files.grab(at, news).await?;
                    Ok(offer.map(Outcome::Offer))
                });
            }
            Event::Refused | Event::Ended(End::Cancelled) => {
                if let Some(offer) = self.own.take() {
                    offer.withdraw();
                }
            }
            // The mount goes once nothing has read from it for a while.
            Event::Ended(End::Dropped) => self.own = None,

            Event::Over { files } => {
                self.over = files.unwrap_or(self.over);
                return drag::judge(self.verdict(self.over));
            }
            Event::Left => self.over = Files::None,
            Event::Dropped { at, files } => {
                self.over = Files::None;
                let Files::At(list) = files else {
                    return drag::finish(Verdict::Refuse);
                };
                if self.verdict(files) == Verdict::Refuse {
                    return drag::finish(Verdict::Refuse);
                }
                self.drop = Some((at, Vec::new()));
                return drag::ask(list);
            }
            Event::Data(data) if data.is_empty() => {
                let Some((at, list)) = self.drop.take() else {
                    return Vec::new();
                };
                let files = self.files(part, control, block);
                self.spawn(async move {
                    let said = files.put(Some(at), &dropped(&list)).await?;
                    Ok(said.map(Outcome::Say))
                });
                return drag::finish(Verdict::Copy);
            }
            Event::Data(data) => {
                if let Some((_, list)) = &mut self.drop {
                    list.extend(data);
                }
            }
            Event::Failed => {
                self.drop = None;
                return drag::finish(Verdict::Refuse);
            }
        }
        Vec::new()
    }

    /// What to write to the terminal for an outcome.
    pub fn outcome(&mut self, outcome: Outcome) -> Vec<u8> {
        match outcome {
            Outcome::Offer(offer) => {
                let list = file_list(&offer.files);
                self.own = Some(offer);
                drag::offer(&list)
            }
            Outcome::Say(text) => notification(&text),
        }
    }

    /// Files of another app may drop here; the pane's own are where they came from.
    fn verdict(&self, files: Files) -> Verdict {
        match (files, &self.own) {
            (Files::At(_), None) => Verdict::Copy,
            _ => Verdict::Refuse,
        }
    }

    fn files(&self, part: Part, control: &Control, block: &Block) -> files::Files {
        files::Files {
            control: control.clone(),
            block: block.clone(),
            server: self.server.clone(),
            place: part.place,
            takes: part.takes,
        }
    }

    /// Where to tell what becomes of an offer. Only troubles are worth a notification.
    fn news(&self) -> mpsc::UnboundedSender<News> {
        let (news, mut told) = mpsc::unbounded_channel();
        let outcomes = self.outcomes.clone();
        tokio::spawn(async move {
            while let Some(news) = told.recv().await {
                let News::Trouble(trouble) = news else {
                    continue;
                };
                // Fails only once the pane is gone.
                let _ = outcomes.send(Outcome::Say(trouble));
            }
        });
        news
    }

    fn spawn(&self, work: impl Future<Output = Result<Option<Outcome>>> + Send + 'static) {
        let outcomes = self.outcomes.clone();
        tokio::spawn(async move {
            let outcome = work
                .await
                .unwrap_or_else(|err| Some(Outcome::Say(format!("{err:#}"))));
            if let Some(outcome) = outcome {
                // Fails only once the pane is gone.
                let _ = outcomes.send(outcome);
            }
        });
    }
}

/// A desktop notification: the pane's screen is its program's.
fn notification(text: &str) -> Vec<u8> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]9;{text}\x1b\\").into_bytes()
}

/// `text/uri-list`. Folders end in a slash.
fn file_list(files: &[PathBuf]) -> String {
    let lines = files.iter().map(|file| {
        let path = percent_encode(file.as_os_str().as_bytes(), IN_PATHS);
        let slash = if file.is_dir() { "/" } else { "" };
        format!("{FILE_SCHEME}{path}{slash}\r\n")
    });
    lines.collect()
}

/// The files in a `text/uri-list`.
fn dropped(list: &[u8]) -> Vec<PathBuf> {
    let list = String::from_utf8_lossy(list);
    list.lines().filter_map(path).collect()
}

#[cfg(test)]
mod tests;
