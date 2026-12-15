//! Threaded Unix-socket server.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use calloop::channel::Sender as LoopSender;

use crate::protocol::Request;

/// One request delivered to the compositor loop.
#[derive(Debug)]
pub struct Message {
    /// Parsed request.
    pub request: Request,
    /// Reply channel; the loop sends one response string.
    pub reply: std::sync::mpsc::SyncSender<String>,
}

/// A running IPC server.
#[derive(Debug)]
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    events: EventBus,
}

/// Fan-out channel for compositor events such as `watch genie` completions.
#[derive(Clone, Debug, Default)]
pub struct EventBus {
    subscribers: Arc<Mutex<Vec<SyncSender<String>>>>,
}

impl EventBus {
    /// Registers a subscriber. Dropping the receiver unregisters it lazily.
    #[must_use]
    pub fn subscribe(&self) -> Receiver<String> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(64);
        self.subscribers.lock().unwrap().push(sender);
        receiver
    }

    /// Sends one JSON line to every live subscriber.
    pub fn publish(&self, message: String) {
        let mut subscribers = self.subscribers.lock().unwrap();
        subscribers.retain(|sender| sender.try_send(message.clone()).is_ok());
    }
}

impl Server {
    /// Starts listening on `path` and forwarding requests to `requests`.
    pub fn start(path: PathBuf, requests: LoopSender<Message>) -> io::Result<Self> {
        let listener = bind(&path)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let events = EventBus::default();
        let events_thread = events.clone();
        let thread = thread::Builder::new()
            .name("kit-ipc".into())
            .spawn(move || accept_loop(listener, requests, stop_thread, events_thread))?;
        tracing::info!(path = %path.display(), "IPC socket ready");
        Ok(Self {
            path,
            stop,
            thread: Some(thread),
            events,
        })
    }

    /// The socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Event bus for push subscriptions.
    #[must_use]
    pub fn events(&self) -> EventBus {
        self.events.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn bind(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    // Input injection and dispatchers are user-permissioned: only the
    // owning user may connect to the IPC socket.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    Ok(listener)
}

fn accept_loop(
    listener: UnixListener,
    requests: LoopSender<Message>,
    stop: Arc<AtomicBool>,
    events: EventBus,
) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _addr)) => {
                // A watch connection can stay open indefinitely; never let it
                // block ordinary requests (or other watches).
                let requests = requests.clone();
                let events = events.clone();
                thread::spawn(move || {
                    if let Err(err) = handle_client(stream, &requests, &events) {
                        tracing::debug!(?err, "IPC client failed");
                    }
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                tracing::warn!(?err, "IPC accept failed");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn handle_client(
    mut stream: UnixStream,
    requests: &LoopSender<Message>,
    events: &EventBus,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let line = read_line(&mut stream)?;
    let request = match Request::parse(&line) {
        Ok(request) => request,
        Err(err) => {
            write_json(&mut stream, &format!(r#"{{"error":"{err}"}}"#))?;
            return Ok(());
        }
    };

    if let Request::Watch { sub, args } = request {
        if sub == "genie" {
            return watch_genie(stream, events);
        }
        return watch_client(stream, requests, events, sub, args);
    }
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    if requests
        .send(Message {
            request,
            reply: reply_tx,
        })
        .is_err()
    {
        return Ok(());
    }
    let response = reply_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|_| r#"{"error":"compositor did not answer"}"#.to_string());
    write_json(&mut stream, &response)
}

/// Streams genie completion events, the same event shape mango's dock shells
/// consume: `{"event":"done","id":...,"appid":...,"restore":...}`.
fn watch_genie(mut stream: UnixStream, events: &EventBus) -> io::Result<()> {
    let receiver = events.subscribe();
    loop {
        match receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(message) => {
                if write_json(&mut stream, &message).is_err() {
                    return Ok(());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Keeps a watch subscription alive by re-sending the corresponding `get`
/// query whenever the compositor pings the event bus (state changed), and
/// at a 500ms fallback cadence otherwise. Identical payloads are suppressed
/// so bars only see real changes.
fn watch_client(
    mut stream: UnixStream,
    requests: &LoopSender<Message>,
    events: &EventBus,
    sub: String,
    args: Vec<String>,
) -> io::Result<()> {
    let wake = events.subscribe();
    let mut last: Option<String> = None;
    loop {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        if requests
            .send(Message {
                request: Request::Get {
                    sub: sub.clone(),
                    args: args.clone(),
                },
                reply: reply_tx,
            })
            .is_err()
        {
            return Ok(());
        }
        let response = match reply_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(response) => response,
            Err(_) => r#"{"error":"compositor did not answer"}"#.to_string(),
        };
        if last.as_deref() != Some(response.as_str()) {
            if write_json(&mut stream, &response).is_err() {
                return Ok(());
            }
            last = Some(response);
        }
        match wake.recv_timeout(Duration::from_millis(500)) {
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

fn read_line(stream: &mut UnixStream) -> io::Result<String> {
    let mut buffer = Vec::with_capacity(256);
    let mut byte = [0_u8; 1];
    while buffer.len() < 1024 * 1024 {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                buffer.push(byte[0]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    String::from_utf8(buffer)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "request is not UTF-8"))
}

fn write_json(stream: &mut UnixStream, body: &str) -> io::Result<()> {
    stream.write_all(body.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()
}
