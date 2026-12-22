//! Desktop icons stay on their own display when Muelle changes the work area.
//!
//! Reserving the menu bar and the Dock, and giving the taskbar back, change
//! the space Windows leaves for desktop icons. Icons that no longer fit are
//! moved by Explorer to the first free spot it finds, often on another
//! display (#292). Before the first change of a burst, [`hold`] notes where
//! every icon is; once the work area has been quiet for a moment, the icons
//! Explorer moved to another display go back to the nearest free spot on
//! their own. Icons Explorer kept on their display (a row moved up, as Windows
//! does with one display) are left alone, and so is a desktop that arranges
//! itself.
//!
//! Only the documented Shell view interfaces are used (`IShellWindows`,
//! `IFolderView`), nothing runs inside Explorer, and nothing runs between
//! changes.

use std::{
    sync::{Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::MapWindowPoints,
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IServiceProvider,
            },
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Shell::{
                CSIDL_DESKTOP, Common::ITEMIDLIST, FWF_AUTOARRANGE, IEnumIDList, IFolderView2,
                ILGetSize, IShellBrowser, IShellWindows, SID_STopLevelBrowser, SVGIO_ALLVIEW,
                SVSI_POSITIONITEM, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
            },
            WindowsAndMessaging::{
                FindWindowExW, GetShellWindow, GetSystemMetrics, SM_SHUTTINGDOWN,
            },
        },
    },
    core::{Interface, w},
};

/// How long the work area stays unchanged before icons are put back:
/// Explorer moves them a moment after each change, and Muelle makes several
/// changes in a row (taskbar, menu bar, Dock).
const SETTLE: Duration = Duration::from_millis(700);
/// The longest a work-area change waits for the icon positions. Past it
/// (Explorer busy or restarting) the change goes ahead without them.
const READ_LIMIT: Duration = Duration::from_millis(400);
/// The longest quitting waits for the icons to be put back.
const FINISH_LIMIT: Duration = Duration::from_secs(3);

/// A desktop item and its position in screen pixels (top-left of its cell).
#[derive(Clone, Debug, PartialEq)]
struct Icon {
    /// The item's ID list, stable for the item while Explorer runs.
    id: Vec<u8>,
    at: POINT,
}

struct Hold {
    /// Where the icons were before the first change of the burst.
    before: Option<Vec<Icon>>,
    /// When the work area counts as settled.
    until: Option<Instant>,
    /// A thread is waiting to put the icons back.
    running: bool,
}

static STATE: Mutex<Hold> = Mutex::new(Hold {
    before: None,
    until: None,
    running: false,
});
static SETTLED: Condvar = Condvar::new();

/// Call right before Muelle changes the work area. The first call of a burst
/// notes where the desktop icons are (cross-process, bounded by
/// `READ_LIMIT`); every call pushes back the moment they are put back.
pub fn hold() {
    if shutting_down() {
        return;
    }
    let Ok(mut state) = STATE.lock() else {
        return;
    };
    state.until = Some(Instant::now() + SETTLE);
    if state.before.is_some() {
        return;
    }
    // An empty desktop counts too, so the rest of the burst reads nothing.
    let Some(icons) = read_with_limit() else {
        return;
    };
    state.before = Some(icons);
    if !state.running {
        state.running = thread::Builder::new()
            .name("iconos del escritorio".into())
            .spawn(put_back_when_settled)
            .is_ok();
    }
}

/// Waits, briefly, for icons moved by the last work-area change to be put
/// back. For a process about to exit, whose threads would die with it.
pub fn finish() {
    if shutting_down() {
        return;
    }
    if let Ok(state) = STATE.lock() {
        let _ = SETTLED.wait_timeout_while(state, FINISH_LIMIT, |state| state.running);
    }
}

fn shutting_down() -> bool {
    // SAFETY: Read-only system query.
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// Reads the icons on a thread of its own, so a caller on a UI thread neither
/// pumps messages during the cross-process calls nor waits on a hung Explorer.
fn read_with_limit() -> Option<Vec<Icon>> {
    let (send, receive) = mpsc::channel();
    thread::Builder::new()
        .name("iconos del escritorio".into())
        .spawn(move || {
            let _com = Mta::enter();
            let _ = send.send(Desktop::open().map(|desktop| desktop.icons()));
        })
        .ok()?;
    receive.recv_timeout(READ_LIMIT).ok().flatten()
}

fn put_back_when_settled() {
    let _com = Mta::enter();
    let Ok(mut state) = STATE.lock() else {
        return;
    };
    loop {
        let now = Instant::now();
        if let Some(until) = state.until.filter(|&until| until > now) {
            state = match SETTLED.wait_timeout(state, until - now) {
                Ok((state, _)) => state,
                Err(_) => return,
            };
            continue;
        }
        let Some(before) = state.before.take() else {
            break;
        };
        state.until = None;
        drop(state);
        if !before.is_empty()
            && let Some(desktop) = Desktop::open()
        {
            desktop.put_back(&before);
        }
        state = match STATE.lock() {
            Ok(state) => state,
            Err(_) => return,
        };
    }
    state.running = false;
    drop(state);
    SETTLED.notify_all();
}

/// Joins the multithreaded apartment for the life of the value.
struct Mta(bool);

impl Mta {
    fn enter() -> Self {
        // SAFETY: Balanced by `Drop` on the same thread when it succeeds.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Mta {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances the successful `CoInitializeEx` in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Explorer's desktop view.
struct Desktop {
    view: IFolderView2,
    /// The list view the positions are relative to.
    list: HWND,
}

impl Desktop {
    fn open() -> Option<Self> {
        // SAFETY: COM calls on a thread in the multithreaded apartment; every
        // pointer passed lives through its synchronous call.
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
            let mut location = VARIANT::default();
            (*location.Anonymous.Anonymous).vt = VT_I4;
            (*location.Anonymous.Anonymous).Anonymous.lVal = CSIDL_DESKTOP as i32;
            let root = VARIANT::default();
            let mut window = 0;
            let found = windows
                .FindWindowSW(
                    &location,
                    &root,
                    SWC_DESKTOP,
                    &mut window,
                    SWFO_NEEDDISPATCH,
                )
                .ok()?;
            let provider: IServiceProvider = found.cast().ok()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).ok()?;
            let shell_view = browser.QueryActiveShellView().ok()?;
            Some(Self {
                view: shell_view.cast().ok()?,
                list: desktop_list()?,
            })
        }
    }

    fn icons(&self) -> Vec<Icon> {
        let mut icons = Vec::new();
        self.each_item(|id, at| {
            icons.push(Icon {
                id: id.to_vec(),
                at,
            });
            false
        });
        icons
    }

    fn put_back(&self, before: &[Icon]) {
        // SAFETY: Synchronous COM query on this thread's apartment.
        let flags = unsafe { self.view.GetCurrentFolderFlags() }.unwrap_or(0);
        if flags & FWF_AUTOARRANGE.0 as u32 != 0 {
            return;
        }
        let mut spacing = POINT::default();
        // SAFETY: `spacing` is a valid output for the synchronous call.
        if unsafe { self.view.GetSpacing(&mut spacing) }.is_err()
            || spacing.x <= 0
            || spacing.y <= 0
        {
            return;
        }
        let displays: Vec<Display> = crate::system::monitors()
            .into_iter()
            .map(|monitor| Display {
                screen: monitor.screen,
                work: RECT {
                    left: monitor.work_left,
                    top: monitor.work_top,
                    right: monitor.work_right,
                    bottom: monitor.work_bottom,
                },
            })
            .collect();
        let now = self.icons();
        let moves = plan(before, &now, &displays, spacing);
        if moves.is_empty() {
            return;
        }
        for (index, to) in &moves {
            let id = &now[*index].id;
            let target = self.screen_to_list(*to);
            self.each_item(|item, _| {
                if item != id.as_slice() {
                    return false;
                }
                let pidl = item.as_ptr().cast::<ITEMIDLIST>();
                // SAFETY: `pidl` points at the item's ID list, alive for this
                // callback; `target` lives through the synchronous call.
                let _ = unsafe {
                    self.view.SelectAndPositionItems(
                        1,
                        &pidl,
                        Some(&target),
                        SVSI_POSITIONITEM.0 as u32,
                    )
                };
                true
            });
        }
        crate::log::line(&format!(
            "iconos del escritorio devueltos a su pantalla: {}",
            moves.len()
        ));
    }

    /// Calls `visit` with each item's ID list and screen position until it
    /// returns true.
    fn each_item(&self, mut visit: impl FnMut(&[u8], POINT) -> bool) {
        // SAFETY: Synchronous COM calls; each ID list the enumerator hands
        // out is read while alive and freed once.
        unsafe {
            let Ok(items) = self.view.Items::<IEnumIDList>(SVGIO_ALLVIEW) else {
                return;
            };
            loop {
                let mut pidl = [std::ptr::null_mut::<ITEMIDLIST>()];
                if items.Next(&mut pidl, None).is_err() || pidl[0].is_null() {
                    break;
                }
                let pidl = pidl[0];
                let size = ILGetSize(Some(pidl)) as usize;
                let id = std::slice::from_raw_parts(pidl.cast::<u8>(), size);
                let done = match self.view.GetItemPosition(pidl) {
                    Ok(at) => visit(id, self.list_to_screen(at)),
                    Err(_) => false,
                };
                CoTaskMemFree(Some(pidl.cast()));
                if done {
                    break;
                }
            }
        }
    }

    fn list_to_screen(&self, point: POINT) -> POINT {
        let mut points = [point];
        // SAFETY: Maps one point from the list view to the screen.
        unsafe { MapWindowPoints(Some(self.list), None, &mut points) };
        points[0]
    }

    fn screen_to_list(&self, point: POINT) -> POINT {
        let mut points = [point];
        // SAFETY: Maps one point from the screen to the list view.
        unsafe { MapWindowPoints(None, Some(self.list), &mut points) };
        points[0]
    }
}

/// The desktop's list view. Its host is under Progman, or under a WorkerW
/// once Windows has drawn the wallpaper behind it. Found by class, as asking
/// the view for its window is a call Windows refuses across processes.
fn desktop_list() -> Option<HWND> {
    // SAFETY: Read-only window lookups.
    unsafe {
        let host = FindWindowExW(Some(GetShellWindow()), None, w!("SHELLDLL_DefView"), None)
            .ok()
            .or_else(|| {
                let mut worker = None;
                loop {
                    worker = Some(FindWindowExW(None, worker, w!("WorkerW"), None).ok()?);
                    if let Ok(host) = FindWindowExW(worker, None, w!("SHELLDLL_DefView"), None) {
                        return Some(host);
                    }
                }
            })?;
        FindWindowExW(Some(host), None, w!("SysListView32"), None).ok()
    }
}

#[derive(Clone, Copy, Debug)]
struct Display {
    screen: RECT,
    work: RECT,
}

/// The icons to move back, as indexes into `now` with their new screen
/// position: those that were on one display in `before` and are on another
/// now, each to the free grid cell nearest its old spot on its own display.
/// An icon whose display has no free cell left stays where Explorer put it.
fn plan(before: &[Icon], now: &[Icon], displays: &[Display], cell: POINT) -> Vec<(usize, POINT)> {
    let display_of = |at: POINT| {
        let middle = POINT {
            x: at.x + cell.x / 2,
            y: at.y + cell.y / 2,
        };
        displays
            .iter()
            .position(|display| inside(display.screen, middle))
    };
    let mut taken: Vec<POINT> = now.iter().map(|icon| icon.at).collect();
    let mut moves = Vec::new();
    for (index, icon) in now.iter().enumerate() {
        let Some(old) = before.iter().find(|old| old.id == icon.id) else {
            continue;
        };
        let (Some(home), Some(here)) = (display_of(old.at), display_of(icon.at)) else {
            continue;
        };
        if home == here {
            continue;
        }
        // Explorer's grid on that display now: the cells of an icon still on
        // it. Without one, the old spot keeps its own grid.
        let grid = now
            .iter()
            .map(|other| other.at)
            .find(|&at| display_of(at) == Some(home))
            .unwrap_or(old.at);
        let free = |spot: POINT| {
            taken.iter().all(|other| {
                (other.x - spot.x).abs() >= cell.x / 2 || (other.y - spot.y).abs() >= cell.y / 2
            })
        };
        if let Some(spot) = cells(grid, displays[home].work, cell)
            .filter(|&spot| free(spot))
            .min_by_key(|spot| distance(*spot, old.at))
        {
            taken[index] = spot;
            moves.push((index, spot));
        }
    }
    moves
}

/// Every cell of the grid through `grid` that fits whole inside `work`.
fn cells(grid: POINT, work: RECT, cell: POINT) -> impl Iterator<Item = POINT> {
    let first =
        |start: i32, origin: i32, size: i32| origin + (start - origin).div_euclid(size) * size;
    let left = first(work.left, grid.x, cell.x);
    let top = first(work.top, grid.y, cell.y);
    let columns = (left..work.right).step_by(cell.x as usize);
    columns
        .flat_map(move |x| {
            (top..work.bottom)
                .step_by(cell.y as usize)
                .map(move |y| POINT { x, y })
        })
        .filter(move |spot| {
            spot.x >= work.left
                && spot.y >= work.top
                && spot.x + cell.x <= work.right
                && spot.y + cell.y <= work.bottom
        })
}

fn inside(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

fn distance(a: POINT, b: POINT) -> i64 {
    let (x, y) = (i64::from(a.x - b.x), i64::from(a.y - b.y));
    x * x + y * y
}

#[cfg(test)]
mod tests;
