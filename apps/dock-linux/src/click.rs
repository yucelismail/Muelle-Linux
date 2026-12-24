//! What a click on an app does with its windows, as on Windows with
//! `click_shows_windows` off; the picker needs previews, which come later
//! (plan-linux.md §11).

use std::collections::BTreeMap;

/// A window of the app that counts for the dock.
#[derive(Clone, Copy, Debug, Default)]
pub struct Window {
    /// The window whose dialog this one is, by its place in the list.
    pub parent: Option<usize>,
    /// It has the keyboard, or a dialog of it that no list has.
    pub active: bool,
    pub minimized: bool,
    /// On the virtual desktop that is shown.
    pub here: bool,
}

/// What the compositor can do.
#[derive(Clone, Copy, Debug)]
pub struct Able {
    pub minimize: bool,
    /// It tells on which virtual desktop a window is. Without that, every
    /// window that is activated may take the user to another workspace.
    pub desktops: bool,
}

/// Windows by their places in the list, in the order in which to ask.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Activate(Vec<usize>),
    Minimize(Vec<usize>),
    Nothing,
}

/// `windows` are all windows of the app that count, from back to front.
///
/// A window and its dialogs are one: active if one of them is, and minimized
/// if all are.
pub fn action(windows: &[Window], able: Able) -> Action {
    let open = |&index: &usize| !windows[index].minimized;
    let all = 0..windows.len();
    if !all.clone().any(|index| open(&index)) {
        // Never minimized again, whatever is active.
        return to_front(windows, all.collect(), able);
    }
    // Those with an open window.
    let mut families: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for index in all.filter(open) {
        families
            .entry(root(windows, index))
            .or_default()
            .push(index);
    }
    let is_active = |family: &[usize]| family.iter().any(|&index| windows[index].active);
    if !families.values().any(|family| is_active(family)) {
        return to_front(windows, families.into_values().flatten().collect(), able);
    }
    // The one at the very back. What is active can be there too: a window may
    // be kept below the others.
    let others = families.values().filter(|family| !is_active(family));
    let back = others.min_by_key(|family| family.last());
    match back {
        Some(back) => to_front(windows, back.clone(), able),
        // Several seats, each with a window of its own.
        None if families.len() > 1 => {
            let back = families
                .into_values()
                .min_by_key(|family| family.last().copied());
            to_front(windows, back.unwrap_or_default(), able)
        }
        None if able.minimize => Action::Minimize(families.into_values().flatten().collect()),
        None => Action::Nothing,
    }
}

/// Brings these windows to the front, the front one last.
fn to_front(windows: &[Window], mut set: Vec<usize>, able: Able) -> Action {
    set.sort_unstable();
    let Some(&last) = set.last() else {
        return Action::Nothing;
    };
    // Going from one desktop to the next would end on any of them.
    set.retain(|&index| able.desktops && windows[index].here);
    if set.is_empty() {
        set.push(last);
    }
    Action::Activate(set)
}

/// The window that this one belongs to in the end. Programs may name parents
/// in a circle: then it is the first of those in it, for all of them.
fn root(windows: &[Window], index: usize) -> usize {
    let known = |parent: &usize| *parent < windows.len();
    let parent = |&index: &usize| windows.get(index)?.parent.filter(known);
    let line = |from| std::iter::successors(Some(from), parent).take(windows.len());
    let end = line(index).last().unwrap_or(index);
    if parent(&end).is_none() {
        return end;
    }
    line(end).min().unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KWIN: Able = Able {
        minimize: true,
        desktops: true,
    };
    const SWAY: Able = Able {
        minimize: false,
        desktops: false,
    };

    /// From back to front: `a` is active, `m` minimized, `o` neither; a
    /// capital letter is on another desktop.
    fn windows(text: &str) -> Vec<Window> {
        let window = |letter: char| Window {
            parent: None,
            active: letter.eq_ignore_ascii_case(&'a'),
            minimized: letter.eq_ignore_ascii_case(&'m'),
            here: letter.is_lowercase(),
        };
        text.chars().map(window).collect()
    }

    /// The same with the parent of some windows.
    fn with_dialogs(text: &str, parents: &[(usize, usize)]) -> Vec<Window> {
        let mut windows = windows(text);
        for &(child, parent) in parents {
            windows[child].parent = Some(parent);
        }
        windows
    }

    fn activate<const N: usize>(order: [usize; N]) -> Action {
        Action::Activate(order.to_vec())
    }

    #[test]
    fn an_app_behind_comes_to_the_front_with_all_its_windows() {
        assert_eq!(action(&windows("o"), KWIN), activate([0]));
        assert_eq!(action(&windows("ooo"), KWIN), activate([0, 1, 2]));
        // Without word of the workspaces only the last one.
        assert_eq!(action(&windows("ooo"), SWAY), activate([2]));
    }

    #[test]
    fn the_only_window_in_front_is_minimized() {
        assert_eq!(action(&windows("a"), KWIN), Action::Minimize(vec![0]));
        assert_eq!(action(&windows("a"), SWAY), Action::Nothing);
    }

    #[test]
    fn several_windows_take_turns_from_the_back() {
        for able in [KWIN, SWAY] {
            assert_eq!(action(&windows("ooa"), able), activate([0]));
            assert_eq!(action(&windows("oa"), able), activate([0]));
            // The active one is kept below, or the order is not the newest.
            assert_eq!(action(&windows("aoo"), able), activate([1]));
            // Two people at one computer, each with a window.
            assert_eq!(action(&windows("aa"), able), activate([0]));
        }
    }

    #[test]
    fn minimized_windows_stay_so_while_another_is_open() {
        assert_eq!(action(&windows("moo"), KWIN), activate([1, 2]));
        assert_eq!(action(&windows("omm"), SWAY), activate([0]));
        assert_eq!(action(&windows("mam"), KWIN), Action::Minimize(vec![1]));
        assert_eq!(action(&windows("moma"), KWIN), activate([1]));
    }

    #[test]
    fn windows_that_are_all_minimized_come_back() {
        assert_eq!(action(&windows("mm"), KWIN), activate([0, 1]));
        assert_eq!(action(&windows("mm"), SWAY), activate([1]));
        // Some compositors leave the last one active.
        let mut windows = windows("m");
        windows[0].active = true;
        assert_eq!(action(&windows, KWIN), activate([0]));
    }

    #[test]
    fn windows_on_this_desktop_come_first() {
        assert_eq!(action(&windows("oOoO"), KWIN), activate([0, 2]));
        assert_eq!(action(&windows("OO"), KWIN), activate([1]));
        // One that is minimized here does not keep the open one away.
        assert_eq!(action(&windows("Om"), KWIN), activate([0]));
        assert_eq!(action(&windows("mM"), KWIN), activate([0]));
        assert_eq!(action(&windows("MM"), KWIN), activate([1]));
        // Taking turns goes there.
        assert_eq!(action(&windows("Oa"), KWIN), activate([0]));
    }

    #[test]
    fn a_window_and_its_dialogs_are_one() {
        let dialog = with_dialogs("oa", &[(1, 0)]);
        assert_eq!(action(&dialog, KWIN), Action::Minimize(vec![0, 1]));
        assert_eq!(action(&dialog, SWAY), Action::Nothing);
        // The dialog of a dialog, whose window is in front.
        let two = with_dialogs("oao", &[(2, 0), (0, 1)]);
        assert_eq!(action(&two, KWIN), Action::Minimize(vec![0, 1, 2]));
        // From a window with a dialog to another one.
        let away = with_dialogs("ooa", &[(2, 1)]);
        assert_eq!(action(&away, KWIN), activate([0]));
        // And back to it.
        let more = with_dialogs("ooa", &[(1, 0)]);
        assert_eq!(action(&more, KWIN), activate([0, 1]));
        assert_eq!(action(&more, SWAY), activate([1]));
        // The dialog is open though its window is not.
        let half = with_dialogs("mo", &[(1, 0)]);
        assert_eq!(action(&half, KWIN), activate([1]));
    }

    #[test]
    fn parents_in_a_circle_come_to_an_end() {
        let circle = with_dialogs("oa", &[(0, 1), (1, 0)]);
        assert_eq!(action(&circle, KWIN), Action::Minimize(vec![0, 1]));
        let beside = with_dialogs("ooao", &[(1, 2), (2, 1), (3, 2)]);
        assert_eq!(action(&beside, KWIN), activate([0]));
        let itself = with_dialogs("a", &[(0, 0)]);
        assert_eq!(action(&itself, KWIN), Action::Minimize(vec![0]));
        let nowhere = with_dialogs("a", &[(0, 7)]);
        assert_eq!(action(&nowhere, KWIN), Action::Minimize(vec![0]));
        let both = with_dialogs("oa", &[(0, 7), (1, 0)]);
        assert_eq!(action(&both, KWIN), Action::Minimize(vec![0, 1]));
    }

    #[test]
    fn without_windows_there_is_nothing_to_do() {
        assert_eq!(action(&[], KWIN), Action::Nothing);
    }
}
