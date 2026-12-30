//! Which output the one dock is for: the one of the settings, else the main
//! one. Only KWin tells which that is, with the order in which a desktop is
//! to use its outputs.

use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::{Connection, QueueHandle, globals::GlobalList};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1::{
    self, KdeOutputOrderV1,
};

use crate::shell::Shell;

/// Of the protocol's object.
struct OrderData;

/// The outputs by their names, the main one first. Empty where the compositor
/// does not tell.
#[derive(Default)]
pub(crate) struct OutputOrder {
    names: Vec<String>,
    /// The list that is not complete yet.
    next: Vec<String>,
}

impl OutputOrder {
    /// The order arrives with the next answers of the compositor.
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
        // It lives as long as the connection.
        let _ = globals.bind::<KdeOutputOrderV1, _, _>(qh, 1..=1, OrderData);
        Self::default()
    }

    /// Whether the list is complete and another one than before.
    fn told(&mut self, event: kde_output_order_v1::Event) -> bool {
        match event {
            kde_output_order_v1::Event::Output { output_name } => {
                self.next.push(output_name);
                false
            }
            kde_output_order_v1::Event::Done => {
                let before = std::mem::replace(&mut self.names, std::mem::take(&mut self.next));
                before != self.names
            }
            _ => false,
        }
    }

    /// Which of these outputs the dock is for: the wanted one if it is there,
    /// and else the first of the order that is. `None` leaves it to the
    /// compositor. As on Windows the case of a name does not matter
    /// (`displays::selected`).
    pub fn choose(&self, wanted: Option<&str>, there: &[Option<String>]) -> Option<usize> {
        let named = |name: &str| {
            there.iter().position(|output| {
                let output = output.as_deref();
                output.is_some_and(|output| output.eq_ignore_ascii_case(name))
            })
        };
        wanted
            .and_then(named)
            .or_else(|| self.names.iter().find_map(|name| named(name)))
    }
}

impl Dispatch2<KdeOutputOrderV1, Shell> for OrderData {
    fn event(
        &self,
        shell: &mut Shell,
        _: &KdeOutputOrderV1,
        event: kde_output_order_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if shell.order.told(event) {
            shell.order_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(names: &[&str]) -> OutputOrder {
        let mut order = OutputOrder::default();
        tell(&mut order, names);
        order
    }

    fn tell(order: &mut OutputOrder, names: &[&str]) -> bool {
        for &name in names {
            let output_name = name.to_owned();
            assert!(!order.told(kde_output_order_v1::Event::Output { output_name }));
        }
        order.told(kde_output_order_v1::Event::Done)
    }

    fn there(names: &[&str]) -> Vec<Option<String>> {
        names.iter().map(|&name| Some(name.to_owned())).collect()
    }

    #[test]
    fn the_dock_is_for_the_wanted_output_or_the_main_one() {
        let order = order(&["eDP-1", "HDMI-A-2"]);
        let both = there(&["HDMI-A-2", "eDP-1"]);
        assert_eq!(order.choose(None, &both), Some(1));
        assert_eq!(order.choose(Some("HDMI-A-2"), &both), Some(0));
        assert_eq!(order.choose(Some("hdmi-a-2"), &both), Some(0));
        // One that is not connected, or of another system.
        assert_eq!(order.choose(Some("DP-3"), &both), Some(1));
    }

    #[test]
    fn without_the_main_output_the_next_one_that_is_there_counts() {
        let order = order(&["eDP-1", "HDMI-A-2", "DP-3"]);
        assert_eq!(order.choose(None, &there(&["DP-3", "HDMI-A-2"])), Some(1));
        assert_eq!(order.choose(None, &there(&["DP-9"])), None);
        assert_eq!(order.choose(None, &[None]), None);
        assert_eq!(order.choose(None, &[]), None);
    }

    #[test]
    fn without_an_order_only_a_wanted_output_counts() {
        let order = OutputOrder::default();
        let both = there(&["DP-1", "DP-2"]);
        assert_eq!(order.choose(None, &both), None);
        assert_eq!(order.choose(Some("DP-2"), &both), Some(1));
        assert_eq!(order.choose(Some("DP-3"), &both), None);
    }

    #[test]
    fn a_new_order_counts_once_it_is_complete() {
        let mut order = order(&["A", "B"]);
        let both = there(&["A", "B"]);
        assert!(!tell(&mut order, &["A", "B"]));
        order.told(kde_output_order_v1::Event::Output {
            output_name: "B".into(),
        });
        assert_eq!(order.choose(None, &both), Some(0));
        assert!(tell(&mut order, &["A"]));
        assert_eq!(order.choose(None, &both), Some(1));
    }
}
