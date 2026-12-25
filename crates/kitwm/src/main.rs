#![allow(irrefutable_let_patterns)]

mod handlers;

mod anim_tree;
mod appicon;
mod auth;
mod bindings;
mod cursor;
mod decor;
mod drm;
mod error_overlay;
mod expression;
mod fonts;
mod genie;
#[allow(dead_code)] // warp seam: consumed by the window_frame integration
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
      --window-size <WxH> nested window size (default 1280x800)
      --version         print the version
  -h, --help            show this help
";

#[derive(Debug, Default)]
struct Options {
    command: Option<String>,
    socket: Option<String>,
    config: Option<PathBuf>,
    drm: bool,
    xwayland_display: Option<u32>,
    window_size: Option<(u32, u32)>,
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

    // Safety: single-threaded startup before any client is spawned.
    unsafe {
        std::env::set_var("XDG_CURRENT_DESKTOP", "Kit");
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
        // Point children at this compositor, not the host session.
        unsafe {
            std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
        }
        return crate::drm::run_drm(&mut event_loop, &mut state);
    }

    // Open an SDL3 Wayland/X11 window for the nested compositor. This must happen
    // before WAYLAND_DISPLAY points at Kit's own socket so SDL connects to the
    // host compositor, not the compositor that is creating it.
    crate::nested::init_nested(&mut event_loop, &mut state, options.window_size)?;
    unsafe {
        std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    }

    if let Some(command) = options.command {
        spawn(command);
    }

    event_loop.run(None, &mut state, move |_| {})?;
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
    match cmd.spawn() {
        Ok(child) => tracing::info!(pid = child.id(), %command, "spawned command"),
        Err(err) => tracing::error!(%command, ?err, "failed to spawn command"),
    }
}

fn init_logging() {
    let filter =
        std::env::var("RUST_LOG").unwrap_or_else(|_| {
            // Debug by default cost a formatted line per present (the
            // cursor-only copy warning alone reached six figures a
            // session); info keeps startup/reload/bind diagnostics.
            if std::env::var_os("KIT_ZDEBUG").is_some() {
                "kitwm=debug,smithay=warn".to_string()
            } else {
                "kitwm=info,smithay=warn".to_string()
            }
        });
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .init();
}
