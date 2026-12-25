//! Giving way to other apps (Illia, 25 Dec: Illustrator panned less smoothly with the app open).
//! Another app in front: this process and its video decoders run at "below normal" on the
//! processor, and the graphics card schedules our work below normal too. In front again: normal.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Running video decoders (ffmpeg processes), so their priority follows the app's.
static DECODERS: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub fn decoder_started(pid: u32) {
    DECODERS.lock().unwrap().get_or_insert_with(HashSet::new).insert(pid);
    // (Started while in the background: it got our priority already.)
}

pub fn decoder_ended(pid: u32) {
    if let Some(set) = DECODERS.lock().unwrap().as_mut() {
        set.remove(&pid);
    }
}

/// Another app came in front (true) or this one again.
pub fn set_background(background: bool) {
    if BACKGROUND.swap(background, Relaxed) == background {
        return;
    }
    let pids: Vec<u32> = DECODERS.lock().unwrap().as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default();
    imp::set(background, &pids);
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION, SetPriorityClass,
    };
    use windows::core::{s, w};

    pub fn set(background: bool, decoders: &[u32]) {
        let class = if background { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        unsafe {
            let me = GetCurrentProcess();
            if let Err(e) = SetPriorityClass(me, class) {
                log::warn!("priority: {e}");
            }
            for &pid in decoders {
                if let Ok(h) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) {
                    let _ = SetPriorityClass(h, class);
                    let _ = CloseHandle(h);
                }
            }
            gpu(me, background);
        }
        log::debug!("priority: {}", if background { "below normal (another app in front)" } else { "normal" });
    }

    /// The graphics card's scheduler (`D3DKMTSetProcessSchedulingPriorityClass`, gdi32): below normal
    /// in the background. Looked up by name: it isn't in every Windows' import libraries.
    unsafe fn gpu(me: HANDLE, background: bool) {
        type SetClass = unsafe extern "system" fn(HANDLE, i32) -> i32;
        let Ok(gdi) = (unsafe { LoadLibraryW(w!("gdi32.dll")) }) else { return };
        let Some(f) = (unsafe { GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass")) }) else { return };
        let f: SetClass = unsafe { std::mem::transmute(f) };
        // (D3DKMT_SCHEDULINGPRIORITYCLASS: 1 below normal, 2 normal.)
        let status = unsafe { f(me, if background { 1 } else { 2 }) };
        if status != 0 {
            log::debug!("priority: graphics card said {status:#x}");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn set(_background: bool, _decoders: &[u32]) {}
}
