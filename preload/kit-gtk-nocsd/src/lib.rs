//! kit-gtk-nocsd: LD_PRELOAD shim that keeps GTK windows in.

#![allow(non_snake_case)]

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::OnceLock;

extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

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

fn is_adwaita_window(obj: *const c_void) -> bool {
    if obj.is_null() {
        return false;
    }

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

            static SET_VISIBLE: OnceLock<Option<unsafe extern "C" fn(*mut GtkWidget, bool)>> =
                OnceLock::new();
            if let Some(f) = cached(&SET_VISIBLE, "gtk_widget_set_visible") {
                unsafe { f(current, false) };
            }
        }
    }
    let _ = &SET_TB;

    let _ = &SET_DEC;
}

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

            static IDLE_ADD: OnceLock<
                Option<unsafe extern "C" fn(i32, unsafe extern "C" fn(*mut c_void) -> i32, *mut c_void, Option<unsafe extern "C" fn(*mut c_void)>) -> u32>,
            > = OnceLock::new();
            let add = IDLE_ADD.get_or_init(|| real("g_idle_add_full"));
            if let Some(f) = add {
                unsafe {
                    f(
                        200,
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
    0
}

fn ensure_square_css() {
    static DONE: OnceLock<()> = OnceLock::new();
    if DONE.get().is_some() {
        return;
    }
    type CssNewFn = unsafe extern "C" fn() -> *mut c_void;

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
