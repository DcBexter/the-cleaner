//! Where the window opens. eframe centres it on the whole screen and knows neither the taskbar nor the title bar, so on
//! a small screen the buttons at its lower edge would lie behind the taskbar.

use eframe::egui::{Pos2, Rect, Vec2, ViewportBuilder, pos2, vec2};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};

/// Makes the window as small as the primary screen needs it, and puts it into the middle of what the taskbar leaves.
pub fn fit(window: ViewportBuilder) -> ViewportBuilder {
    let (Some(size), Some((room, frame))) = (window.inner_size, room()) else { return window };
    let (at, size) = inside(size, room, frame);
    let least = window.min_inner_size.unwrap_or_default().min(size);
    window.with_position(at).with_inner_size(size).with_min_inner_size(least)
}

/// The upper left corner of the window with its frame, and the size without it.
fn inside(size: Vec2, room: Rect, frame: Vec2) -> (Pos2, Vec2) {
    let size = size.min(room.size() - frame).max(vec2(1.0, 1.0));
    (room.center() - (size + frame) / 2.0, size)
}

/// The primary screen without the taskbar, and how much larger than its content a window is. Both in points.
fn room() -> Option<(Rect, Vec2)> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (0, 0);
    let mut frame = RECT::default();
    // SAFETY: Every pointer leads to a variable here that outlives the call, and `cbSize` says how large `info` is.
    // MONITOR_DEFAULTTOPRIMARY always gives a screen, and one that is gone meanwhile only makes the calls fail.
    unsafe {
        let screen = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(screen, &mut info).ok().ok()?;
        GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).ok()?;
        AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE::default(), dpi).ok()?;
    }
    let points = |pixels: i32| pixels as f32 * 96.0 / dpi as f32;
    let rect =
        |r: RECT| Rect::from_min_max(pos2(points(r.left), points(r.top)), pos2(points(r.right), points(r.bottom)));
    let room = rect(info.rcWork);
    (dpi > 0 && room.is_positive()).then(|| (room, rect(frame).size()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_window_is_above_the_taskbar() {
        let frame = vec2(16.0, 39.0);
        // Full HD at 150 %, a small notebook, and one where not even the smallest window fits
        for (width, height) in [(1280.0, 720.0), (1366.0, 768.0), (911.0, 512.0)] {
            let room = Rect::from_min_size(Pos2::ZERO, vec2(width, height - 48.0));
            let (at, size) = inside(vec2(1060.0, 700.0), room, frame);
            let all = Rect::from_min_size(at, size + frame);
            assert!(room.expand(0.1).contains_rect(all), "{all:?} on {width} x {height}");
            assert!((all.center() - room.center()).length() < 0.1);
        }
        // Where there is room it stays as large as it was meant. The taskbar may be on the left as well.
        let room = Rect::from_min_max(pos2(62.0, 0.0), pos2(1920.0, 1080.0));
        let (at, size) = inside(vec2(1060.0, 700.0), room, frame);
        assert_eq!((at, size), (pos2(453.0, 170.5), vec2(1060.0, 700.0)));
    }

    #[test]
    fn a_window_too_large_for_this_screen_gets_smaller() {
        let (room, frame) = room().expect("a screen");
        assert!(frame.y > 20.0 && frame.y < 80.0, "{frame}");
        let window = fit(ViewportBuilder::default().with_inner_size([9e3, 9e3]).with_min_inner_size([8e3, 8e3]));
        let size = window.inner_size.unwrap();
        assert_eq!(window.min_inner_size, Some(size));
        let all = Rect::from_min_size(window.position.unwrap(), size + frame);
        assert!(room.expand(0.1).contains_rect(all), "{all:?} in {room:?}");
    }
}
