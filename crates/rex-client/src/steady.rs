//! A block's stream that outlives its connections: a dropped one is resumed, or opened anew, for
//! as long as it takes.

use std::future::pending;
use std::time::Duration;

use anyhow::Result;
use tokio::time::{Instant, sleep_until};

use crate::{
    Server,
    control::{Block, Control},
    data::{self, Resume, Stream},
};

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(5);

/// Whether Rex can be reached, as far as is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rex {
    Up,
    Away,
}

#[derive(Debug)]
pub enum Next {
    Bytes(Vec<u8>),
    /// The block closed, or left its session.
    BlockClosed,
    /// The stream is gone; [`Next::Due`] comes once it is time for another.
    Dropped,
    /// Time to [`Steady::open`] it.
    Due,
}

pub struct Steady {
    stream: Option<Stream>,
    /// Where the dropped stream picks up; `None` when a new one is needed.
    resume: Option<Resume>,
    retry_at: Instant,
    delay: Duration,
}

impl Default for Steady {
    fn default() -> Self {
        Self {
            stream: None,
            resume: None,
            retry_at: Instant::now(),
            delay: FIRST_RETRY,
        }
    }
}

impl Steady {
    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// What comes next; nothing, while the stream is gone and Rex is away.
    pub async fn next(&mut self, rex: Rex) -> Next {
        let Some(stream) = &mut self.stream else {
            if rex == Rex::Away {
                return pending().await;
            }
            sleep_until(self.retry_at).await;
            return Next::Due;
        };

        let (resume, next) = match stream.next().await {
            data::Next::Bytes(bytes) => return Next::Bytes(bytes),
            data::Next::BlockClosed => (None, Next::BlockClosed),
            data::Next::Ended => (None, Next::Dropped),
            data::Next::Lost => (Some(stream.resume_point()), Next::Dropped),
        };
        self.restart();
        self.resume = resume;
        next
    }

    /// Resume the dropped stream, or open one for `block`. `begin` reads the start of a new one,
    /// and what it makes of that is given. After a failure, the next try is due later each time.
    pub async fn open<T>(
        &mut self,
        server: &Server,
        control: &Control,
        block: &Block,
        begin: impl AsyncFnOnce(&mut Stream) -> Result<T>,
    ) -> Result<Option<T>> {
        let opened = self.try_open(server, control, block, begin).await;
        if opened.is_ok() {
            self.delay = FIRST_RETRY;
        } else {
            self.retry_at = Instant::now() + self.delay;
            self.delay = (self.delay * 2).min(LONGEST_RETRY);
        }
        opened
    }

    async fn try_open<T>(
        &mut self,
        server: &Server,
        control: &Control,
        block: &Block,
        begin: impl AsyncFnOnce(&mut Stream) -> Result<T>,
    ) -> Result<Option<T>> {
        if let Some(resume) = self.resume {
            // Refused when Rex no longer has it, as after a restart.
            if let Ok(stream) = Stream::resume(server, resume).await? {
                self.stream = Some(stream);
                return Ok(None);
            }
            self.resume = None;
        }

        let mut stream = Stream::open(server, control, block).await?;
        let begun = begin(&mut stream).await?;
        self.stream = Some(stream);
        Ok(Some(begun))
    }

    /// Have a new stream opened at once, as for a block that is in another session now.
    pub fn restart(&mut self) {
        self.stream = None;
        self.resume = None;
        self.retry_at = Instant::now();
    }

    /// Rex is back: have a dropped stream opened at once.
    pub fn hurry(&mut self) {
        self.retry_at = Instant::now();
        self.delay = FIRST_RETRY;
    }
}
