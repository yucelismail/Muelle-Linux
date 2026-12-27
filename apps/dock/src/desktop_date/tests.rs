use super::*;

const SCREEN: RECT = RECT {
    left: -1920,
    top: 0,
    right: 0,
    bottom: 1080,
};

fn at(x: u32, y: u32) -> DesktopDatePlace {
    DesktopDatePlace {
        x,
        y,
        monitor: None,
    }
}

#[test]
fn it_goes_back_to_where_it_was_dropped() {
    let (size, margin) = ((600, 200), 24);
    for align in [DateAlign::Left, DateAlign::Center, DateAlign::Right] {
        for (x, y) in [(-1700, 90), (-1001, 433), (-640, 700)] {
            let rect = RECT {
                left: x,
                top: y,
                right: x + size.0,
                bottom: y + size.1,
            };
            let place = place_of(rect, align, SCREEN, margin);
            let (left, top) = corner(&place, align, SCREEN, size, margin);
            assert!((left - x).abs() <= 1 && (top - y).abs() <= 1, "{align:?}");
        }
    }
}

#[test]
fn the_text_never_leaves_its_display() {
    let (size, margin) = ((600, 200), 24);
    for (x, y) in [(0, 0), (10_000, 10_000)] {
        let (left, top) = corner(&at(x, y), DateAlign::Center, SCREEN, size, margin);
        assert!(left + margin >= SCREEN.left && left + size.0 - margin <= SCREEN.right);
        assert!(top + margin >= SCREEN.top && top + size.1 - margin <= SCREEN.bottom);
    }
    // Wider than the display: its start shows.
    let wide = corner(
        &at(5_000, 0),
        DateAlign::Center,
        SCREEN,
        (4_000, 200),
        margin,
    );
    assert_eq!(wide.0, SCREEN.left - margin);
}

mod native {
    use super::*;
    use anyhow::Context;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SendMessageW,
    };

    fn pump(milliseconds: u128) {
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < milliseconds {
            let mut message = MSG::default();
            // SAFETY: This test thread's own messages.
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "Shows its own window under every other one for a moment; reads the wallpaper"]
    fn native_date_stands_between_the_desktop_and_the_windows() -> Result<()> {
        // SAFETY: A private dispatcher on this test thread.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let Some(monitor) = system::primary_monitor() else {
            return Ok(());
        };
        let mut settings = DesktopDate::default();
        if let Ok(file) = std::env::var("MUELLE_DATE_FONT") {
            (settings.font, settings.font_file) = (DateFont::File, Some(file));
        }
        let place = DesktopDatePlace::default();
        let started = std::time::Instant::now();
        let mut widget = Widget::new(&gfx, false)?;
        widget.show(&gfx, &settings, &place, &monitor, monitor.scale)?;
        eprintln!("shown in {:?}, {:?}", started.elapsed(), widget.size);
        assert!(widget.own.as_ref().is_none_or(|(_, face)| face.is_some()));
        for day in ["SATURDAY", "MIÉRCOLES", "DONNERSTAG", "TERÇA-FEIRA"] {
            assert!(widget.display.covers(day), "{day}");
        }
        assert!(!widget.display.covers("СУББОТА") && widget.plain.covers("СУББОТА"));
        assert!(widget.above_desktop());
        assert!(!tracker::is_topmost(widget.hwnd.0 as isize));
        widget.read_wallpaper(&monitor);
        pump(700);
        widget.take_sample();
        eprintln!(
            "{:?} -> {:?}",
            widget.sample,
            date::choose(&settings, widget.sample)
        );
        assert!(widget.sample.is_some());
        let started = std::time::Instant::now();
        widget.show(&gfx, &settings, &place, &monitor, monitor.scale)?;
        eprintln!("nothing new: {:?}", started.elapsed());

        // Dragged by messages, not by the user's mouse.
        let at = |x: i32, y: i32| LPARAM(((y << 16) | (x & 0xffff)) as isize);
        let rect = |widget: &Widget| {
            let mut rect = RECT::default();
            // SAFETY: Our own live window.
            unsafe { GetWindowRect(widget.hwnd, &mut rect) }.map(|()| rect)
        };
        let before = rect(&widget)?;
        // SAFETY: Synchronous messages to our own window, on its thread.
        unsafe {
            SendMessageW(widget.hwnd, WM_LBUTTONDOWN, None, Some(at(60, 60)));
            SendMessageW(widget.hwnd, WM_MOUSEMOVE, None, Some(at(62, 61)));
            assert_eq!(rect(&widget)?, before, "a click moved it");
            SendMessageW(widget.hwnd, WM_MOUSEMOVE, None, Some(at(140, 110)));
            // It is under the pointer again, which has not moved since.
            SendMessageW(widget.hwnd, WM_MOUSEMOVE, None, Some(at(60, 60)));
            SendMessageW(widget.hwnd, WM_LBUTTONUP, None, Some(at(60, 60)));
        }
        let after = rect(&widget)?;
        assert_eq!((after.left - before.left, after.top - before.top), (80, 50));
        let (place, _) = widget.dropped(settings.align).context("no display")?;
        assert!(place.x > 5_000 && place.y > 2_400, "{place:?}");
        widget.show(&gfx, &settings, &place, &monitor, monitor.scale)?;
        let again = rect(&widget)?;
        assert!((again.left - after.left).abs() <= 1 && (again.top - after.top).abs() <= 1);
        Ok(())
    }
}
