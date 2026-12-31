//! Splits a pane. Rex may take long to: it does so only once an action that runs is over. So the
//! daemon goes on, and takes in the outcome once Rex answers.

use std::pin::Pin;

use anyhow::Result;
use rex_client::control::unless_lost;
use serde_json::Value;
use tokio::net::unix::OwnedWriteHalf;

use super::Daemon;
use super::client_actions::Queue;
use super::focus::Change;
use super::serve::{answer, split_args};
use rextile_ipc::Side;

const METHOD: &str = "session.new_split";

/// A split that Rex was sent.
pub(super) struct Sent {
    host: String,
    session: String,
    change: Change,
    answer: Pin<Box<dyn Future<Output = Result<Value>> + Send>>,
}

/// What follows once Rex made a split, or refused to.
pub(super) enum Then {
    /// Tell who asked for it.
    Answer(OwnedWriteHalf),
    /// Go on with what an action queued.
    Perform(Queue),
}

pub(super) struct Done {
    host: String,
    session: String,
    change: Change,
    answer: Result<Value>,
    then: Then,
}

impl Daemon {
    /// Have Rex open a shell beside a session's block, on the host it runs on. [`Self::await_split`]
    /// takes it from there.
    pub(super) async fn split(
        &mut self,
        (session, block): (String, String),
        side: Side,
    ) -> Result<Sent> {
        let host = self.sessions[&session]
            .relayed
            .get(&block)
            .map(String::as_str);
        let args = split_args(&session, &block, host, side);
        let host = self.host_of(&session);
        let answer = self.rex(&host)?.send(METHOD, args).await?;

        Ok(Sent {
            change: self.focus.supersede(&session),
            answer: Box::pin(answer),
            host,
            session,
        })
    }

    /// Have [`Self::split_done`] called once Rex answers.
    pub(super) fn await_split(&mut self, sent: Sent, then: Then) {
        self.splits.spawn(async move {
            Done {
                host: sent.host,
                session: sent.session,
                change: sent.change,
                answer: sent.answer.await,
                then,
            }
        });
    }

    pub(super) async fn split_done(&mut self, done: Done) {
        let taken_in = self.take_in_split(&done).await;
        let made = done.answer.and_then(|made| taken_in.map(|()| made));
        match done.then {
            // Whoever asked may be gone.
            Then::Answer(mut client) => drop(answer(&mut client, made).await),
            Then::Perform(queue) => self.perform_queued(queue, made.map(drop)).await,
        }
    }

    async fn take_in_split(&mut self, done: &Done) -> Result<()> {
        // First, or the focus would be compared with where Rex had it before.
        let read = self.refresh(&done.host, &done.session).await;
        let waiting = self.focus.answered(&done.session, done.change);
        unless_lost(read)?;

        match waiting {
            Some(block) => self.tell_block(block).await?,
            // It superseded what the user focused before.
            None if done.answer.is_err() => self.tell_focus().await?,
            None => {}
        }
        self.sync().await
    }
}
