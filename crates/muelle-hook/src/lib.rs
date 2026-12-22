//! The genie's minimize hook (issue #249): a `WH_CBT` hook procedure that the
//! dock installs for the whole desktop while the genie is on.
//!
//! With the genie on, a window's own minimize animation is off, so it
//! vanishes the instant it minimizes, and every other notice of a minimize
//! (`EVENT_SYSTEM_MINIMIZESTART`, the shell hook) comes after that. Until the
//! dock's stand-in shows, the desktop shows: a flash. `HCBT_MINMAX` is the one
//! notice that comes first, inside `ShowWindow` in the minimizing program and
//! before the window is hidden, which is why this runs there.
//!
//! It only asks the dock and waits for its answer, at most
//! [`TIMEOUT_MS`]: the dock puts the stand-in up, waits for it to reach the
//! screen and returns, and only then does Windows hide the window.
//!
//! Windows loads this DLL into every 64-bit program on the desktop that it
//! may (not into elevated ones); for 32-bit programs it calls the procedure
//! in the dock instead, on the thread that installed it. It must never panic:
//! a panic would end the program it runs in. So it allocates nothing and
//! calls nothing that can fail but Win32, whose errors it ignores.
//!
//! Games are left out (#306): many run an anti-cheat that unloads modules
//! the game did not load itself, and Windows, which still counts the hook as
//! loaded there, then calls into a module that is gone and crashes the game
//! as it closes its windows. `DllMain` refuses to load into a program
//! installed by a game launcher, and Windows does not load a hook module
//! that refuses. Their minimizes still fly, from the minimize event.

#![cfg(windows)]

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleFileNameW,
        UI::WindowsAndMessaging::{
            CallNextHookEx, FindWindowW, GA_ROOT, GetAncestor, GetWindowThreadProcessId,
            HCBT_MINMAX, IsIconic, IsWindowVisible, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
            SMTO_NORMAL, SW_FORCEMINIMIZE, SW_MINIMIZE, SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE,
            SendMessageTimeoutW,
        },
    },
    core::{BOOL, PCWSTR, w},
};

/// The folders game launchers install games into (Steam, Epic, Riot, Xbox,
/// EA, Ubisoft, GOG, Rockstar), lowercase.
const GAME_FOLDERS: [&str; 8] = [
    r"\steamapps\common\",
    r"\epic games\",
    r"\riot games\",
    r"\xboxgames\",
    r"\ea games\",
    r"\ubisoft game launcher\games\",
    r"\gog galaxy\games\",
    r"\rockstar games\",
];

/// The dock's control window: `muelle_shell::dock_link::DOCK_WINDOW_CLASS`.
const DOCK_WINDOW_CLASS: PCWSTR = w!("MuelleWindow");
/// The message the dock waits for: `muelle::minimize_hook::MESSAGE`.
const PRE_MINIMIZE: PCWSTR = w!("Muelle.PreMinimize");
/// The longest a minimize waits for the dock. A busy dock gives up the
/// stand-in, never the minimize; a hung one is skipped at once.
const TIMEOUT_MS: u32 = 150;

/// Loads into every program but games: see the module notes.
///
/// # Safety
///
/// Called by the loader, under its lock: it reads the program's path and
/// nothing else.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(_: HINSTANCE, reason: u32, _: *mut c_void) -> BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason != DLL_PROCESS_ATTACH {
        return true.into();
    }
    let mut path = [0u16; 1024];
    // SAFETY: Writes at most the buffer's length; `None` is this program.
    let length = unsafe { GetModuleFileNameW(None, &mut path) } as usize;
    (!is_game(&path[..length.min(path.len())])).into()
}

/// Whether `path` (a program's, UTF-16) is inside a game launcher's library.
fn is_game(path: &[u16]) -> bool {
    GAME_FOLDERS.iter().any(|folder| {
        let folder = folder.as_bytes();
        path.windows(folder.len()).any(|part| {
            part.iter()
                .zip(folder)
                .all(|(&unit, &byte)| lowercase(unit) == u16::from(byte))
        })
    })
}

fn lowercase(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
        unit + 32
    } else {
        unit
    }
}

/// The `WH_CBT` hook procedure.
///
/// # Safety
///
/// Called by Windows as a hook procedure, with the arguments it documents.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn muelle_cbt_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // `lParam`'s low word is the `SW_` command, `wParam` the window.
    if u32::try_from(code) == Ok(HCBT_MINMAX) && minimizes((l.0 & 0xFFFF) as i32) {
        // SAFETY: A window handle from Windows; every call tolerates a stale one.
        unsafe { tell_dock(HWND(w.0 as *mut _)) };
    }
    // SAFETY: Passes the call on unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn minimizes(command: i32) -> bool {
    [
        SW_MINIMIZE,
        SW_SHOWMINIMIZED,
        SW_SHOWMINNOACTIVE,
        SW_FORCEMINIMIZE,
    ]
    .iter()
    .any(|minimize| minimize.0 == command)
}

/// Waits while the dock puts up `window`'s stand-in.
unsafe fn tell_dock(window: HWND) {
    // SAFETY: Read-only window queries and one bounded message.
    unsafe {
        // Only an app window on screen can flash.
        if GetAncestor(window, GA_ROOT) != window
            || IsIconic(window).as_bool()
            || !IsWindowVisible(window).as_bool()
        {
            return;
        }
        let Ok(dock) = FindWindowW(DOCK_WINDOW_CLASS, PCWSTR::null()) else {
            return;
        };
        let (mut dock_process, mut process) = (0, 0);
        GetWindowThreadProcessId(dock, Some(&raw mut dock_process));
        GetWindowThreadProcessId(window, Some(&raw mut process));
        // The dock's own windows never fly.
        if dock_process == 0 || dock_process == process {
            return;
        }
        let message = RegisterWindowMessageW(PRE_MINIMIZE);
        if message == 0 {
            return;
        }
        // `SMTO_NORMAL`: the program goes on answering messages sent to it
        // meanwhile, as with any `SendMessage`, so the dock may ask it things.
        let _ = SendMessageTimeoutW(
            dock,
            message,
            WPARAM(window.0 as usize),
            LPARAM(0),
            SMTO_NORMAL | SMTO_ABORTIFHUNG,
            TIMEOUT_MS,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_RESTORE, SW_SHOWNORMAL};

    fn utf16(path: &str) -> Vec<u16> {
        path.encode_utf16().collect()
    }

    #[test]
    fn games_from_launcher_libraries_are_left_out() {
        for game in [
            r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
            r"D:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
            r"C:\Program Files\Epic Games\Fortnite\FortniteGame\Binaries\Win64\FortniteClient-Win64-Shipping.exe",
            r"C:\XboxGames\Forza Horizon 5\Content\ForzaHorizon5.exe",
            r"C:\Program Files\EA Games\Apex\r5apex.exe",
        ] {
            assert!(is_game(&utf16(game)), "{game}");
        }
        for app in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Windows\explorer.exe",
            r"C:\Program Files (x86)\Steam\steam.exe",
            r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe",
        ] {
            assert!(!is_game(&utf16(app)), "{app}");
        }
    }

    #[test]
    fn only_minimize_commands_ask_the_dock() {
        assert!(minimizes(SW_MINIMIZE.0));
        assert!(minimizes(SW_SHOWMINNOACTIVE.0));
        assert!(minimizes(SW_FORCEMINIMIZE.0));
        assert!(!minimizes(SW_RESTORE.0));
        assert!(!minimizes(SW_SHOWNORMAL.0));
        assert!(!minimizes(SW_HIDE.0));
    }
}
