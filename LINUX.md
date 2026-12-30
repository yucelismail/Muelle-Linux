# To everyone who uses Linux: help us build Muelle

Hello,

Muelle is a light, macOS-inspired dock for Windows. We are bringing it to
Linux, as a native Wayland program and not as a copy that runs through Wine.
The work happens in the open, on this branch, `linux-port`.

We have come far enough to show it, and not so far that the big decisions are
all behind us. There are more desktops, graphics cards, screens and icon themes
out there than we could ever try ourselves. So this is an invitation: **come
and build it with us.**

## Where we are

**It is not ready to be your dock yet.** You can start, switch, pin and group
apps with the mouse, but there is no Settings app: all else is changed in a
file. It does not start by itself when you sign in, and Plasma's own panel stays
where it is. There is no package and no release date.

What works today:

- a dock on the left, bottom or right edge, sharp at fractional scales, on all
  displays or on one: that of the settings (`dockMonitor`, a name such as
  `DP-1`), or in KDE the main one;
- the four glass materials, with blur where the compositor offers it;
- light and dark, high contrast and the icon theme, followed live;
- the icons of your pinned and open apps, from your icon theme, with a dot for
  those that are open, on every display or only on the one where the app is
  (`dockApps`);
- a click to start an app, switch to it or, in KDE, minimize it, and the middle
  button for one more window;
- a menu on the right button, with the windows of the app, a new window, "Keep in
  Dock" and "Quit";
- the windows of an app beside its icon while the pointer rests there, for now by
  their titles: a click on one switches to it, and its button closes it;
- dragging, to move an app, to pin an open one, and to make a group by dropping
  one app on another; a click unfolds the group;
- apps that are installed or removed come and go without a new start;
- icons that grow smoothly under the pointer, with the name of the app above;
- a dock that hides, and comes when the pointer rests at the edge (`autoHide`),
  or only while a window is where the dock is (`smartHide`, as a new dock does);
  it also comes for a moment when an app asks for attention or a window is
  minimized;
- no CPU use and no wake-ups while nothing happens.

We test it in a headless Sway on every change, and have tried it by hand in a
real session of KDE Plasma 6.6, on one laptop, with one display and with two.
Hyprland has only run inside of another session so far. Everything else is
waiting for you.

## Where we are going

| Step | What it brings | State |
| --- | --- | --- |
| Foundations | Shared code that builds and is tested on both systems | Done |
| The dock you see | Glass, theme, magnification, icons, labels | Done; a comparison with the Windows dock is left |
| Live apps | Start, switch and minimize apps; running dots; menus, pins and groups | Built; a full working day in KDE is the last test |
| Living on your desktop | Auto-hide, on each display only its own open apps, start at sign-in, a safe way back | The dock can hide, and each display can have its own apps; the rest is next |
| Beta | Settings, files dropped on apps, the Trash, packages | Planned |
| After the beta | Menu bar, window previews, search, widgets, more desktops | Planned |

KDE Plasma 6 on Wayland comes first, then Hyprland, Sway, niri, COSMIC and
similar desktops. GNOME needs an extension of its own and comes after the beta;
a community extension offered in
[#232](https://github.com/crafter-station/Muelle/issues/232) may be there
earlier.
The whole plan, with the reasons for each decision and what we measured, is in
[plan-linux.md](plan-linux.md). It is open to discussion.

## How you can help

You do not have to write Rust.

- **Try it and tell us what breaks.** A wrong icon, a blurry edge or a dock in
  the wrong place is worth a report. So is "it works", with the name of your
  desktop.
- **Tell us about your setup.** Several displays, unusual scales, less common
  desktops and icon themes are what we lack most.
- **Write code.** Next is the life on your desktop: the start at sign-in, one
  dock at a time, and Plasma's panel, which gives way and always comes back.
- **Know GNOME Shell extensions, packaging or accessibility?** We will need you,
  and early advice saves us from mistakes.
- **Question the plan.** If you know a better way, say so.

## Try it

You need [Rust](https://rustup.rs), a C compiler, `sway` and a Wayland session.
This opens the dock in a window of its own and leaves your panel and your
settings alone:

```bash
git clone --branch linux-port https://github.com/crafter-station/Muelle.git
cd Muelle
scripts/linux/dev.sh
```

The first start pins a browser, a file manager and a terminal, if they are
installed. For others, stop it, put their desktop file names in
`target/linux-dev/config/muelle/config.json`, then start it again:

```json
{ "pinned": ["org.kde.dolphin.desktop", "firefox.desktop"] }
```

The names are those of the files in `/usr/share/applications`. You can also open
an app and drag it among the pinned ones, or choose "Keep in Dock" in its menu.
Press Ctrl+C in the terminal to stop.

## Report a problem

[Open an issue](https://github.com/crafter-station/Muelle/issues/new) with
"Linux:" at the start of the title, and tell us:

- what you did, what you expected and what happened, with a screenshot if it
  can be seen;
- your distribution, your desktop and its version;
- your displays and their scales;
- the end of the log, `target/linux-dev/state/muelle/muelle.log`. Read it first
  and remove anything personal.

If you think you found a security problem, please do not put the details in a
public issue. Ask there for a way to reach us in private.

## Send a change

1. For anything larger than a small fix, leave a comment in
   [#232](https://github.com/crafter-station/Muelle/issues/232) first, so that
   two people do not do the same work.
2. Open the pull request against **`linux-port`**, not `main`.
3. Windows must keep working as it does. Code for one system goes behind
   `cfg`, and the checks run on both.
4. Run these before you send it:

```bash
cargo fmt --all --check
cargo clippy -p muelle-linux -p muelle-wayland -p muelle-desktop -p muelle-xdg --all-targets -- -D warnings
cargo test -p muelle-linux -p muelle-wayland -p muelle-desktop -p muelle-xdg
```

The CI checks the shared crates too, and runs the `scripts/linux/test-*.sh`,
which look at the dock on a screen of their own. It has no KWin: if you change
what they test, run `test-minimize.sh`, `test-effect.sh` and `test-display.sh`
yourself, and those that take `kwin` as their argument, such as
`test-menu.sh kwin`.

[CONTRIBUTING.md](CONTRIBUTING.md) has the rest. A first contribution does not
have to be perfect; we will finish it together.

Questions and ideas are welcome in
[#232](https://github.com/crafter-station/Muelle/issues/232). Thank you for
reading, for trying it and for every bug you find.

*The people working on Muelle for Linux*
