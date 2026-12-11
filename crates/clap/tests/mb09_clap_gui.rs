//! MB-09 (GUI): the CLAP editor embedded in a real native parent window
//! (X11 on Linux, an `HWND` on Windows): API negotiation, create, parent,
//! show, resize, hide, destroy, repeated open/close and teardown with the
//! editor open.
//!
//! Needs a display (on Linux a real X server, XWayland or Xvfb). Without
//! one the test reports NOT RUN and returns; with `MB_REQUIRE_DISPLAY` set
//! it fails.
#![allow(clippy::unnecessary_mut_passed)] // host extension wrappers differ in which calls take `&mut`
#![cfg(any(target_os = "linux", target_os = "windows"))]

use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, HostGui, HostGuiImpl, PluginGui, Window};
use clack_host::prelude::*;
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[path = "../../../test-support/host_window.rs"]
mod host_window;
use host_window::HostWindow;

/// The embedding API of this platform and the other platform's (which must
/// be refused).
#[cfg(target_os = "linux")]
const NATIVE: (GuiApiType<'static>, GuiApiType<'static>) = (GuiApiType::X11, GuiApiType::WIN32);
#[cfg(target_os = "windows")]
const NATIVE: (GuiApiType<'static>, GuiApiType<'static>) = (GuiApiType::WIN32, GuiApiType::X11);

fn parent_of(host: &HostWindow) -> Window<'static, '_> {
    #[cfg(target_os = "linux")]
    {
        Window::from_x11_handle(host.id() as _)
    }
    #[cfg(target_os = "windows")]
    {
        Window::from_generic_ptr(GuiApiType::WIN32, host.id() as *mut std::ffi::c_void)
    }
}

#[derive(Default)]
struct Counters {
    callbacks: AtomicU32,
    resize_requests: AtomicU32,
}

struct Shared(Arc<Counters>);

impl<'a> SharedHandler<'a> for Shared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {
        self.0.callbacks.fetch_add(1, Ordering::Relaxed);
    }
}

impl HostGuiImpl for Shared {
    fn resize_hints_changed(&self) {}
    fn request_resize(&self, _new_size: GuiSize) -> Result<(), HostError> {
        self.0.resize_requests.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn request_show(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn request_hide(&self) -> Result<(), HostError> {
        Ok(())
    }
    fn closed(&self, _was_destroyed: bool) {}
}

struct Main;
impl<'a> MainThreadHandler<'a> for Main {}

struct GuiHost;

impl HostHandlers for GuiHost {
    type Shared<'a> = Shared;
    type MainThread<'a> = Main;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Self::Shared<'_>) {
        builder.register::<HostGui>();
    }
}

fn library_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let path = exe.parent().unwrap().join(if cfg!(windows) { "mandelbrot_clap.dll" } else { "libmandelbrot_clap.so" });
    assert!(path.is_file(), "plugin library not found at {}", path.display());
    path
}

const WAIT: Duration = Duration::from_secs(8);

#[test]
fn editor_embeds_resizes_and_tears_down_in_a_native_parent() {
    let Some(host) = HostWindow::open(900, 600) else {
        println!("NOT RUN: no display available (set MB_REQUIRE_DISPLAY to make this a failure)");
        return;
    };
    // SAFETY: loads this repository's own freshly built CLAP library.
    let entry = unsafe { PluginEntry::load(library_path()) }.expect("clap_entry");
    let counters = Arc::new(Counters::default());
    let info = HostInfo::new("mb-gui-test", "mandelbrot", "https://example.invalid", "0").unwrap();
    let id = CString::new(mb_core::CLAP_ID).unwrap();
    let c = counters.clone();
    let mut plugin = PluginInstance::<GuiHost>::new(move |_| Shared(c), |_| Main, &entry, &id, &info).expect("create plugin");

    let gui = plugin.plugin_handle().get_extension::<PluginGui>().expect("gui extension");
    let x11 = GuiConfiguration { api_type: NATIVE.0, is_floating: false };
    {
        let mut h = plugin.plugin_handle();
        assert!(gui.is_api_supported(&mut h, x11), "embedding in the platform's native window must be supported");
        assert!(!gui.is_api_supported(&mut h, GuiConfiguration { api_type: NATIVE.0, is_floating: true }), "floating is not offered");
        assert!(
            !gui.is_api_supported(&mut h, GuiConfiguration { api_type: GuiApiType::WAYLAND, is_floating: false }),
            "native Wayland embedding is not offered"
        );
        assert!(!gui.is_api_supported(&mut h, GuiConfiguration { api_type: NATIVE.1, is_floating: false }));
        assert_eq!(gui.get_preferred_api(&mut h).map(|c| (c.api_type, c.is_floating)), Some((NATIVE.0, false)));
        // Not created yet: nothing to size, parent or show.
        assert!(gui.get_size(&mut h).is_none());
        assert!(gui.show(&mut h).is_err());
    }

    // The host services main-thread callbacks the plugin asked for.
    let pump = |plugin: &mut PluginInstance<GuiHost>, counters: &Counters| {
        if counters.callbacks.swap(0, Ordering::Relaxed) > 0 {
            plugin.call_on_main_thread_callback();
        }
    };

    for round in 0..3 {
        let mut h = plugin.plugin_handle();
        gui.create(&mut h, x11).expect("gui.create");
        assert!(gui.create(&mut h, x11).is_err(), "double create must fail");
        gui.set_scale(&mut h, 1.0).expect("set_scale");
        assert_eq!(gui.get_size(&mut h), Some(GuiSize { width: 900, height: 600 }), "initial size");
        assert!(gui.can_resize(&mut h));
        assert_eq!(gui.adjust_size(&mut h, GuiSize { width: 100, height: 100 }), Some(GuiSize { width: 700, height: 480 }), "minimum size");
        assert_eq!(gui.adjust_size(&mut h, GuiSize { width: 1000, height: 700 }), Some(GuiSize { width: 1000, height: 700 }));
        // SAFETY: the host window outlives the plugin's use of it (destroyed after gui.destroy).
        unsafe { gui.set_parent(&mut h, parent_of(&host)) }.expect("set_parent");
        gui.show(&mut h).expect("show");

        // A real child window appears inside the host window, visible, at the editor size.
        let appeared = host.wait(WAIT, || pump(&mut plugin, &counters), |hst| hst.child_visible() && hst.child_size() == Some((900, 600)));
        assert!(
            appeared,
            "round {round}: no visible 900x600 child in the host window (children {}, size {:?}, visible {})",
            host.child_count(),
            host.child_size(),
            host.child_visible()
        );
        assert_eq!(host.child_count(), 1, "exactly one child window");

        // Optional evidence: MB_EDITOR_SNAPSHOT=<file.png> saves what the X
        // server shows in the embedded editor (needs ImageMagick `import`).
        #[cfg(target_os = "linux")]
        if let (0, Some(path), Some(id)) = (round, std::env::var_os("MB_EDITOR_SNAPSHOT"), host.child_id()) {
            host.wait(Duration::from_millis(1500), || pump(&mut plugin, &counters), |_| false);
            let status = std::process::Command::new("import").arg("-window").arg(format!("0x{id:x}")).arg(&path).status();
            println!("MB-09 CLAP GUI: editor snapshot -> {:?} ({status:?})", path);
        }

        // Host-driven resize.
        host.resize(1000, 700);
        let mut h = plugin.plugin_handle();
        gui.set_size(&mut h, GuiSize { width: 1000, height: 700 }).expect("set_size");
        assert!(gui.set_size(&mut h, GuiSize { width: 10, height: 10 }).is_err(), "a size below the minimum must be refused");
        assert!(
            host.wait(WAIT, || pump(&mut plugin, &counters), |hst| hst.child_size() == Some((1000, 700))),
            "round {round}: child did not follow the resize: {:?}",
            host.child_size()
        );
        let mut h = plugin.plugin_handle();
        assert_eq!(gui.get_size(&mut h), Some(GuiSize { width: 1000, height: 700 }));

        // Hide and show again.
        gui.hide(&mut h).expect("hide");
        assert!(
            host.wait(WAIT, || pump(&mut plugin, &counters), |hst| !hst.child_visible()),
            "round {round}: child still visible after hide"
        );
        let mut h = plugin.plugin_handle();
        gui.show(&mut h).expect("show again");
        assert!(host.wait(WAIT, || pump(&mut plugin, &counters), |hst| hst.child_visible()), "round {round}: child did not come back");

        // Let it draw a few frames, then destroy: the child is gone.
        host.wait(Duration::from_millis(300), || pump(&mut plugin, &counters), |_| false);
        let mut h = plugin.plugin_handle();
        gui.destroy(&mut h);
        assert!(
            host.wait(WAIT, || pump(&mut plugin, &counters), |hst| hst.child_count() == 0),
            "round {round}: child window survived gui.destroy"
        );
        host.resize(900, 600);
        println!("MB-09 CLAP GUI round {round}: embedded, resized to 1000x700, hidden, shown, destroyed");
    }

    // Teardown with the editor still open: destroying the plugin closes it.
    let mut h = plugin.plugin_handle();
    gui.create(&mut h, x11).unwrap();
    // SAFETY: as above.
    unsafe { gui.set_parent(&mut h, parent_of(&host)) }.unwrap();
    gui.show(&mut h).unwrap();
    assert!(host.wait(WAIT, || pump(&mut plugin, &counters), |hst| hst.child_count() > 0));
    drop(plugin);
    assert!(host.wait(WAIT, || {}, |hst| hst.child_count() == 0), "child window survived plugin destruction");
    println!("MB-09 CLAP GUI: plugin destroyed with the editor open; child window removed");
}
