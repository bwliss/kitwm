//! kit-gtk-nocsd: LD_PRELOAD shim that keeps GTK windows in
//! server-side-decoration mode under Kit.
//!
//! Kit draws its own titlebar (rounded top corners matching the
//! window frame). GTK apps in client-side mode draw their own
//! headerbar and round their top corners themselves, leaving
//! transparent notches at the bar/content junction. This shim
//! intercepts the decoration-related GTK calls so the app can
//! never install a custom titlebar or re-enable decorations:
//!
//! * `gtk_window_set_decorated(w, ..)`    -> always `false`
//! * `gtk_window_set_titlebar(w, ..)`     -> no-op
//! * `gtk_window_set_decoration_layout`   -> no-op
//! * `gtk_window_set_has_frame(w, ..)`    -> always `false` (GTK3)
//! * `gdk_window_set_decorations(w, ..)`  -> always `0` (GDK3)
//!
//! The shim only engages when `KIT_GTK_NOCSD=1` is in the
//! environment, which the compositor sets for spawned children
//! only while titlebars are enabled in its configuration. With
//! titlebars off (or no env), every hook is a transparent
//! pass-through to the real GTK functions, so loading the library
//! is harmless for non-GTK and CSD-desired processes alike.
//!
//! The compositor also forces server-side decoration at the
//! protocol level for GTK app ids, so this preload is a second
//! line of defence (apps that re-request CSD or install custom
//! titlebars after realization), not the primary mechanism.

#![allow(non_snake_case)]

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::OnceLock;

extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_NEXT`: search after this object in the lookup scope.
const RTLD_NEXT: *mut c_void = usize::MAX as *mut c_void;

fn enabled() -> bool {
    static ENV_ON: OnceLock<bool> = OnceLock::new();
    let env_on = *ENV_ON.get_or_init(|| {
        std::env::var("KIT_GTK_NOCSD")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    });
    if !env_on {
        return false;
    }
    preload_allowed() && titlebar_flag_on()
}

/// Whether the user's preload rules allow injecting the shim into this
/// process. Rules are matched against the executable basename, in order;
/// later matches win and the default is enabled. The decision is cached
/// once per process (configuration reloads affect newly spawned processes).
fn preload_allowed() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED.get_or_init(|| {
        let exe = std::fs::read_link("/proc/self/exe")
            .ok()
            .and_then(|path| path.file_name().map(|name| name.to_os_string()))
            .and_then(|name| name.into_string().ok())
            .or_else(|| {
                std::env::args_os().next().and_then(|arg| {
                    std::path::Path::new(&arg)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_default();
        let rules = std::env::var_os("KIT_PRELOAD_RULES")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_RUNTIME_DIR")
                    .map(|dir| std::path::PathBuf::from(dir).join("kit-preload-rules"))
            });
        let allowed = rules
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map_or(true, |text| preload_decision(&exe, &text));
        if std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some() && !allowed {
            atomical::logging::set_level(atomical::LogLevel::Diag);
            atomical::log_diag!("kit-gtk-nocsd: preload disabled for exec {exe:?}");
        }
        allowed
    })
}

fn preload_decision(exec_name: &str, rules: &str) -> bool {
    let mut allowed = true;
    for line in rules.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((flag, pattern)) = line.split_once('\t') else {
            continue;
        };
        let preload = match flag {
            "0" => false,
            "1" => true,
            _ => continue,
        };
        if regex::Regex::new(pattern).is_ok_and(|regex| regex.is_match(exec_name)) {
            allowed = preload;
        }
    }
    allowed
}

/// Live titlebar state, written by the compositor on every config
/// apply ("1"/"0" in `$KIT_TITLEBAR_FLAG` or
/// `$XDG_RUNTIME_DIR/kit-titlebars.enabled`). Rechecked by mtime
/// on every hook call so toggling titlebars in the compositor
/// enables/disables this shim for already-running apps without a
/// restart. Missing flag file means "enabled" (the spawn-time env
/// gate already decided).
fn titlebar_flag_on() -> bool {
    use std::sync::Mutex;
    static CACHE: OnceLock<Mutex<Option<(std::time::SystemTime, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let path = std::env::var("KIT_TITLEBAR_FLAG")
        .map(std::path::PathBuf::from)
        .or_else(|_| {
            std::env::var("XDG_RUNTIME_DIR")
                .map(|d| std::path::PathBuf::from(d).join("kit-titlebars.enabled"))
        })
        .ok();
    let Some(path) = path else {
        return true;
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return true;
    };
    let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached_mtime, value)) = *guard {
        if cached_mtime == modified {
            return value;
        }
    }
    let value = std::fs::read_to_string(&path)
        .map(|content| content.trim() != "0")
        .unwrap_or(true);
    *guard = Some((modified, value));
    value
}

fn real<F: Copy>(name: &str) -> Option<F> {
    let symbol = CString::new(name).ok()?;
    let ptr = unsafe { dlsym(RTLD_NEXT, symbol.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

type GType = usize;
type TypeIsAFn = unsafe extern "C" fn(GType, GType) -> c_int;
type GetTypeFn = unsafe extern "C" fn() -> GType;

// libadwaita windows keep their own titlebar pointer and check it
// against gtk_window_get_titlebar() while allocating, so reporting
// no titlebar aborts the app. pass the real calls through for
// them; the present hook still hides the widget by visibility.
fn is_adwaita_window(obj: *const c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    // GTypeInstance starts with g_class, GTypeClass with g_type.
    let dyn_type = unsafe {
        let class = *(obj as *const *const usize);
        if class.is_null() {
            return false;
        }
        *class
    };
    if dyn_type == 0 {
        return false;
    }
    static TYPES: OnceLock<std::sync::Mutex<Option<(GType, GType)>>> = OnceLock::new();
    let types = TYPES.get_or_init(|| std::sync::Mutex::new(None));
    let mut found = {
        let guard = types.lock().unwrap_or_else(|e| e.into_inner());
        *guard
    };
    if found.is_none() {
        // libadwaita may load after the first plain window, so a
        // failed lookup is retried instead of cached. resolved
        // outside the lock: get_type calls into libadwaita.
        let window_ty = real::<GetTypeFn>("adw_window_get_type").map(|f| unsafe { f() });
        let app_ty =
            real::<GetTypeFn>("adw_application_window_get_type").map(|f| unsafe { f() });
        found = match (window_ty, app_ty) {
            (Some(w), Some(a)) if w != 0 && a != 0 => Some((w, a)),
            _ => None,
        };
        if found.is_some() {
            let mut guard = types.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = found;
            }
        }
    }
    let Some((window_ty, app_ty)) = found else {
        return false;
    };
    static IS_A: OnceLock<Option<TypeIsAFn>> = OnceLock::new();
    let Some(is_a) = cached(&IS_A, "g_type_is_a") else {
        return false;
    };
    unsafe { is_a(dyn_type, app_ty) == 1 || is_a(dyn_type, window_ty) == 1 }
}

type GtkWindow = c_void;
type GObject = c_void;
type GValue = c_void;
type SetDecoratedFn = unsafe extern "C" fn(*mut GtkWindow, bool);
type GetTitlebarFn = unsafe extern "C" fn(*mut GtkWindow) -> *mut GtkWidget;
type SetPropertyFn = unsafe extern "C" fn(*mut GObject, *const c_char, *const GValue);
type GtkWidget = c_void;
type SetBoolFn = unsafe extern "C" fn(*mut GtkWindow, bool);
type SetTitlebarFn = unsafe extern "C" fn(*mut GtkWindow, *mut GtkWidget);
type SetLayoutFn = unsafe extern "C" fn(*mut GtkWindow, *const c_char);
type GdkSetDecorationsFn = unsafe extern "C" fn(*mut c_void, c_int);

fn cached<F: Copy + Send + Sync + 'static>(cell: &'static OnceLock<Option<F>>, name: &str) -> Option<F> {
    *cell.get_or_init(|| real(name))
}

#[no_mangle]
pub extern "C" fn gtk_window_set_decorated(window: *mut GtkWindow, decorated: bool) {
    static REAL: OnceLock<Option<SetBoolFn>> = OnceLock::new();
    // While titlebars are on, swallow the call WITHOUT touching
    // the property: forcing decorated=false would persist in GTK
    // state and prevent its own headerbar returning when the
    // compositor later switches back to client-side decorations.
    // The hidden titlebar widget (present hook) plus the
    // compositor's server-side mode hide the header meanwhile.
    if enabled() {
        return;
    }
    if let Some(f) = cached(&REAL, "gtk_window_set_decorated") {
        unsafe { f(window, decorated) }
    }
}

#[no_mangle]
pub extern "C" fn gtk_window_set_titlebar(window: *mut GtkWindow, titlebar: *mut GtkWidget) {
    static REAL: OnceLock<Option<SetTitlebarFn>> = OnceLock::new();
    if enabled() && !is_adwaita_window(window as *const c_void) {
        // Kit draws the titlebar; the app's custom one is dropped.
        return;
    }
    if let Some(f) = cached(&REAL, "gtk_window_set_titlebar") {
        unsafe { f(window, titlebar) }
    }
}

#[no_mangle]
pub extern "C" fn gtk_window_set_decoration_layout(
    window: *mut GtkWindow,
    layout: *const c_char,
) {
    static REAL: OnceLock<Option<SetLayoutFn>> = OnceLock::new();
    if enabled() {
        return;
    }
    if let Some(f) = cached(&REAL, "gtk_window_set_decoration_layout") {
        unsafe { f(window, layout) }
    }
}

/// GTK3 only; the symbol simply never resolves under GTK4.
#[no_mangle]
pub extern "C" fn gtk_window_set_has_frame(window: *mut GtkWindow, has_frame: bool) {
    static REAL: OnceLock<Option<SetBoolFn>> = OnceLock::new();
    if enabled() {
        return;
    }
    if let Some(f) = cached(&REAL, "gtk_window_set_has_frame") {
        unsafe { f(window, has_frame) }
    }
}

/// GDK3 only, same as above.
#[no_mangle]
pub extern "C" fn gdk_window_set_decorations(window: *mut c_void, decorations: c_int) {
    static REAL: OnceLock<Option<GdkSetDecorationsFn>> = OnceLock::new();
    if enabled() {
        return;
    }
    if let Some(f) = cached(&REAL, "gdk_window_set_decorations") {
        unsafe { f(window, decorations) }
    }
}

/// Intercepts property sets: GtkBuilder and internal GTK code set
/// `titlebar`/`decorated` via `g_object_set_property`, bypassing
/// the exported setters above. `titlebar` sets are dropped and
/// `decorated` is forced false for window objects.
#[no_mangle]
pub extern "C" fn g_object_set_property(
    object: *mut GObject,
    property_name: *const c_char,
    value: *const GValue,
) {
    static REAL: OnceLock<Option<SetPropertyFn>> = OnceLock::new();
    if enabled() && !is_adwaita_window(object) && !property_name.is_null() {
        if let Ok(name) = unsafe { std::ffi::CStr::from_ptr(property_name) }.to_str() {
            let dbg = std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some();
            if name == "titlebar" {
                if dbg {
                    atomical::logging::set_level(atomical::LogLevel::Diag);
                    atomical::log_diag!("kit-gtk-nocsd: dropping titlebar property set");
                }
                return;
            }
            if name == "decorated" {
                if dbg {
                    atomical::logging::set_level(atomical::LogLevel::Diag);
                    atomical::log_diag!("kit-gtk-nocsd: forcing decorated=false via property");
                }
                static SET_DECORATED: OnceLock<Option<SetDecoratedFn>> = OnceLock::new();
                if let Some(f) = cached(&SET_DECORATED, "gtk_window_set_decorated") {
                    unsafe { f(object as *mut GtkWindow, false) };
                }
                return;
            }
        }
    }
    if let Some(f) = cached(&REAL, "g_object_set_property") {
        unsafe { f(object, property_name, value) }
    }
}

/// With the shim active, windows report no titlebar widget:
/// GTK then builds no headerbar area of its own.
#[no_mangle]
pub extern "C" fn gtk_window_get_titlebar(window: *mut GtkWindow) -> *mut GtkWidget {
    static REAL: OnceLock<Option<GetTitlebarFn>> = OnceLock::new();
    if enabled() && !is_adwaita_window(window as *const c_void) {
        return std::ptr::null_mut();
    }
    match cached(&REAL, "gtk_window_get_titlebar") {
        Some(f) => unsafe { f(window) },
        None => std::ptr::null_mut(),
    }
}

type PresentFn = unsafe extern "C" fn(*mut GtkWidget);
type GetTitlebarFn2 = unsafe extern "C" fn(*mut GtkWindow) -> *mut GtkWidget;

/// Strips the titlebar at present time. Template-built windows
/// install their headerbar through libgtk-internal calls that
/// bypass PLT interposition (libgtk is linked SYMBOLIC), but
/// `gtk_window_present` is app-called, so this hook always runs:
/// after the real present, drop any titlebar widget the app
/// installed and force undecorated. GTK then respects the
/// compositor's server-side decoration mode.
#[no_mangle]
pub extern "C" fn gtk_window_present(window: *mut GtkWindow) {
    static REAL: OnceLock<Option<PresentFn>> = OnceLock::new();
    if !enabled() {
        if let Some(f) = cached(&REAL, "gtk_window_present") {
            unsafe { f(window as *mut GtkWidget) };
        }
        return;
    }
    register_window(window);
    ensure_square_css();
    // Strip BEFORE presenting: by present time GTK has already
    // shaped the window surface (rounded top corners baked into
    // its alpha). Dropping the titlebar first lets GTK build the
    // frame square-topped; Kit's clip supplies the rounding.
    strip_titlebar(window);
    if let Some(f) = cached(&REAL, "gtk_window_present") {
        unsafe { f(window as *mut GtkWidget) };
    }
}

fn strip_titlebar(window: *mut GtkWindow) {
    let dbg = std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some();
    static GET_TB: OnceLock<Option<GetTitlebarFn2>> = OnceLock::new();
    static SET_TB: OnceLock<Option<SetTitlebarFn>> = OnceLock::new();
    static SET_DEC: OnceLock<Option<SetDecoratedFn>> = OnceLock::new();
    if let Some(get_tb) = cached(&GET_TB, "gtk_window_get_titlebar") {
        let current = unsafe { get_tb(window) };
        if !current.is_null() {
            if dbg {
                atomical::logging::set_level(atomical::LogLevel::Diag);
                atomical::log_diag!("kit-gtk-nocsd: hiding titlebar at present");
            }
            // Hide, do not detach: detaching frees the app's
            // headerbar widget, and GTK may crash when a later
            // decoration-mode switch (titlebars toggled off, back
            // to CSD) tries to show it again. Hidden, GTK re-shows
            // it itself when decorations return.
            static SET_VISIBLE: OnceLock<Option<unsafe extern "C" fn(*mut GtkWidget, bool)>> =
                OnceLock::new();
            if let Some(f) = cached(&SET_VISIBLE, "gtk_widget_set_visible") {
                unsafe { f(current, false) };
            }
        }
    }
    let _ = &SET_TB;
    // NOTE: deliberately do NOT call gtk_window_set_decorated(false)
    // here: that persists in GTK state and blocks its own headerbar
    // when the compositor switches back to CSD (titlebars off).
    // Hiding the widget + SSD mode is sufficient while active.
    let _ = &SET_DEC;
}

// ---------------------------------------------------------------------------
// Live restore: when the compositor flips titlebars off, GTK must
// re-show the titlebar widget we hid. GTK only syncs titlebar
// visibility on realize/decorated changes, not on compositor mode
// switches, so a watcher thread notices the flag flip and schedules
// an idle callback on the GTK main thread to restore visibility.
// Windows are tracked with GObject weak refs (freed windows remove
// themselves; no dangling pointers).

type WeakNotifyFn = unsafe extern "C" fn(*mut c_void, *mut GObject);

static TRACKED: OnceLock<std::sync::Mutex<Vec<usize>>> = OnceLock::new();
static WATCHER_STARTED: OnceLock<bool> = OnceLock::new();

fn tracked() -> &'static std::sync::Mutex<Vec<usize>> {
    TRACKED.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

unsafe extern "C" fn on_window_weak_ref(_data: *mut c_void, weak: *mut GObject) {
    let addr = weak as usize;
    if let Ok(mut list) = tracked().lock() {
        list.retain(|p| *p != addr);
    }
}

fn register_window(window: *mut GtkWindow) {
    let mut first = false;
    {
        let mut list = tracked().lock().unwrap_or_else(|e| e.into_inner());
        let addr = window as usize;
        if !list.contains(&addr) {
            list.push(addr);
            first = list.len() == 1;
        }
    }
    let _ = first;
    static WEAK_REF: OnceLock<Option<unsafe extern "C" fn(*mut GObject, WeakNotifyFn, *mut c_void)>> =
        OnceLock::new();
    let weak_ref = WEAK_REF.get_or_init(|| real("g_object_weak_ref"));
    if let Some(f) = weak_ref {
        // Re-registering the same notify is harmless (removal is
        // by identity in the callback above).
        unsafe { f(window as *mut GObject, on_window_weak_ref, std::ptr::null_mut()) };
    }
    start_watcher();
}

fn start_watcher() {
    let started = WATCHER_STARTED.get_or_init(|| {
        let _ = atomical::spawn_named("kit-gtk-nocsd", watcher_loop);
        true
    });
    let _ = started;
}

fn watcher_loop() {
    let mut prev = titlebar_flag_on();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let now = titlebar_flag_on();
        if now != prev {
            if std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some() {
                atomical::logging::set_level(atomical::LogLevel::Diag);
                atomical::log_diag!("kit-gtk-nocsd: flag transition -> {now}");
            }
            // Schedule visibility sync on the GTK main thread.
            static IDLE_ADD: OnceLock<
                Option<unsafe extern "C" fn(i32, unsafe extern "C" fn(*mut c_void) -> i32, *mut c_void, Option<unsafe extern "C" fn(*mut c_void)>) -> u32>,
            > = OnceLock::new();
            let add = IDLE_ADD.get_or_init(|| real("g_idle_add_full"));
            if let Some(f) = add {
                unsafe {
                    f(
                        200, // G_PRIORITY_DEFAULT_IDLE
                        sync_titlebar_visibility,
                        if now { std::ptr::null_mut() } else { 1usize as *mut c_void },
                        None,
                    );
                }
            }
            prev = now;
        }
    }
}

/// Idle callback (GTK main thread): show titlebars when the flag
/// is off (data = 1), hide them when on (data = NULL). Runs once
/// per flag transition.
unsafe extern "C" fn sync_titlebar_visibility(data: *mut c_void) -> i32 {
    let show = !data.is_null();
    static GET_TB: OnceLock<Option<GetTitlebarFn2>> = OnceLock::new();
    static SET_VISIBLE: OnceLock<Option<unsafe extern "C" fn(*mut GtkWidget, bool)>> =
        OnceLock::new();
    let get_tb = match cached(&GET_TB, "gtk_window_get_titlebar") {
        Some(f) => f,
        None => return 0,
    };
    let set_visible = match cached(&SET_VISIBLE, "gtk_widget_set_visible") {
        Some(f) => f,
        None => return 0,
    };
    if std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some() {
        atomical::logging::set_level(atomical::LogLevel::Diag);
        atomical::log_diag!("kit-gtk-nocsd: sync visibility show={show}");
    }
    let windows: Vec<usize> = tracked()
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    for addr in windows {
        let tb = unsafe { get_tb(addr as *mut GtkWindow) };
        if std::env::var_os("KIT_GTK_NOCSD_DEBUG").is_some() {
            atomical::log_diag!("kit-gtk-nocsd: window {addr:#x} titlebar={tb:p} show={show}");
        }
        if !tb.is_null() {
            unsafe { set_visible(tb, show) };
        }
    }
    0 // G_SOURCE_REMOVE
}

/// Forces GTK's own window corners square via a CSS override.
/// GTK clips its surface to the theme's `border-radius` on the
/// window node regardless of decoration mode, leaving transparent
/// notches at the bar/content junction that no compositor clip can
/// fill. A priority-900 provider zeroes the radius; applied once
/// per process from the present hook (main thread, display ready).
fn ensure_square_css() {
    static DONE: OnceLock<()> = OnceLock::new();
    if DONE.get().is_some() {
        return;
    }
    type CssNewFn = unsafe extern "C" fn() -> *mut c_void;
    // GTK3 takes a trailing GError**; GTK4 dropped it.
    type CssLoadFn3 = unsafe extern "C" fn(*mut c_void, *const c_char, isize, *mut c_void);
    type CssLoadFn4 = unsafe extern "C" fn(*mut c_void, *const c_char, isize);
    type GetMajorFn = unsafe extern "C" fn() -> u32;
    type DisplayDefaultFn = unsafe extern "C" fn() -> *mut c_void;
    type AddForDisplayFn = unsafe extern "C" fn(*mut c_void, *mut c_void, u32);
    type AddForScreenFn = unsafe extern "C" fn(*mut c_void, *mut c_void, u32);
    let Some(new_provider) = real::<CssNewFn>("gtk_css_provider_new") else {
        return;
    };
    let Some(display_default) = real::<DisplayDefaultFn>("gdk_display_get_default") else {
        return;
    };
    let provider = unsafe { new_provider() };
    if provider.is_null() {
        return;
    }
    let css = b"window { border-radius: 0px; } window.csd { border-radius: 0px; }\0";
    let gtk_major = real::<GetMajorFn>("gtk_get_major_version")
        .map_or(4, |f| unsafe { f() });
    if gtk_major <= 3 {
        let Some(load) = real::<CssLoadFn3>("gtk_css_provider_load_from_data") else {
            return;
        };
        unsafe {
            load(
                provider,
                css.as_ptr() as *const c_char,
                -1,
                std::ptr::null_mut(),
            )
        };
    } else {
        let Some(load) = real::<CssLoadFn4>("gtk_css_provider_load_from_data") else {
            return;
        };
        unsafe { load(provider, css.as_ptr() as *const c_char, -1) };
    }
    let display = unsafe { display_default() };
    if display.is_null() {
        return;
    }
    // GTK4: per-display providers. GTK3: per-screen (display fn
    // also exists there, but add_provider_for_screen is the API).
    if gtk_major >= 4 {
        if let Some(add) = real::<AddForDisplayFn>("gtk_style_context_add_provider_for_display") {
            unsafe { add(display, provider, 900) };
        }
    } else if let Some(screen_fn) = real::<DisplayDefaultFn>("gdk_screen_get_default") {
        let screen = unsafe { screen_fn() };
        if !screen.is_null() {
            if let Some(add) =
                real::<AddForScreenFn>("gtk_style_context_add_provider_for_screen")
            {
                unsafe { add(screen, provider, 900) };
            }
        }
    }
    let _ = DONE.set(());
}
