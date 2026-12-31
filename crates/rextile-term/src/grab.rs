//! A drag of the pane's files. It begins in the window, and is the desktop's once it leaves.

use std::time::Duration;

use crate::drag::Offer;
use gpui::{ExternalDragPayload, FileDragPaths};
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

/// How long the window waits for the files once the pointer leaves it: gpui asks just once.
const PATIENCE: Duration = Duration::from_millis(700);
const POLL: Duration = Duration::from_millis(5);

pub enum Grab {
    /// Rex is looking what is under the pointer.
    Asked(Receiver<Offer>),
    Ready(Offer),
    /// Nothing is.
    Empty,
}

impl Grab {
    /// Whether there are files to drag, as far as is known.
    pub fn has_files(&mut self) -> bool {
        if let Self::Asked(answer) = self {
            match answer.try_recv() {
                Ok(offer) => *self = Self::Ready(offer),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Closed) => *self = Self::Empty,
            }
        }
        matches!(self, Self::Ready(_))
    }

    /// The files for other apps, if they are known in time.
    pub fn payload(&mut self) -> Option<ExternalDragPayload> {
        let deadline = std::time::Instant::now() + PATIENCE;
        while !self.has_files() {
            if matches!(self, Self::Empty) || std::time::Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(POLL);
        }

        let Self::Ready(offer) = self else {
            return None;
        };
        let files = offer.files.iter().map(|file| (file.clone(), file.is_dir()));
        Some(ExternalDragPayload::Files(FileDragPaths::new(files)))
    }

    /// It ended where nobody takes the files.
    pub fn cancel(self) {
        if let Self::Ready(offer) = self {
            offer.withdraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot::channel;

    use super::*;

    fn offer() -> Offer {
        Offer {
            files: vec!["/srv/notes.txt".into()],
            mount: None,
        }
    }

    #[test]
    fn files_that_come_late_are_waited_for() {
        let (found, answer) = channel();
        let mut grab = Grab::Asked(answer);
        assert!(!grab.has_files());
        std::thread::spawn(move || {
            std::thread::sleep(PATIENCE / 7);
            found.send(offer()).unwrap();
        });

        let Some(ExternalDragPayload::Files(files)) = grab.payload() else {
            panic!("no files");
        };
        assert_eq!(files.entries(), [("/srv/notes.txt".into(), false)]);
    }

    #[test]
    fn a_grab_of_nothing_has_no_files() {
        let (found, answer) = channel();
        drop(found);
        assert!(Grab::Asked(answer).payload().is_none());
    }

    #[test]
    fn files_that_never_come_dont_hang_the_window() {
        let (_found, answer) = channel();
        assert!(Grab::Asked(answer).payload().is_none());
    }
}
