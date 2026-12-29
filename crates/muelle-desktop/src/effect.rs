//! KWin's animation for windows that are minimized. The one that lets them
//! flow into the dock is "Magic Lamp"; by default KWin squeezes them.
//!
//! KWin is asked to use it as long as the dock is there. Nothing is written
//! into its settings: after a dock that did not end well, the next session is
//! as the user has set it. Only KWin's default is replaced. Who has chosen
//! another animation, or none, keeps that.

use std::{
    cell::Cell,
    sync::mpsc,
    time::{Duration, Instant},
};

use async_channel::Sender;
use futures_lite::future::{or, pending};
use zbus::{Connection, Message, message::Flags};

use crate::{Launcher, launch::Effect, portal::patient};

const KWIN: &str = "org.kde.KWin";
const PATH: &str = "/Effects";
const INTERFACE: &str = "org.kde.kwin.Effects";
const LAMP: &str = "magiclamp";
const SQUASH: &str = "squash";
/// How long the end of the dock may wait in all. At the end of a session KWin may
/// no longer answer.
const LAST_WAIT: Duration = Duration::from_millis(300);

/// Magic Lamp in place of the default, until this is told to end.
pub struct MagicLamp {
    launcher: Launcher,
    /// Whether KWin has changed it for us, once that is known.
    changed: mpsc::Receiver<bool>,
    /// Without it the change is taken back, if it is still under way.
    wanted: Sender<()>,
}

impl MagicLamp {
    /// Does not wait for KWin.
    #[must_use]
    pub fn begin(launcher: &Launcher) -> Self {
        let (wanted, unwanted) = async_channel::bounded(1);
        Self {
            launcher: launcher.clone(),
            changed: launcher.replace_effect(SQUASH, LAMP, Some(unwanted)),
            wanted,
        }
    }

    /// Puts KWin's default back, if it was replaced and nobody has changed it
    /// since. Waits for that a moment at most.
    pub fn end(self) {
        let since = Instant::now();
        // At once: KWin may be slow to answer.
        drop(self.wanted);
        if self.changed.recv_timeout(LAST_WAIT) == Ok(true) {
            // There is nobody left to tell how that went.
            let back = self.launcher.replace_effect(LAMP, SQUASH, None);
            let _ = back.recv_timeout(LAST_WAIT.saturating_sub(since.elapsed()));
        }
    }
}

/// Has KWin use one effect instead of another, if that one is in use and the
/// new one is not. Returns whether it does now. Once that is no longer wanted,
/// what was asked for is taken back.
pub(crate) async fn replace(connection: &Connection, effect: &Effect, log: &dyn Fn(&str)) -> bool {
    let Effect { old, new, .. } = *effect;
    // Each with the answer without which the next one is not asked for. In
    // this order there is always one of the two.
    let steps = [
        ("isEffectLoaded", new, Some(false)),
        ("isEffectLoaded", old, Some(true)),
        ("loadEffect", new, Some(true)),
        ("unloadEffect", old, None),
    ];
    let changes = Cell::new(false);
    let work = async {
        for (method, effect, expected) in steps {
            changes.set(changes.get() || method == "loadEffect");
            let body = (effect,);
            let answer = connection.call_method(Some(KWIN), PATH, Some(INTERFACE), method, &body);
            let answer = patient(answer).await?;
            if let Some(expected) = expected
                && answer.body().deserialize::<bool>()? != expected
            {
                return Ok(false);
            }
        }
        zbus::Result::Ok(true)
    };
    let unwanted = async {
        match &effect.wanted {
            // Nothing is ever sent: this is its end.
            Some(wanted) => drop(wanted.recv().await),
            None => pending().await,
        }
        None
    };
    let Some(result) = or(async { Some(work.await) }, unwanted).await else {
        if changes.get() {
            // KWin may still come to what it was asked last, and to these after
            // that. Nobody is there for the answers.
            for (method, effect) in [("loadEffect", old), ("unloadEffect", new)] {
                let _ = tell(connection, method, effect).await;
            }
        }
        return false;
    };
    log(match result {
        Ok(true) if new == LAMP => "windows minimize with Magic Lamp",
        Ok(true) => "windows minimize as before",
        Ok(false) => "windows minimize as the user has set it",
        Err(_) => "KWin does not tell how windows minimize",
    });
    result.unwrap_or(false)
}

/// Asks KWin for something, and for no answer.
async fn tell(connection: &Connection, method: &str, effect: &str) -> zbus::Result<()> {
    let message = Message::method_call(PATH, method)?
        .destination(KWIN)?
        .interface(INTERFACE)?
        .with_flags(Flags::NoReplyExpected)?
        .build(&(effect,))?;
    patient(connection.send(&message)).await
}
