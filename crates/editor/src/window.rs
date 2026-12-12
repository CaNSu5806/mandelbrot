//! Embedding the editor in a host-provided native parent window.

use crate::port::HostPort;
use crate::ui::EditorUi;
use baseview::dpi::{LogicalSize, PhysicalSize, Size};
use baseview::host::{Host, HostCallbacks, HostMainThreadCaller};
use baseview::{HandlerError, Window, WindowSize};
use egui_baseview::{EguiWindow, EguiWindowSettings};
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use std::num::{NonZeroIsize, NonZeroU32};
use std::sync::Arc;
use std::time::Duration;

/// A native parent window supplied by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentWindow {
    /// X11 window ID (also what XWayland provides).
    X11(u32),
    /// Win32 `HWND`.
    Win32(isize),
}

impl HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = match *self {
            ParentWindow::X11(id) => {
                let id = NonZeroU32::new(id).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::Xcb(raw_window_handle::XcbWindowHandle::new(id))
            }
            ParentWindow::Win32(hwnd) => {
                let hwnd = NonZeroIsize::new(hwnd).ok_or(HandleError::Unavailable)?;
                RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(hwnd))
            }
        };
        // SAFETY: the handle is a plain identifier supplied by the host for
        // the duration of the editor; the host keeps the parent alive until
        // it has closed the editor (CLAP `gui.destroy`, VST3 `removed`).
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl ParentWindow {
    /// `true` if this kind of parent can be embedded into on this OS.
    pub fn is_supported(&self) -> bool {
        match self {
            ParentWindow::X11(id) => cfg!(target_os = "linux") && *id != 0,
            ParentWindow::Win32(h) => cfg!(target_os = "windows") && *h != 0,
        }
    }
}

/// Callbacks from the editor window to the plugin adapter.
#[derive(Default)]
pub struct HostHooks {
    /// The window (on X11: its own thread) needs
    /// [`EditorWindow::host_main_thread_callback`] to be called on the
    /// host's main thread soon.
    pub call_main_thread: Option<Box<dyn FnMut() + Send>>,
    /// The editor wants a new size (physical pixels). Return `false` if the
    /// host refused.
    pub request_resize: Option<Box<dyn FnMut(u32, u32) -> bool>>,
    /// The window was destroyed from outside the plugin's control.
    pub destroyed: Option<Box<dyn FnMut()>>,
}

struct MainThread(Box<dyn FnMut() + Send>);

impl HostMainThreadCaller for MainThread {
    fn call_main_thread(&mut self) {
        (self.0)();
    }
}

struct Callbacks {
    resize: Option<Box<dyn FnMut(u32, u32) -> bool>>,
    destroyed: Option<Box<dyn FnMut()>>,
}

impl HostCallbacks for Callbacks {
    fn request_resize(&mut self, new_size: WindowSize) -> Result<(), HandlerError> {
        match &mut self.resize {
            Some(f) => {
                if f(new_size.physical.width, new_size.physical.height) {
                    Ok(())
                } else {
                    Err(HandlerError::from_boxed("host refused the resize".into()))
                }
            }
            None => Ok(()),
        }
    }

    fn destroyed(&mut self) {
        if let Some(f) = &mut self.destroyed {
            f();
        }
    }
}

struct App {
    ui: EditorUi,
    port: Arc<dyn HostPort>,
    /// Libraries that were loaded before the step whose loads are pinned
    /// next (Linux): first the creation of the window and its GL context,
    /// then each of the first frames.
    #[cfg(target_os = "linux")]
    loaded_before: Vec<std::ffi::CString>,
    frames: u32,
}

impl Drop for App {
    fn drop(&mut self) {
        // The editor is going away, possibly in the middle of a drag: the
        // host must not be left with an open gesture.
        self.ui.closing(self.port.as_ref());
        self.port.frame_done();
    }
}

impl egui_baseview::App for App {
    fn build(&mut self, _ctx: egui::Context, _frame: &mut egui_baseview::Frame) -> Result<(), HandlerError> {
        // The GL context exists now: keep whatever it loaded.
        #[cfg(target_os = "linux")]
        pin::pin_new(&self.loaded_before);
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut egui_baseview::Frame) {
        // Drivers may load more while the first frames are painted (the
        // painting happens after this function returns, so a bracket runs
        // from the start of one frame to the start of the next). Only the
        // first frames are bracketed, so a library the host loads later,
        // while the editor merely exists, is not caught up in the pinning.
        // One that another thread loads during those first three frame
        // intervals is (ADR 0002, accepted limitation 7).
        #[cfg(target_os = "linux")]
        if self.frames < 4 {
            if self.frames > 0 {
                pin::pin_new(&self.loaded_before);
            }
            self.loaded_before = pin::loaded();
        }
        self.frames = self.frames.saturating_add(1);
        self.ui.draw(ui, self.port.as_ref());
        self.port.frame_done();
        // Meters and host-driven read-outs keep moving without input.
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
}

/// Keeping the graphics stack loaded (Linux).
///
/// Creating a GL context makes the system load the GL dispatch libraries
/// and a driver (Mesa, a vendor driver, or under WSL the D3D12 translation
/// layer). Several of them register per-thread destructors. When the last
/// editor window closes, the window toolkit unloads those libraries; the
/// destructors are still registered, so the next thread that exits jumps
/// into unmapped memory. In practice: opening the editor a second time
/// crashes the host (reproduced here with `libEGL.so.1` and with WSL's
/// `libd3d12core.so`).
///
/// The cure is to never let them unload: every library that appeared in
/// the process while the editor's GL context was being created is marked
/// `RTLD_NODELETE`. That is: every library that appeared between the
/// creation of the window and its fourth frame, the first time an editor
/// opens. Libraries the host already had are not touched. One that another
/// thread of the host loads inside that window of about a tenth of a second
/// cannot be told apart from the graphics stack and is pinned with it: it
/// then stays loaded until the process ends (ADR 0002, accepted limitation
/// 7).
#[cfg(target_os = "linux")]
mod pin {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};

    #[repr(C)]
    struct DlPhdrInfo {
        addr: usize,
        name: *const c_char,
        // Further fields are not read.
    }

    extern "C" {
        fn dl_iterate_phdr(callback: unsafe extern "C" fn(*mut DlPhdrInfo, usize, *mut c_void) -> c_int, data: *mut c_void) -> c_int;
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    }

    const RTLD_LAZY: c_int = 0x0001;
    const RTLD_NOLOAD: c_int = 0x0004;
    const RTLD_NODELETE: c_int = 0x1000;

    unsafe extern "C" fn collect(info: *mut DlPhdrInfo, _size: usize, data: *mut c_void) -> c_int {
        // SAFETY: the loader passes a valid info record for the duration of
        // the callback, and `data` is the `Vec` handed to `dl_iterate_phdr`
        // by `loaded` below.
        unsafe {
            let names = &mut *(data as *mut Vec<CString>);
            let name = (*info).name;
            if !name.is_null() {
                let name = CStr::from_ptr(name);
                if !name.to_bytes().is_empty() {
                    names.push(name.to_owned());
                }
            }
        }
        0
    }

    /// Paths of every shared object currently loaded.
    pub fn loaded() -> Vec<CString> {
        let mut names: Vec<CString> = Vec::new();
        // SAFETY: `collect` only reads the records it is given and pushes
        // into `names`, which outlives the call.
        unsafe { dl_iterate_phdr(collect, (&mut names as *mut Vec<CString>).cast()) };
        names
    }

    /// Marks every library loaded since `before` as never-unloadable.
    pub fn pin_new(before: &[CString]) {
        for name in loaded() {
            if !before.contains(&name) {
                // SAFETY: `RTLD_NOLOAD` never loads anything: it only adds
                // the `RTLD_NODELETE` flag (and one reference, deliberately
                // never released) to a library that is already loaded.
                unsafe { dlopen(name.as_ptr(), RTLD_LAZY | RTLD_NOLOAD | RTLD_NODELETE) };
            }
        }
    }
}

/// An open editor window. Not `Send`: it lives on the thread that opened it
/// (the host's main thread).
pub struct EditorWindow {
    window: Option<Window>,
}

impl EditorWindow {
    /// Creates the editor as a child of `parent`. `size` is in physical
    /// pixels. The window is shown immediately when `visible` is set;
    /// otherwise call [`show`](Self::show).
    pub fn open(
        parent: ParentWindow,
        size: (u32, u32),
        visible: bool,
        fallback_scale: Option<f64>,
        port: Arc<dyn HostPort>,
        hooks: HostHooks,
    ) -> Result<EditorWindow, String> {
        if !parent.is_supported() {
            return Err("this kind of parent window is not supported on this platform".into());
        }
        #[cfg(target_os = "linux")]
        let loaded_before = pin::loaded();
        let settings = EguiWindowSettings::new()
            .with_title(mb_core::PRODUCT_NAME)
            .with_size(Size::Physical(PhysicalSize::new(size.0.max(1), size.1.max(1))))
            .with_min_size(Some(Size::Logical(LogicalSize::new(crate::MIN_SIZE.0 as f64, crate::MIN_SIZE.1 as f64))))
            .with_resizable(true)
            .with_parent(&parent)
            .with_fallback_scale_factor(fallback_scale);
        let mut host = Host::new();
        if let Some(f) = hooks.call_main_thread {
            host = host.with_main_thread(MainThread(f));
        }
        host = host.with_callbacks(Callbacks { resize: hooks.request_resize, destroyed: hooks.destroyed });
        let app = App {
            ui: EditorUi::new(),
            port,
            #[cfg(target_os = "linux")]
            loaded_before,
            frames: 0,
        };
        let window = EguiWindow::create_with_host(settings, app, Some(host)).map_err(|e| e.to_string())?;
        if visible {
            window.show().map_err(|e| e.to_string())?;
        }
        Ok(EditorWindow { window: Some(window) })
    }

    fn win(&self) -> Option<&Window> {
        self.window.as_ref()
    }

    /// Current size in physical pixels.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.win().map(|w| {
            let s = w.size();
            (s.physical.width, s.physical.height)
        })
    }

    /// Scale factor the window is drawn at.
    pub fn scale(&self) -> f64 {
        self.win().map(|w| w.size().scale_factor).unwrap_or(1.0)
    }

    /// Host-driven resize (physical pixels).
    pub fn resize(&self, width: u32, height: u32) -> Result<(), String> {
        match self.win() {
            Some(w) => w.resize(Size::Physical(PhysicalSize::new(width.max(1), height.max(1)))).map_err(|e| e.to_string()),
            None => Err("editor is closed".into()),
        }
    }

    pub fn show(&self) -> Result<(), String> {
        self.win().ok_or("editor is closed")?.show().map_err(|e| e.to_string())
    }

    pub fn hide(&self) -> Result<(), String> {
        self.win().ok_or("editor is closed")?.hide().map_err(|e| e.to_string())
    }

    pub fn is_open(&self) -> bool {
        self.win().map(|w| w.is_open()).unwrap_or(false)
    }

    /// Runs window work that must happen on the host's main thread (X11).
    pub fn host_main_thread_callback(&self) {
        if let Some(w) = self.win() {
            w.host_main_thread_callback();
        }
    }

    /// Closes the window and releases every resource tied to it.
    pub fn close(mut self) {
        if let Some(w) = self.window.take() {
            w.close();
        }
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        if let Some(w) = self.window.take() {
            w.close();
        }
    }
}
