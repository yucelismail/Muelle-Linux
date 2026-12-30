//! What a click on an app does with its windows, as on Windows. With
//! `click_shows_windows` on, that is what Windows does where its picker cannot
//! open: the picker needs previews, which come later (plan-linux.md §11).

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
///
/// With `together`, which is `click_shows_windows`, all windows on this desktop
/// are minimized and come back at once. Otherwise they take turns, as they do
/// where they could not be minimized, or not all be brought back.
pub fn action(windows: &[Window], able: Able, together: bool) -> Action {
    let open = |&index: &usize| !windows[index].minimized;
    let all = 0..windows.len();
    if !all.clone().any(|index| open(&index)) {
        // Never minimized again, whatever is active.
        return to_front(windows, all.collect(), able);
    }
    if together && able.minimize && able.desktops {
        return all_at_once(windows, able);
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

/// The click with `together`, for an app with an open window somewhere. What is
/// on another desktop is only for it if there is nothing here.
fn all_at_once(windows: &[Window], able: Able) -> Action {
    let having = |wanted: &dyn Fn(&Window) -> bool| -> Vec<usize> {
        let all = windows.iter().enumerate();
        all.filter(|(_, window)| wanted(window))
            .map(|(index, _)| index)
            .collect()
    };
    let open_here = having(&|window| window.here && !window.minimized);
    if open_here.iter().any(|&index| windows[index].active) {
        // The front one last, so that no other one of them gets the keyboard in
        // between.
        return Action::Minimize(open_here);
    }
    if !open_here.is_empty() {
        return to_front(windows, open_here, able);
    }
    // The click before may have minimized these. Those that are open elsewhere
    // do not keep them from coming back.
    let here = having(&|window| window.here);
    if !here.is_empty() {
        return to_front(windows, here, able);
    }
    to_front(windows, having(&|window| !window.minimized), able)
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

    /// With `click_shows_windows` off.
    fn turns(windows: &[Window], able: Able) -> Action {
        action(windows, able, false)
    }

    /// With `click_shows_windows` on.
    fn together(windows: &[Window], able: Able) -> Action {
        action(windows, able, true)
    }

    fn minimize<const N: usize>(order: [usize; N]) -> Action {
        Action::Minimize(order.to_vec())
    }

    #[test]
    fn all_windows_are_minimized_together_and_come_back() {
        assert_eq!(together(&windows("ooa"), KWIN), minimize([0, 1, 2]));
        assert_eq!(together(&windows("aoo"), KWIN), minimize([0, 1, 2]));
        assert_eq!(together(&windows("aa"), KWIN), minimize([0, 1]));
        assert_eq!(together(&windows("a"), KWIN), minimize([0]));
        assert_eq!(together(&windows("moa"), KWIN), minimize([1, 2]));
        assert_eq!(together(&windows("mmm"), KWIN), activate([0, 1, 2]));
    }

    #[test]
    fn together_an_app_behind_comes_to_the_front_as_ever() {
        for text in ["o", "ooo", "moo", "oOoO", "OO"] {
            let windows = windows(text);
            assert_eq!(together(&windows, KWIN), turns(&windows, KWIN), "{text}");
        }
    }

    #[test]
    fn windows_take_turns_where_not_all_could_be_brought_back() {
        let unknown = Able {
            minimize: true,
            desktops: false,
        };
        for able in [SWAY, unknown] {
            for text in ["a", "oa", "ooa", "aoo", "moma", "mm", "oo"] {
                let windows = windows(text);
                assert_eq!(together(&windows, able), turns(&windows, able), "{text}");
            }
        }
    }

    #[test]
    fn only_the_windows_on_this_desktop_are_minimized() {
        assert_eq!(together(&windows("OoOa"), KWIN), minimize([1, 3]));
        // And come back, though others are open elsewhere.
        assert_eq!(together(&windows("OmOm"), KWIN), activate([1, 3]));
        assert_eq!(together(&windows("mMm"), KWIN), activate([0, 2]));
        // None is here: the open one comes first.
        assert_eq!(together(&windows("OM"), KWIN), activate([0]));
        // For a moment the active one may be on the desktop that was left, or
        // somebody else works there.
        assert_eq!(together(&windows("ooA"), KWIN), activate([0, 1]));
        assert_eq!(together(&windows("OoA"), KWIN), activate([1]));
        assert_eq!(together(&windows("A"), KWIN), activate([0]));
        assert_eq!(together(&windows("AO"), KWIN), activate([1]));
    }

    #[test]
    fn dialogs_are_minimized_with_their_windows() {
        let one = with_dialogs("ooa", &[(2, 0)]);
        assert_eq!(together(&one, KWIN), minimize([0, 1, 2]));
        // Only what the next click brings back.
        let away = with_dialogs("oOa", &[(1, 0)]);
        assert_eq!(together(&away, KWIN), minimize([0, 2]));
        let parent = with_dialogs("Oa", &[(1, 0)]);
        assert_eq!(together(&parent, KWIN), minimize([1]));
        let active = with_dialogs("oA", &[(1, 0)]);
        assert_eq!(together(&active, KWIN), activate([0]));
        let open = with_dialogs("moa", &[(1, 0)]);
        assert_eq!(together(&open, KWIN), minimize([1, 2]));
    }

    #[test]
    fn an_app_behind_comes_to_the_front_with_all_its_windows() {
        assert_eq!(turns(&windows("o"), KWIN), activate([0]));
        assert_eq!(turns(&windows("ooo"), KWIN), activate([0, 1, 2]));
        // Without word of the workspaces only the last one.
        assert_eq!(turns(&windows("ooo"), SWAY), activate([2]));
    }

    #[test]
    fn the_only_window_in_front_is_minimized() {
        assert_eq!(turns(&windows("a"), KWIN), Action::Minimize(vec![0]));
        assert_eq!(turns(&windows("a"), SWAY), Action::Nothing);
    }

    #[test]
    fn several_windows_take_turns_from_the_back() {
        for able in [KWIN, SWAY] {
            assert_eq!(turns(&windows("ooa"), able), activate([0]));
            assert_eq!(turns(&windows("oa"), able), activate([0]));
            // The active one is kept below, or the order is not the newest.
            assert_eq!(turns(&windows("aoo"), able), activate([1]));
            // Two people at one computer, each with a window.
            assert_eq!(turns(&windows("aa"), able), activate([0]));
        }
    }

    #[test]
    fn minimized_windows_stay_so_while_another_is_open() {
        assert_eq!(turns(&windows("moo"), KWIN), activate([1, 2]));
        assert_eq!(turns(&windows("omm"), SWAY), activate([0]));
        assert_eq!(turns(&windows("mam"), KWIN), Action::Minimize(vec![1]));
        assert_eq!(turns(&windows("moma"), KWIN), activate([1]));
    }

    #[test]
    fn windows_that_are_all_minimized_come_back() {
        assert_eq!(turns(&windows("mm"), KWIN), activate([0, 1]));
        assert_eq!(turns(&windows("mm"), SWAY), activate([1]));
        // Some compositors leave the last one active.
        let mut windows = windows("m");
        windows[0].active = true;
        assert_eq!(turns(&windows, KWIN), activate([0]));
    }

    #[test]
    fn windows_on_this_desktop_come_first() {
        assert_eq!(turns(&windows("oOoO"), KWIN), activate([0, 2]));
        assert_eq!(turns(&windows("OO"), KWIN), activate([1]));
        // One that is minimized here does not keep the open one away.
        assert_eq!(turns(&windows("Om"), KWIN), activate([0]));
        assert_eq!(turns(&windows("mM"), KWIN), activate([0]));
        assert_eq!(turns(&windows("MM"), KWIN), activate([1]));
        // Taking turns goes there.
        assert_eq!(turns(&windows("Oa"), KWIN), activate([0]));
    }

    #[test]
    fn a_window_and_its_dialogs_are_one() {
        let dialog = with_dialogs("oa", &[(1, 0)]);
        assert_eq!(turns(&dialog, KWIN), Action::Minimize(vec![0, 1]));
        assert_eq!(turns(&dialog, SWAY), Action::Nothing);
        // The dialog of a dialog, whose window is in front.
        let two = with_dialogs("oao", &[(2, 0), (0, 1)]);
        assert_eq!(turns(&two, KWIN), Action::Minimize(vec![0, 1, 2]));
        // From a window with a dialog to another one.
        let away = with_dialogs("ooa", &[(2, 1)]);
        assert_eq!(turns(&away, KWIN), activate([0]));
        // And back to it.
        let more = with_dialogs("ooa", &[(1, 0)]);
        assert_eq!(turns(&more, KWIN), activate([0, 1]));
        assert_eq!(turns(&more, SWAY), activate([1]));
        // The dialog is open though its window is not.
        let half = with_dialogs("mo", &[(1, 0)]);
        assert_eq!(turns(&half, KWIN), activate([1]));
    }

    #[test]
    fn parents_in_a_circle_come_to_an_end() {
        let circle = with_dialogs("oa", &[(0, 1), (1, 0)]);
        assert_eq!(turns(&circle, KWIN), Action::Minimize(vec![0, 1]));
        let beside = with_dialogs("ooao", &[(1, 2), (2, 1), (3, 2)]);
        assert_eq!(turns(&beside, KWIN), activate([0]));
        let itself = with_dialogs("a", &[(0, 0)]);
        assert_eq!(turns(&itself, KWIN), Action::Minimize(vec![0]));
        let nowhere = with_dialogs("a", &[(0, 7)]);
        assert_eq!(turns(&nowhere, KWIN), Action::Minimize(vec![0]));
        let both = with_dialogs("oa", &[(0, 7), (1, 0)]);
        assert_eq!(turns(&both, KWIN), Action::Minimize(vec![0, 1]));
    }

    #[test]
    fn without_windows_there_is_nothing_to_do() {
        assert_eq!(turns(&[], KWIN), Action::Nothing);
        assert_eq!(together(&[], KWIN), Action::Nothing);
    }
}
