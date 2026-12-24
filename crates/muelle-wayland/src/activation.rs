//! Tokens of `xdg-activation`: with one that comes from a click, the window of
//! an app that is started may come to the front.

use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::protocols::xdg::activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::{self, XdgActivationV1},
    },
};
use wayland_client::{Connection, Proxy, QueueHandle, globals::GlobalList};

use crate::{press::Click, shell::Shell};

/// How long the compositor may take. A window that opens behind the others is
/// better than one that opens late.
const WAIT: Duration = Duration::from_millis(100);

/// What is to be done with a token, or without one if none comes in time.
pub type WithToken = Box<dyn FnOnce(Option<String>)>;

/// Of the protocol's objects.
struct ActivationData;

struct Request {
    token: XdgActivationTokenV1,
    then: WithToken,
    timer: RegistrationToken,
}

pub(crate) struct Activation {
    /// `None` if the compositor does not offer it.
    manager: Option<XdgActivationV1>,
    waiting: Vec<Request>,
}

impl Activation {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
        Self {
            manager: globals.bind(qh, 1..=1, ActivationData).ok(),
            waiting: Vec::new(),
        }
    }

    pub const fn is_there(&self) -> bool {
        self.manager.is_some()
    }
}

impl Shell {
    /// Calls `then` once: with a token for this click, or without one when it
    /// does not come soon. It may be called before this returns.
    pub(crate) fn with_token(&mut self, click: &Click, then: WithToken) {
        let manager = self.activation.manager.as_ref();
        // The dock or the seat may be gone since.
        let alive = click.surface.is_alive() && click.seat.is_alive();
        let Some(manager) = manager.filter(|_| alive) else {
            return then(None);
        };
        // Without the app's ID: with it KWin shows next to the pointer that
        // the app starts, which is for the dock to show.
        let token = manager.get_activation_token(&self.qh, ActivationData);
        token.set_serial(click.serial, &click.seat);
        token.set_surface(&click.surface);
        token.commit();
        let late = token.clone();
        let timer = Timer::from_duration(WAIT);
        let timer = self.handle.insert_source(timer, move |_, (), shell| {
            if let Some(request) = shell.answered(&late) {
                shell.log("no activation token in time");
                (request.then)(None);
            }
            TimeoutAction::Drop
        });
        match timer {
            Ok(timer) => self.activation.waiting.push(Request { token, then, timer }),
            Err(_) => {
                token.destroy();
                then(None);
            }
        }
    }

    /// The request with this token, which is no longer waited for. Whatever
    /// the compositor says to it afterwards is not heard.
    fn answered(&mut self, token: &XdgActivationTokenV1) -> Option<Request> {
        let waiting = &mut self.activation.waiting;
        let index = waiting.iter().position(|other| other.token == *token)?;
        let request = waiting.swap_remove(index);
        request.token.destroy();
        Some(request)
    }
}

impl Dispatch2<XdgActivationTokenV1, Shell> for ActivationData {
    fn event(
        &self,
        shell: &mut Shell,
        proxy: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event
            && let Some(request) = shell.answered(proxy)
        {
            shell.handle.remove(request.timer);
            (request.then)(Some(token).filter(|token| !token.is_empty()));
        }
    }
}

impl Dispatch2<XdgActivationV1, Shell> for ActivationData {
    fn event(
        &self,
        _: &mut Shell,
        _: &XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
    }
}
