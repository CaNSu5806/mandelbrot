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
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, id: ParamID) -> tresult {
        self.log.lock().unwrap().push(format!("begin {id}"));
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, _valueNormalized: ParamValue) -> tresult {
        self.log.lock().unwrap().push(format!("perform {id}"));
        kResultOk
    }
    unsafe fn endEdit(&self, id: ParamID) -> tresult {
        self.log.lock().unwrap().push(format!("end {id}"));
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
    let handler = ComWrapper::new(Handler { log: log.clone() }).to_com_ptr::<IComponentHandler>().unwrap();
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
