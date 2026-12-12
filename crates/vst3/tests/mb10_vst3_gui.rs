//! MB-10 (GUI): the VST3 editor view embedded in a real native parent
//! window (X11 on Linux, an `HWND` on Windows) through `IPlugView`. On Linux
//! the host `IPlugFrame` offers `IRunLoop`, as VST3 requires there.
//!
//! Needs a display. Without one the test reports NOT RUN and returns; with
//! `MB_REQUIRE_DISPLAY` set it fails.
#![allow(clippy::unnecessary_cast)] // binding integer types differ per platform
#![cfg(any(target_os = "linux", target_os = "windows"))]
#![allow(non_snake_case)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vst3::Steinberg::Linux::{IEventHandler, IRunLoop, IRunLoopTrait, ITimerHandler, ITimerHandlerTrait, TimerInterval};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

#[path = "../../../test-support/host_window.rs"]
mod host_window;
use host_window::HostWindow;

/// Host frame: accepts resize requests and offers a run loop whose timers
/// the test fires by hand (as a host's UI loop would).
struct Frame {
    timers: RefCell<Vec<ComPtr<ITimerHandler>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame, IRunLoop);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, _view: *mut IPlugView, _newSize: *mut ViewRect) -> tresult {
        self.log.lock().unwrap().push("resizeView".into());
        kResultOk
    }
}

impl IRunLoopTrait for Frame {
    unsafe fn registerEventHandler(&self, _handler: *mut IEventHandler, _fd: i32) -> tresult {
        kNotImplemented
    }
    unsafe fn unregisterEventHandler(&self, _handler: *mut IEventHandler) -> tresult {
        kNotImplemented
    }
    unsafe fn registerTimer(&self, handler: *mut ITimerHandler, milliseconds: TimerInterval) -> tresult {
        // SAFETY: the plugin passes a valid handler; the host keeps a reference.
        let Some(h) = (unsafe { ComRef::from_raw(handler) }) else { return kInvalidArgument };
        self.timers.borrow_mut().push(h.to_com_ptr());
        self.log.lock().unwrap().push(format!("registerTimer {milliseconds}"));
        kResultOk
    }
    unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
        let before = self.timers.borrow().len();
        self.timers.borrow_mut().retain(|t| t.as_ptr() != handler);
        self.log.lock().unwrap().push("unregisterTimer".into());
        if self.timers.borrow().len() < before {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

struct Handler {
    log: Arc<Mutex<Vec<String>>>,
    /// The host's UI thread: the only thread a handler may be called on.
    ui: std::thread::ThreadId,
}

impl Handler {
    fn note(&self, what: String) {
        let off = if std::thread::current().id() == self.ui { "" } else { " OFF-THREAD" };
        self.log.lock().unwrap().push(format!("{what}{off}"));
    }
}

/// Real pointer input (the XTEST extension), to hold a control of the editor.
///
/// On a developer's desktop this is the desktop's own pointer. The button is
/// pressed only if this test's window is the one under the pointer (another
/// window may cover it, and the click must not land there), never while a
/// button is already down, and the pointer goes back where it was afterwards.
#[cfg(target_os = "linux")]
mod pointer {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    const MOTION: u8 = 6;
    const PRESS: u8 = 4;
    const RELEASE: u8 = 5;

    /// The left button, held down until this is dropped.
    pub struct Held {
        conn: RustConnection,
        root: u32,
        home: (i16, i16),
    }

    fn fake(conn: &RustConnection, kind: u8, detail: u8, root: u32, x: i16, y: i16) -> Result<(), String> {
        // `check` waits for the server's answer: an event that is still in
        // the socket when the connection closes is lost (a lost release
        // leaves the button down for every X client).
        conn.xtest_fake_input(kind, detail, 0, root, x, y, 0).map_err(|e| e.to_string())?.check().map_err(|e| e.to_string())
    }

    /// The windows under the pointer, from the top-level one down to the deepest.
    fn under_pointer(conn: &RustConnection, root: u32) -> Result<Vec<u32>, String> {
        let mut chain = Vec::new();
        let mut at = root;
        loop {
            let reply = conn.query_pointer(at).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
            if reply.child == x11rb::NONE || chain.len() > 32 {
                return Ok(chain);
            }
            chain.push(reply.child);
            at = reply.child;
        }
    }

    /// Moves the pointer to `(x, y)` of `window` and presses the left button,
    /// if `window` is what the pointer is over there.
    pub fn press(window: u32, x: i16, y: i16) -> Result<Held, String> {
        let (conn, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
        let root = conn.setup().roots[screen].root;
        let start = conn.query_pointer(root).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
        if u16::from(start.mask) & u16::from(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3) != 0 {
            return Err("a mouse button is already down (someone is using the pointer)".into());
        }
        let home = (start.root_x, start.root_y);
        let at = conn.translate_coordinates(window, root, x, y).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
        // Arrive from somewhere else: a pointer that already rests on the
        // spot produces no motion event, and the editor would not know
        // where it is.
        fake(&conn, MOTION, 0, root, at.dst_x - 40, at.dst_y - 12)?;
        std::thread::sleep(std::time::Duration::from_millis(120));
        fake(&conn, MOTION, 0, root, at.dst_x, at.dst_y)?;
        // The editor has to draw a frame with the pointer there first.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let chain = under_pointer(&conn, root)?;
        if !chain.contains(&window) {
            let _ = fake(&conn, MOTION, 0, root, home.0, home.1);
            return Err(format!(
                "the editor's window ({window:#x}) is not under the pointer (the windows there: {chain:x?}); not clicking"
            ));
        }
        let held = Held { conn, root, home };
        fake(&held.conn, PRESS, 1, root, 0, 0)?;
        Ok(held)
    }

    impl Drop for Held {
        fn drop(&mut self) {
            let _ = fake(&self.conn, RELEASE, 1, self.root, 0, 0);
            let _ = fake(&self.conn, MOTION, 0, self.root, self.home.0, self.home.1);
        }
    }
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, id: ParamID) -> tresult {
        self.note(format!("begin {id}"));
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, _valueNormalized: ParamValue) -> tresult {
        self.note(format!("perform {id}"));
        kResultOk
    }
    unsafe fn endEdit(&self, id: ParamID) -> tresult {
        self.note(format!("end {id}"));
        kResultOk
    }
    unsafe fn restartComponent(&self, _flags: int32) -> tresult {
        kResultOk
    }
}

fn library_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let path = exe.parent().unwrap().join(if cfg!(windows) { "mandelbrot_vst3.dll" } else { "libmandelbrot_vst3.so" });
    assert!(path.is_file(), "plugin module not found at {}", path.display());
    path
}

const WAIT: Duration = Duration::from_secs(8);
/// This platform's VST3 window type and the other platform's (refused).
#[cfg(target_os = "linux")]
const TYPES: (&std::ffi::CStr, &std::ffi::CStr) = (c"X11EmbedWindowID", c"HWND");
#[cfg(target_os = "windows")]
const TYPES: (&std::ffi::CStr, &std::ffi::CStr) = (c"HWND", c"X11EmbedWindowID");

#[test]
fn view_embeds_resizes_and_tears_down_in_a_native_parent() {
    let Some(host) = HostWindow::open(900, 600) else {
        println!("NOT RUN: no display available (set MB_REQUIRE_DISPLAY to make this a failure)");
        return;
    };
    // SAFETY: loads this repository's own freshly built VST3 module and
    // calls its documented entry points.
    let (lib, factory) = unsafe {
        let lib = libloading::Library::new(library_path()).expect("module must load");
        #[cfg(target_os = "linux")]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn(*mut c_void) -> bool> = lib.get(b"ModuleEntry\0").unwrap();
            assert!(entry(std::ptr::null_mut()));
        }
        #[cfg(target_os = "windows")]
        {
            let entry: libloading::Symbol<unsafe extern "system" fn() -> bool> = lib.get(b"InitDll\0").unwrap();
            assert!(entry());
        }
        let get: libloading::Symbol<unsafe extern "system" fn() -> *mut IPluginFactory> = lib.get(b"GetPluginFactory\0").unwrap();
        let factory = ComPtr::from_raw(get()).expect("factory");
        (lib, factory)
    };
    let mut obj: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid IDs and out-pointer; on success `obj` is an owned reference.
    let controller = unsafe {
        let iid = std::ptr::from_ref(&IEditController::IID).cast();
        assert_eq!(factory.createInstance(mandelbrot_vst3::CONTROLLER_CID.as_ptr(), iid, &mut obj), kResultOk);
        ComPtr::from_raw(obj as *mut IEditController).unwrap()
    };
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler = ComWrapper::new(Handler { log: log.clone(), ui: std::thread::current().id() }).to_com_ptr::<IComponentHandler>().unwrap();
    let frame_obj = ComWrapper::new(Frame { timers: RefCell::new(Vec::new()), log: log.clone() });
    let frame = frame_obj.to_com_ptr::<IPlugFrame>().unwrap();
    // The host's UI loop: fire every registered timer.
    let pump = || {
        let timers: Vec<ComPtr<ITimerHandler>> = frame_obj.timers.borrow().clone();
        for t in timers {
            // SAFETY: valid timer handlers registered by the plugin.
            unsafe { t.onTimer() };
        }
    };

    // SAFETY: all calls follow the IPlugView contract with valid pointers.
    unsafe {
        assert_eq!(controller.initialize(std::ptr::null_mut()), kResultOk);
        assert_eq!(controller.setComponentHandler(handler.as_ptr()), kResultOk);
        assert!(controller.createView(c"not-an-editor".as_ptr()).is_null(), "only the editor view exists");

        for round in 0..3 {
            let view = ComPtr::from_raw(controller.createView(c"editor".as_ptr())).expect("createView editor");
            assert_eq!(view.isPlatformTypeSupported(TYPES.0.as_ptr()), kResultTrue);
            assert_eq!(view.isPlatformTypeSupported(TYPES.1.as_ptr()), kResultFalse);
            assert_eq!(view.isPlatformTypeSupported(c"NSView".as_ptr()), kResultFalse);
            assert_eq!(view.setFrame(frame.as_ptr()), kResultOk);
            let mut rect = ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
            assert_eq!(view.getSize(&mut rect), kResultOk);
            assert_eq!((rect.right - rect.left, rect.bottom - rect.top), (900, 600), "initial size");
            assert_eq!(view.canResize(), kResultTrue);
            let mut small = ViewRect { left: 0, top: 0, right: 50, bottom: 50 };
            assert_eq!(view.checkSizeConstraint(&mut small), kResultOk);
            assert_eq!((small.right, small.bottom), (700, 480), "minimum size");

            // Wrong platform type or null parent: refused, nothing created.
            assert_ne!(view.attached(host.id() as *mut c_void, TYPES.1.as_ptr()), kResultOk);
            assert_ne!(view.attached(std::ptr::null_mut(), TYPES.0.as_ptr()), kResultOk);
            assert_eq!(host.child_count(), 0);

            assert_eq!(view.attached(host.id() as *mut c_void, TYPES.0.as_ptr()), kResultOk);
            if cfg!(target_os = "linux") {
                assert!(log.lock().unwrap().iter().any(|l| l == "registerTimer 30"), "the view did not use the host run loop");
            }
            assert_ne!(view.attached(host.id() as *mut c_void, TYPES.0.as_ptr()), kResultOk, "double attach must fail");
            let appeared = host.wait(WAIT, &pump, |h| h.child_visible() && h.child_size() == Some((900, 600)));
            assert!(appeared, "round {round}: no visible 900x600 child in the host window (size {:?})", host.child_size());

            // Linux, first round: hold the Depth slider with real pointer
            // input and keep holding while the host removes the view. The
            // gesture has to be ended, and every call to the host's handler
            // has to come from this (the UI) thread: the editor draws on a
            // thread of its own there, and VST3 forbids handler calls from it.
            #[cfg(target_os = "linux")]
            let held = if round == 0 {
                host.wait(Duration::from_millis(400), &pump, |_| false);
                let began = || log.lock().unwrap().iter().any(|l| l.starts_with("begin "));
                let mut held = None;
                let mut why = String::new();
                // The pointer is shared with whoever sits at the machine: try a few times.
                for _attempt in 0..4 {
                    match pointer::press(host.child_id().expect("child window") as u32, 200, 403) {
                        Ok(h) => held = Some(h),
                        Err(e) => why = e,
                    }
                    if held.is_some() && host.wait(Duration::from_secs(2), &pump, |_| began()) {
                        break;
                    }
                    if held.take().is_some() {
                        why = "the press did not start a gesture".into();
                    }
                    host.wait(Duration::from_millis(200), &pump, |_| false);
                }
                if held.is_none() {
                    assert!(
                        !host_window::display_required(),
                        "holding the Depth slider failed: {why}; host calls: {:?}",
                        log.lock().unwrap()
                    );
                    println!("NOT RUN: holding the Depth slider with the pointer: {why}");
                }
                held
            } else {
                None
            };

            host.resize(1000, 700);
            let mut bigger = ViewRect { left: 0, top: 0, right: 1000, bottom: 700 };
            assert_eq!(view.onSize(&mut bigger), kResultOk);
            assert!(
                host.wait(WAIT, &pump, |h| h.child_size() == Some((1000, 700))),
                "round {round}: child did not follow onSize: {:?}",
                host.child_size()
            );
            assert_eq!(view.getSize(&mut rect), kResultOk);
            assert_eq!((rect.right, rect.bottom), (1000, 700));

            host.wait(Duration::from_millis(300), &pump, |_| false);
            assert_eq!(view.removed(), kResultOk);
            if cfg!(target_os = "linux") {
                assert!(log.lock().unwrap().iter().any(|l| l == "unregisterTimer"), "the timer was not unregistered");
            }
            #[cfg(target_os = "linux")]
            if let Some(held) = held {
                drop(held);
                let calls: Vec<String> = log.lock().unwrap().iter().filter(|l| !l.contains("Timer")).cloned().collect();
                let ends = calls.iter().filter(|l| l.starts_with("end ")).count();
                let begins = calls.iter().filter(|l| l.starts_with("begin ")).count();
                assert_eq!((begins, ends), (1, 1), "the gesture held while the view was removed must be ended once: {calls:?}");
                assert!(calls.last().unwrap().starts_with("end "), "{calls:?}");
                assert!(!calls.iter().any(|l| l.contains("OFF-THREAD")), "the host's handler was called from another thread: {calls:?}");
                log.lock().unwrap().retain(|l| l.contains("Timer"));
            }
            assert!(frame_obj.timers.borrow().is_empty());
            assert!(host.wait(WAIT, &pump, |h| h.child_count() == 0), "round {round}: child window survived removed()");
            assert_eq!(view.setFrame(std::ptr::null_mut()), kResultOk);
            drop(view);
            host.resize(900, 600);
            log.lock().unwrap().clear();
            println!("MB-10 VST3 GUI round {round}: attached, resized to 1000x700, removed");
        }

        // Releasing the view while attached closes the editor too.
        let view = ComPtr::from_raw(controller.createView(c"editor".as_ptr())).unwrap();
        assert_eq!(view.setFrame(frame.as_ptr()), kResultOk);
        assert_eq!(view.attached(host.id() as *mut c_void, TYPES.0.as_ptr()), kResultOk);
        assert!(host.wait(WAIT, &pump, |h| h.child_count() > 0));
        drop(view);
        assert!(host.wait(WAIT, &pump, |h| h.child_count() == 0), "child window survived the release of the view");
        println!("MB-10 VST3 GUI: view released while attached; child window removed");
        assert_eq!(controller.terminate(), kResultOk);
    }
    drop(controller);
    drop(factory);
    drop(lib);
}
