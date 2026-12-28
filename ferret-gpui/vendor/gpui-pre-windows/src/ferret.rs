//! Ferret patch (not upstream GPUI): what the app needs of the platform layer beyond GPUI's own
//! API: start-up timing, frame timing, presenting a frame again after a video frame was copied
//! into it, and what a drag's source allows. The graphics device and the image atlas are in
//! `gpui_d3d11` (its ferret.rs); the app reaches both through here. UI thread only.

use std::ffi::c_void;

pub use gpui_d3d11::ferret::{copy_to_image, device_generation, make_devices_early, shared_device};

/// Start-up timing: the app says where a step of the platform's start is noted (its log), and
/// the platform calls `mark` at each.
static MARK: std::sync::OnceLock<fn(&'static str)> = std::sync::OnceLock::new();

pub fn on_mark(note: fn(&'static str)) {
    let _ = MARK.set(note);
}

/// See its call in window.rs.
pub(crate) fn note_frame_size(primitives: usize) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("FERRET_GPUI_HITCH_MS").is_some()) {
        return;
    }
    thread_local! {
        static LAST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let last = LAST.with(|l| l.replace(primitives));
    if last > 200 && primitives * 4 < last {
        log::info!(target: "ferret::trace", "thin frame: {primitives} things drawn, after a frame with {last}");
    }
}

pub(crate) fn mark(step: &'static str) {
    if let Some(note) = MARK.get() {
        note(step);
    }
}

thread_local! {
    /// What the app files are dragged from allows done with them (DROPEFFECT bits), for the
    /// drag over this app's windows. GPUI's FileDropEvent doesn't carry it.
    static DROP_ALLOWED: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

pub(crate) fn note_drop_allowed(effects: u32) {
    DROP_ALLOWED.with(|c| c.set(effects));
}

/// The app the files are dragged from lets them be moved. Explorer does; many apps (mail,
/// browsers, editors) only offer a copy, and moving their file away would take it from them.
pub fn drop_allows_move() -> bool {
    DROP_ALLOWED.with(|c| c.get() & windows::Win32::System::Ole::DROPEFFECT_MOVE.0 != 0)
}

/// Tests (the `devicelost` script step): the vsync thread treats the GPU device as lost, as after
/// a driver reset, so the recovery runs for real: new devices, atlas and swap chains, and every
/// window drawn again from scratch.
pub fn simulate_device_lost() {
    gpui_d3d11::ferret::simulate_device_lost();
    crate::wake_vsync_thread();
}

thread_local! {
    /// Benchmarks: see `frame_stats`.
    static STATS: std::cell::Cell<[u64; 6]> = const { std::cell::Cell::new([0; 6]) };
}

pub(crate) const STAT_FRAMES: usize = 0;
pub(crate) const STAT_FRAME_NS: usize = 1;
pub(crate) const STAT_DRAWS: usize = 2;
pub(crate) const STAT_DRAW_NS: usize = 3;
pub(crate) const STAT_PRIMITIVES: usize = 4;
pub(crate) const STAT_DRAWN_FRAME_NS: usize = 5;

pub(crate) fn add_stat(i: usize, v: u64) {
    STATS.with(|s| {
        let mut a = s.get();
        a[i] = if i == STAT_PRIMITIVES { v } else { a[i] + v };
        s.set(a)
    });
}

/// Benchmarks: frames GPUI was asked for (WM_PAINT), UI-thread time in them (ns), scenes drawn,
/// time encoding and presenting those (ns), the last scene's primitive count, and the UI-thread
/// time of the frames that drew (ns).
pub fn frame_stats() -> [u64; 6] {
    STATS.with(|s| s.get())
}

/// Shows the window's last frame again at the next display refresh, after `copy_to_image`
/// changed an image's pixels and nothing else changed. GPUI presents the scene it already has, so
/// this costs an encode and a present (about 0.1 ms) instead of drawing the window's views again.
pub fn present_again(hwnd: isize) {
    let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut c_void);
    if let Some(inner) = crate::window::window_from_hwnd(hwnd) {
        inner.state.present_wanted.set(true);
        inner.state.frame_demand.want();
    }
}
