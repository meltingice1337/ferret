//! Ferret patch (not upstream GPUI): video without CPU copies. GPUI's Windows renderer has no
//! external surfaces (`draw_surfaces` is empty; only macOS gets them), so the app decodes on the
//! very device GPUI renders with, and copies each frame GPU-to-GPU over the atlas tile of an
//! image it shows. Everything here runs on the UI thread, unless it says otherwise.
//!
//! The app reaches this through `gpui_windows::ferret`, which has the rest of the patch.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use gpui::ImageId;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};
use windows::core::Interface;

use crate::D3D11Session;
use crate::directx_atlas::DirectXAtlas;
use crate::directx_devices::DirectXDevices;

/// Start-up: making the graphics device takes over half of it (some 130 ms of 220, measured),
/// and nothing else needs it until the first window. So the app has it made on a thread of its
/// own from the first line of `main`, while the rest of the start goes on, and the platform
/// takes it when it makes its graphics session, waiting only for what's left of it.
static EARLY_DEVICES: std::sync::Mutex<Option<std::thread::JoinHandle<anyhow::Result<DirectXDevices>>>> = std::sync::Mutex::new(None);

pub fn make_devices_early() {
    if let Ok(mut early) = EARLY_DEVICES.lock() {
        if early.is_none() {
            *early = std::thread::Builder::new().name("ferret-early-device".into()).spawn(DirectXDevices::new).ok();
        }
    }
}

/// The devices made early, once (None: not asked for, or it failed and they're made as usual).
pub(crate) fn early_devices() -> Option<DirectXDevices> {
    let made = EARLY_DEVICES.lock().ok()?.take()?.join().ok()?;
    match made {
        Ok(devices) => {
            // Made on another thread: this one, where video decoders are made, knows them too.
            note_device(&devices.device, &devices.device_context);
            Some(devices)
        }
        Err(e) => {
            log::warn!("the graphics device made early failed ({e:#}): making it again");
            None
        }
    }
}

thread_local! {
    static DEVICE: RefCell<Option<(ID3D11Device, ID3D11DeviceContext)>> = const { RefCell::new(None) };
    static ATLAS: RefCell<Option<Weak<DirectXAtlas>>> = const { RefCell::new(None) };
}

/// Counts the devices made: after a GPU reset (a driver update or crash) GPUI renders on a new
/// one, and whatever was made on the old one (a video's decoder and frames) must be made again.
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Called where the devices are made (the vsync thread, after a reset) and again on the UI
/// thread once it takes them over (`note_session`), so `shared_device` there is current.
pub(crate) fn note_device(device: &ID3D11Device, context: &ID3D11DeviceContext) {
    DEVICE.with(|d| *d.borrow_mut() = Some((device.clone(), context.clone())));
    DEVICE_GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// The UI thread took over a session recovered after a GPU reset: its devices are the current ones.
pub fn note_session(session: &D3D11Session) {
    note_device(&session.devices.device, &session.devices.device_context);
}

/// Changes whenever GPUI's device does: compare with the value seen when something was made on
/// `shared_device`, and make it again when it differs.
pub fn device_generation() -> u64 {
    DEVICE_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn note_atlas(atlas: &Arc<DirectXAtlas>) {
    ATLAS.with(|a| *a.borrow_mut() = Some(Arc::downgrade(atlas)));
}

/// The renderer's `ID3D11Device` and immediate `ID3D11DeviceContext`, as raw COM pointers that
/// each carry a reference the caller owns (`from_raw`). The device was made with video support
/// and is multithread-protected, so Media Foundation can decode on it. None before a window.
pub fn shared_device() -> Option<(*mut c_void, *mut c_void)> {
    DEVICE.with(|d| d.borrow().as_ref().map(|(dev, ctx)| (dev.clone().into_raw(), ctx.clone().into_raw())))
}

/// Tests: the GPU device counts as lost at the next check of the vsync thread.
static SIMULATE_DEVICE_LOST: AtomicBool = AtomicBool::new(false);

/// See `gpui_windows::ferret::simulate_device_lost`, which wakes the vsync thread too.
pub fn simulate_device_lost() {
    SIMULATE_DEVICE_LOST.store(true, Ordering::Release);
}

pub(crate) fn take_simulated_device_lost() -> bool {
    SIMULATE_DEVICE_LOST.swap(false, Ordering::AcqRel)
}

/// Copies `texture` (an `ID3D11Texture2D` on the shared device: B8G8R8A8, exactly the image's
/// size) over the atlas tile of `image`, on the GPU. False until GPUI has painted the image once.
pub fn copy_to_image(image: ImageId, texture: *mut c_void) -> bool {
    ATLAS.with(|a| {
        let Some(atlas) = a.borrow().as_ref().and_then(Weak::upgrade) else { return false };
        atlas.copy_texture_to_image(image, texture)
    })
}
