#![allow(irrefutable_let_patterns)]

mod handlers;

mod anim_tree;
mod appicon;
mod auth;
mod bindings;
mod cursor;
mod decor;
mod drm;
mod scanout;
mod error_overlay;
mod expression;
mod fonts;
mod genie;
#[allow(dead_code)]
mod genie_warp;
mod grabs;
mod input;
mod input_ext;
mod keybinds_sync;
mod lock_screen;
mod native_window;
mod nested;
mod nested_vk;
#[cfg(feature = "winit-gles")]
mod winit_gles;
mod output_ext;
mod rules;
mod scene;
mod settings;
mod state;
mod titlebar;
mod titlebar_frame;
mod ui;
mod view;
mod window_frame;
mod workspace;
mod workspaces;
mod xcursor;

use std::path::PathBuf;
use std::process::Command;

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
pub use state::Kitwm;

const HELP: &str = "\
kitwm — Kit's Wayland compositor (development build)

usage: kitwm [options]

  -c, --command <cmd>   run <cmd> with sh -c once the socket is ready
  -s, --socket <name>   use a specific Wayland socket name
      --config <path>   load this Python configuration file
      --xwayland-display <n>
                        use X11 display :<n> for XWayland
      --no-lazy-xwayland
                        spawn XWayland eagerly at startup
      --no-embedded-shell
                        always spawn bwliss-shell as a separate process
      --window-size <WxH> nested window size (default 1280x800)
      --drm             run on a direct display from a VT
      --version         print the version
  -h, --help            show this help
";

#[derive(Debug)]
struct Options {
    command: Option<String>,
    socket: Option<String>,
    config: Option<PathBuf>,
    drm: bool,
    xwayland_display: Option<u32>,
    lazy_xwayland: bool,
    embedded_shell: bool,
    window_size: Option<(u32, u32)>,
}

impl Default for Options {
    fn default() -> Self {
        let env_bool = |name: &str, default: bool| -> bool {
            match std::env::var(name) {
                Ok(v) => !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "no" | "off"
                ),
                Err(_) => default,
            }
        };
        Self {
            command: None,
            socket: None,
            config: None,
            drm: false,
            xwayland_display: None,
            lazy_xwayland: env_bool("KIT_LAZY_XWAYLAND", true),
            embedded_shell: env_bool("KIT_EMBEDDED_SHELL", !separate_processes_wanted()),
            window_size: None,
        }
    }
}

/// Whether the "Separate processes" setting is on. The shell then runs outside
/// the compositor and splits itself up.
fn separate_processes_wanted() -> bool {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .and_then(|dir| std::fs::read(dir.join("bwliss/preferences.json")).ok())
        .is_some_and(|bytes| separate_processes_in(&bytes))
}

fn separate_processes_in(preferences: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(preferences)
        .ok()
        .and_then(|prefs| prefs.get("processIsolation")?.as_bool())
        .unwrap_or(false)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_logging();
    let options = parse_args()?;

    let config_path = find_python_config(options.config.as_deref());
    let mut event_loop: EventLoop<Kitwm> = EventLoop::try_new()?;
    let display: Display<Kitwm> = Display::new()?;
    let mut state = Kitwm::new(
        &mut event_loop,
        display,
        options.socket.as_deref(),
        settings::Settings::default(),
    );
    state.config_path = config_path.clone();
    state.lazy_xwayland = options.lazy_xwayland;
    state.embedded_shell = options.embedded_shell;

    unsafe {
        if std::env::var_os("BWLISS_PACKAGED_SESSION").is_none() {
            std::env::set_var("XDG_CURRENT_DESKTOP", "Kit");
        }
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
        if let Some(path) = state.ipc_path() {
            std::env::set_var("KIT_INSTANCE_SIGNATURE", path);
        }
        if let Some(display) = options.xwayland_display {
            std::env::set_var("KIT_XWAYLAND_DISPLAY", display.to_string());
        }
    }

    tracing::info!(socket = ?state.socket_name, "kitwm is ready");
    state.start_python_config();

    if options.drm {
        // Clear WAYLAND_DISPLAY until DRM/Vulkan init finishes so Vulkan layers
        // (e.g. device_select) cannot connect to our unserved socket and deadlock.
        unsafe {
            std::env::remove_var("WAYLAND_DISPLAY");
        }
        return crate::drm::run_drm(&mut event_loop, &mut state, options.command);
    }

    crate::nested::init_nested(&mut event_loop, &mut state, options.window_size)?;
    unsafe {
        std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    }

    let mut embedded_shell = if state.embedded_shell {
        options.command.as_deref().and_then(|cmd| {
            state
                .shared_vk_ctx
                .as_ref()
                .and_then(|ctx| crate::drm::EmbeddedShell::try_spawn(cmd, ctx))
        })
    } else {
        None
    };
    if embedded_shell.is_none() {
        if let Some(command) = options.command {
            spawn(command);
        }
    }

    event_loop.run(None, &mut state, move |_| {})?;
    if let Some(shell) = embedded_shell.take() {
        shell.stop_and_join();
    }
    state.cleanup_xwayland();
    state.shared_vk_ctx = None;
    Ok(())
}

fn parse_args() -> Result<Options, Box<dyn std::error::Error>> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--command" => {
                options.command = Some(args.next().ok_or("--command needs a value")?);
            }
            "-s" | "--socket" => {
                options.socket = Some(args.next().ok_or("--socket needs a value")?);
            }
            "--drm" => {
                options.drm = true;
            }
            "--config" => {
                options.config = Some(PathBuf::from(args.next().ok_or("--config needs a value")?));
            }
            "--window-size" => {
                let value = args.next().ok_or("--window-size needs a value")?;
                let (w, h) = value
                    .split_once('x')
                    .ok_or("--window-size expects WIDTHxHEIGHT")?;
                options.window_size = Some((w.parse()?, h.parse()?));
            }
            "--xwayland-display" => {
                options.xwayland_display = Some(
                    args.next()
                        .ok_or("--xwayland-display needs a value")?
                        .parse()?,
                );
            }
            "--no-lazy-xwayland" => {
                options.lazy_xwayland = false;
            }
            "--no-embedded-shell" => {
                options.embedded_shell = false;
            }
            "--version" | "-V" => {
                println!("kitwm {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}\n\n{HELP}").into()),
        }
    }
    Ok(options)
}

fn find_python_config(explicit: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(PathBuf::from(path));
    }
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    let candidate = config_home.join("kit/config.py");
    candidate.exists().then_some(candidate)
}

fn spawn(command: String) {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&command);
    crate::state::reset_child_signal_mask(&mut cmd);
    crate::state::strip_auto_vk_driver_files(&mut cmd);
    match cmd.spawn() {
        Ok(child) => tracing::info!(pid = child.id(), %command, "spawned command"),
        Err(err) => tracing::error!(%command, ?err, "failed to spawn command"),
    }
}

fn init_logging() {
    let default_filter = if std::env::var_os("KIT_ZDEBUG").is_some() {
        "kitwm=debug,smithay=warn"
    } else {
        "kitwm=info,smithay=warn"
    };
    atomical::logging::tracing_bridge::init_tracing(default_filter);
}

#[cfg(test)]
mod tests {
    use super::separate_processes_in;

    #[test]
    fn separate_processes_only_when_switched_on() {
        assert!(separate_processes_in(br#"{"processIsolation":true}"#));
        assert!(!separate_processes_in(br#"{"processIsolation":false}"#));
        assert!(!separate_processes_in(b"{}"));
        assert!(!separate_processes_in(b"not json"));
    }
}
