//! Blocks that Rex floats over a tab's layout, floated here.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::Daemon;
use super::arrange::request;
use super::change::{After, Outcome, Reveal};
use crate::model::{
    Area, Direction, Float, Half, Intent, PROMPT_CLASS, SHELF, Session, Window, block_class,
    class_block, workspace,
};
use crate::wm::Placed;

/// Where a block floats at first, in shares of its tab: x, y, width and height.
const CENTER: [f64; 4] = [0.2, 0.2, 0.6, 0.6];

/// The method that minimizes a layer and brings it back.
const SET_STATE: &str = "session.set_layer_state";

/// Where the user left a floating window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Left {
    Inside,
    OutsideItsTab,
}

/// The windows floated, as Rex last had them. One is placed again only once Rex moves it: the
/// user may have put it elsewhere since.
#[derive(Default)]
pub(super) struct Floated {
    /// The tab and place given to each window, by address.
    placed: BTreeMap<String, (String, Area)>,
    /// The addresses of the windows floated and not tiled again, minimized ones too.
    afloat: BTreeSet<String>,
    /// The addresses of each tab's floating windows, from back to front.
    stacked: BTreeMap<String, Vec<String>>,
    /// How to tile each block floated from here, as it was.
    pub(super) homes: BTreeMap<String, Intent>,
    /// The layers minimized from here, the newest last.
    pub(super) minimized: Vec<String>,
    /// The block to focus once its window is back from the shelf.
    pub(super) returning: Option<String>,
}

impl Floated {
    /// A window was moved from here, so it isn't where it was put: have it placed anew.
    pub(super) fn displaced(&mut self, address: &str) {
        self.placed.remove(address);
    }

    /// How to tile a tab's floating block: where it was, while its neighbour is there, else
    /// beside the last tiled one.
    fn home(&self, tab: &Window, block: &str) -> Result<Intent> {
        let tree = tab.tree.as_ref();
        let tree = tree.context("no tiled pane to put it beside")?;
        let there = |home: &&Intent| matches!(home, Intent::Move { anchor, .. } if tree.leaves().contains(&anchor.as_str()));
        if let Some(home) = self.homes.get(block).filter(there) {
            return Ok(home.clone());
        }
        Ok(Intent::Move {
            block: block.into(),
            anchor: tree.last().into(),
            direction: Direction::Horizontal,
            half: Half::After,
            ratio: None,
        })
    }
}

impl Daemon {
    /// Float the windows whose blocks Rex floats, and tile those it tiles again.
    pub(super) async fn float(&mut self) {
        // One back from the shelf is placed anew: Rex may have moved it since.
        let shelf = Some(SHELF);
        let out = self.windows.iter().filter(|w| w.hidden.as_deref() != shelf);
        let addresses: BTreeSet<&String> = out.map(|w| &w.address).collect();
        self.floated.placed.retain(|a, _| addresses.contains(a));
        let open: BTreeSet<&String> = self.windows.iter().map(|w| &w.address).collect();
        self.floated.afloat.retain(|a| open.contains(a));
        // An earlier daemon may have put them there.
        let shelved = self.windows.iter().filter(|w| w.hidden.as_deref() == shelf);
        let shelved = shelved.map(|w| w.address.clone());
        self.floated.afloat.extend(shelved);

        let held: BTreeSet<&String> = self.sessions.values().flat_map(Session::blocks).collect();
        self.floated.homes.retain(|block, _| held.contains(block));

        self.tile().await;
        let floats = self.floats();
        self.floated
            .stacked
            .retain(|tab, _| floats.contains_key(tab));
        for (tab, floats) in floats {
            self.put(&tab, &floats).await;
            let order = floats.into_iter().map(|(address, _)| address).collect();
            self.stack(tab, order).await;
        }
        self.welcome().await;
    }

    /// Have the window of a block that was minimized focused once it is in its tab. One without a
    /// window gets a new one, which takes the focus by itself.
    pub(super) fn welcome_back(&mut self, block: String) {
        self.floated.returning = self.window_of(&block).is_some().then_some(block);
    }

    /// Focus the window brought back from here, once it is in its tab.
    async fn welcome(&mut self) {
        let Some(block) = &self.floated.returning else {
            return;
        };
        let window = self.window_of(block).filter(|w| w.hidden.is_some());
        let Some(window) = window else {
            self.floated.returning = None;
            return;
        };
        if window.hidden.as_deref() == Some(SHELF) {
            return;
        }
        if let Err(err) = self.wm.give_focus(&window.address).await {
            eprintln!("rextile: {err:#}");
        }
        self.floated.returning = None;
    }

    pub(super) fn window_of(&self, block: &str) -> Option<&Placed> {
        let class = block_class(block);
        self.windows.iter().find(|w| w.class == class)
    }

    /// Float a session's block, or tile it if it floats.
    pub(super) async fn toggle_float(
        &mut self,
        (session, block): (String, String),
    ) -> Result<Outcome> {
        let (_, tab) = self.sessions.holding(&block).context("its tab is gone")?;
        if tab.floats.iter().any(|float| float.block == block) {
            let back = self.floated.home(tab, &block)?;
            let (method, args) = request(&back, &session);
            let after = After::Tile(block);
            return self.send_change(&session, method, args, after).await;
        }

        let home = tab.tree.as_ref().and_then(|tree| tree.home(&block));
        let args = json!({"session_id": session, "block_id": block, "bounds": CENTER});
        let after = After::Float(block, home);
        self.send_change(&session, "session.float_block", args, after)
            .await
    }

    /// Minimize the floating layer that holds a session's block.
    pub(super) async fn minimize(&mut self, (session, block): (String, String)) -> Result<Outcome> {
        let (_, tab) = self.sessions.holding(&block).context("its tab is gone")?;
        let float = tab.floats.iter().find(|float| float.block == block);
        let layer = float
            .context("Rex minimizes floating panes only")?
            .layer
            .clone();

        let args = json!({"session_id": session, "layer_id": layer, "state": "minimized"});
        let after = After::Minimize(layer);
        self.send_change(&session, SET_STATE, args, after).await
    }

    /// The tab to bring a minimized layer back in, and its session: the focused one, else the last
    /// shown.
    pub(super) async fn restored_tab(&self) -> Result<(String, String)> {
        let focused = self.focused_block().await.ok();
        let focused = focused.and_then(|(_, block)| self.sessions.holding(&block));
        let (session, tab) = match focused {
            Some(held) => held,
            None => {
                let last = self.sessions.last_shown(self.last.get())?;
                self.sessions.at(&last).context("the tab is gone")?
            }
        };
        Ok((session.id.clone(), workspace(&session.id, &tab.id)))
    }

    /// Bring back the layer minimized last in a tab. Those minimized elsewhere come after, from
    /// front to back.
    pub(super) async fn restore(&mut self, tab: &str) -> Result<Outcome> {
        let (_, tab) = self.sessions.at(tab).context("the tab is gone")?;
        let hidden = || tab.minimized.iter().rev().map(|float| &float.layer);
        let mut newest = self.floated.minimized.iter().rev();
        let layer = newest
            .find(|layer| hidden().any(|l| l == *layer))
            .or_else(|| hidden().next())
            .context("no pane is minimized in this tab")?
            .clone();
        self.bring_back(&layer).await
    }

    /// Bring back a minimized layer, and show its tab.
    pub(super) async fn bring_back(&mut self, layer: &str) -> Result<Outcome> {
        let was = self.on_screen().await?;
        let (session, tab) = self
            .sessions
            .minimized(layer)
            .context("it isn't minimized")?;
        let floats = tab.minimized.iter().rev().filter(|f| f.layer == layer);
        let mut blocks = floats.map(|float| &float.block);
        // One without a window gets a new one, which takes the focus by itself.
        let returning = blocks.find(|b| self.window_of(b).is_some()).cloned();
        let tab = workspace(&session.id, &tab.id);
        let session = session.id.clone();

        let args = json!({
            "session_id": session, "layer_id": layer, "state": "normal", "focus": true,
        });
        let after = After::BringBack {
            layer: layer.into(),
            returning,
            reveal: Reveal { tab, was },
        };
        self.send_change(&session, SET_STATE, args, after).await
    }

    /// Tell Rex where the user left a floating window. Rex keeps layers inside the tab, so one
    /// partly out of it comes back in.
    pub(super) async fn dropped(&mut self, block: &str) -> Result<Left> {
        self.windows = self.wm.windows().await?;
        let Some((session, tab)) = self.sessions.holding(block) else {
            return Ok(Left::Inside);
        };
        let home = workspace(&session.id, &tab.id);
        let (session, tab) = (session.id.clone(), tab.clone());
        let float = tab.floats.iter().find(|float| float.block == block);
        let (Some(float), Some(window)) = (float.cloned(), self.window_of(block)) else {
            return Ok(Left::Inside);
        };
        let address = window.address.clone();
        if window.hidden.as_ref() != Some(&home) {
            // Placed anew once it is back.
            self.floated.placed.remove(&address);
            return Ok(Left::OutsideItsTab);
        }
        // The drag raised it, maybe over blocks of its own layer.
        self.floated.stacked.remove(&home);

        let told = self.tell_place(&session, &tab, &float, &address).await;
        if told.is_err() {
            self.floated.displaced(&address);
        }
        self.float().await;
        told.map(|()| Left::Inside)
    }

    /// Have Rex raise the layer of a float the user left in its tab, and put it there.
    async fn tell_place(
        &mut self,
        session: &str,
        tab: &Window,
        float: &Float,
        address: &str,
    ) -> Result<()> {
        // The layer's other blocks go along.
        let beside = tab
            .floats
            .iter()
            .filter(|other| other.layer == float.layer && other.block != float.block);
        let whole = beside.map(|other| other.area).fold(float.area, Area::with);
        let args = json!({"session_id": session, "layer_id": float.layer});
        if tab
            .floats
            .last()
            .is_some_and(|front| front.layer != float.layer)
        {
            self.change::<Value>(session, "session.raise_layer", args.clone())
                .await?;
        }

        let Some(now) = self.wm.moved(address, float.area).await? else {
            return Ok(());
        };
        let goes = whole.follow(float.area, now);
        let fits = goes.fitted();
        // As it is, unless it is to be placed anew.
        self.floated.displaced(address);
        if fits == goes {
            let home = workspace(session, &tab.id);
            self.floated.placed.insert(address.into(), (home, now));
        }

        let mut args = args;
        args["bounds"] = json!([fits.x, fits.y, fits.width, fits.height]);
        self.change::<Value>(session, "session.resize_layer", args)
            .await?;
        Ok(())
    }

    async fn tile(&mut self) {
        let tiled: BTreeSet<&str> = self
            .sessions
            .tabs()
            .filter_map(|(_, w)| w.tree.as_ref())
            .flat_map(|tree| tree.leaves())
            .collect();
        let again: Vec<String> = self
            .windows
            .iter()
            .filter(|w| self.floated.afloat.contains(&w.address))
            .filter(|w| class_block(&w.class).is_some_and(|b| tiled.contains(b.as_str())))
            .map(|w| w.address.clone())
            .collect();

        for address in again {
            match self.wm.tile(&address).await {
                Ok(()) => {
                    self.floated.placed.remove(&address);
                    self.floated.afloat.remove(&address);
                }
                Err(err) => eprintln!("rextile: {err:#}"),
            }
        }
    }

    /// The windows to float in each tab and where, from back to front. One that the user took
    /// out of its tab is theirs to place.
    fn floats(&self) -> BTreeMap<String, Vec<(String, Area)>> {
        let mut floats: BTreeMap<String, Vec<(String, Area)>> = BTreeMap::new();
        for (session, window) in self.sessions.tabs() {
            let tab = workspace(&session.id, &window.id);
            for float in &window.floats {
                let shown = self.windows.iter().find(|w| {
                    w.hidden.as_ref() == Some(&tab)
                        && class_block(&w.class).as_ref() == Some(&float.block)
                });
                let Some(shown) = shown else {
                    continue;
                };
                let place = (shown.address.clone(), float.area);
                floats.entry(tab.clone()).or_default().push(place);
            }
        }
        floats
    }

    async fn put(&mut self, tab: &str, floats: &[(String, Area)]) {
        for (address, area) in floats {
            let wanted = (tab.to_string(), *area);
            if self.floated.placed.get(address) == Some(&wanted) {
                continue;
            }
            match self.wm.float(address, tab, *area).await {
                Ok(()) => {
                    self.floated.placed.insert(address.clone(), wanted);
                    self.floated.afloat.insert(address.clone());
                    // It may be in front of others now.
                    self.floated.stacked.remove(tab);
                }
                Err(err) => eprintln!("rextile: {err:#}"),
            }
        }
    }

    async fn stack(&mut self, tab: String, order: Vec<String>) {
        if self.floated.stacked.get(&tab) == Some(&order) {
            return;
        }
        // A question stays in front.
        let asking = self
            .windows
            .iter()
            .filter(|w| w.class == PROMPT_CLASS && w.hidden.as_ref() == Some(&tab))
            .map(|w| w.address.clone());
        let front: Vec<String> = order.iter().cloned().chain(asking).collect();
        match self.wm.stack(&tab, &front).await {
            Ok(()) => drop(self.floated.stacked.insert(tab, order)),
            Err(err) => eprintln!("rextile: {err:#}"),
        }
    }
}
