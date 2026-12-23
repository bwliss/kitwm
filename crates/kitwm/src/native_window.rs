//! SDL3 host window, input translation and Calloop event source for the
//! nested compositor backend. The legacy Smithay/winit GLES fallback lives in
//! `winit_gles` behind the optional `winit-gles` Cargo feature.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{anyhow, Context as _};
use calloop::{EventSource, PostAction, Readiness, Token, TokenFactory};
use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use sdl3::event::{Event as SdlEvent, WindowEvent as SdlWindowEvent};
use sdl3::keyboard::Scancode;
use sdl3::mouse::{MouseButton as SdlMouseButton, MouseWheelDirection};
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState, Device,
    DeviceCapability, Event, InputBackend, InputEvent, InputTime, KeyState, KeyboardKeyEvent,
    Keycode, PointerAxisEvent, PointerButtonEvent, PointerMotionAbsoluteEvent, TouchCancelEvent,
    TouchDownEvent, TouchEvent, TouchFrameEvent, TouchMotionEvent, TouchSlot, TouchUpEvent,
    UnusedEvent,
};
use smithay::utils::{Physical, Size};

fn get_monotonic_time() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_micros()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalPosition<T> {
    pub x: T,
    pub y: T,
}

impl<T> PhysicalPosition<T> {
    pub fn new(x: T, y: T) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementState {
    Pressed,
    Released,
}

/// Platform-neutral mouse button emitted by the SDL3 host window and IPC
/// injection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeMouseButton {
    Left,
    Right,
    Middle,
    Forward,
    Back,
    #[allow(dead_code)]
    Other(u16),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseScrollDelta {
    LineDelta(f32, f32),
    #[allow(dead_code)]
    PixelDelta(PhysicalPosition<f64>),
}

#[derive(Debug)]
pub struct NativeInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeDevice;

impl Device for NativeDevice {
    fn id(&self) -> String {
        "sdl3".into()
    }
    fn name(&self) -> String {
        "SDL3 host input".into()
    }
    fn has_capability(&self, capability: DeviceCapability) -> bool {
        matches!(
            capability,
            DeviceCapability::Keyboard | DeviceCapability::Pointer | DeviceCapability::Touch
        )
    }
    fn usb_id(&self) -> Option<(u32, u32)> {
        None
    }
    fn syspath(&self) -> Option<PathBuf> {
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    time: u64,
    key: u32,
    count: u32,
    state: ElementState,
}
#[derive(Debug, Clone, Copy)]
pub struct MotionEvent {
    time: u64,
    position: PhysicalPosition<f64>,
    size: (f64, f64),
}
#[derive(Debug, Clone, Copy)]
pub struct WheelEvent {
    time: u64,
    delta: MouseScrollDelta,
}
#[derive(Debug, Clone, Copy)]
pub struct ButtonEvent {
    time: u64,
    button: NativeMouseButton,
    state: ElementState,
}
#[derive(Debug, Clone, Copy)]
pub struct TouchPositionEvent {
    time: u64,
    id: u64,
    position: PhysicalPosition<f64>,
    size: (f64, f64),
}
#[derive(Debug, Clone, Copy)]
pub struct TouchEndEvent {
    time: u64,
    id: u64,
}
#[derive(Debug, Clone, Copy)]
pub struct TouchFrame {
    time: u64,
}

impl KeyEvent {
    /// Synthetic key event for IPC input injection. `code` is the Linux
    /// evdev keycode (the same value libinput reports), not an XKB
    /// keycode: `KeyboardKeyEvent::key_code` adds the +8 offset.
    pub fn synthetic(code: u32, pressed: bool) -> Self {
        Self {
            time: get_monotonic_time(),
            key: code,
            count: u32::from(pressed),
            state: if pressed {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
        }
    }
}

impl MotionEvent {
    /// Synthetic absolute pointer motion. `width`/`height` describe the
    /// coordinate space of `x`/`y`; pass the output's logical size to
    /// address logical output coordinates.
    pub fn synthetic(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            time: get_monotonic_time(),
            position: PhysicalPosition::new(x, y),
            size: (width.max(1.0), height.max(1.0)),
        }
    }
}

impl WheelEvent {
    /// Synthetic scroll in line units (positive y = up, positive x =
    /// right, matching the host window wheel path).
    pub fn synthetic_lines(x: f64, y: f64) -> Self {
        Self {
            time: get_monotonic_time(),
            delta: MouseScrollDelta::LineDelta(x as f32, y as f32),
        }
    }
}

impl ButtonEvent {
    /// Synthetic mouse button press/release.
    pub fn synthetic(button: NativeMouseButton, pressed: bool) -> Self {
        Self {
            time: get_monotonic_time(),
            button,
            state: if pressed {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
        }
    }
}

macro_rules! input_event {
    ($ty:ty) => {
        impl Event<NativeInput> for $ty {
            fn time(&self) -> InputTime {
                InputTime::from_micros(self.time)
            }
            fn device(&self) -> NativeDevice {
                NativeDevice
            }
        }
    };
}
input_event!(KeyEvent);
input_event!(MotionEvent);
input_event!(WheelEvent);
input_event!(ButtonEvent);
input_event!(TouchPositionEvent);
input_event!(TouchEndEvent);
input_event!(TouchFrame);

impl KeyboardKeyEvent<NativeInput> for KeyEvent {
    fn key_code(&self) -> Keycode {
        (self.key + 8).into()
    }
    fn state(&self) -> KeyState {
        match self.state {
            ElementState::Pressed => KeyState::Pressed,
            ElementState::Released => KeyState::Released,
        }
    }
    fn count(&self) -> u32 {
        self.count
    }
}
impl AbsolutePositionEvent<NativeInput> for MotionEvent {
    fn x(&self) -> f64 {
        self.position.x
    }
    fn y(&self) -> f64 {
        self.position.y
    }
    fn x_transformed(&self, width: i32) -> f64 {
        (self.position.x / self.size.0 * width as f64).max(0.0)
    }
    fn y_transformed(&self, height: i32) -> f64 {
        (self.position.y / self.size.1 * height as f64).max(0.0)
    }
}
impl PointerMotionAbsoluteEvent<NativeInput> for MotionEvent {}
impl PointerAxisEvent<NativeInput> for WheelEvent {
    fn amount(&self, axis: Axis) -> Option<f64> {
        match (axis, self.delta) {
            (Axis::Horizontal, MouseScrollDelta::PixelDelta(delta)) => Some(-delta.x),
            (Axis::Vertical, MouseScrollDelta::PixelDelta(delta)) => Some(-delta.y),
            _ => None,
        }
    }
    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        match (axis, self.delta) {
            (Axis::Horizontal, MouseScrollDelta::LineDelta(x, _)) => Some(-f64::from(x) * 120.0),
            (Axis::Vertical, MouseScrollDelta::LineDelta(_, y)) => Some(-f64::from(y) * 120.0),
            _ => None,
        }
    }
    fn source(&self) -> AxisSource {
        match self.delta {
            MouseScrollDelta::LineDelta(..) => AxisSource::Wheel,
            MouseScrollDelta::PixelDelta(..) => AxisSource::Continuous,
        }
    }
    fn relative_direction(&self, _: Axis) -> AxisRelativeDirection {
        AxisRelativeDirection::Identical
    }
}
impl PointerButtonEvent<NativeInput> for ButtonEvent {
    fn button_code(&self) -> u32 {
        match self.button {
            NativeMouseButton::Left => 0x110,
            NativeMouseButton::Right => 0x111,
            NativeMouseButton::Middle => 0x112,
            NativeMouseButton::Forward => 0x115,
            NativeMouseButton::Back => 0x116,
            NativeMouseButton::Other(button) => u32::from(button).saturating_add(0x113),
        }
    }
    fn state(&self) -> ButtonState {
        match self.state {
            ElementState::Pressed => ButtonState::Pressed,
            ElementState::Released => ButtonState::Released,
        }
    }
}
impl AbsolutePositionEvent<NativeInput> for TouchPositionEvent {
    fn x(&self) -> f64 {
        self.position.x
    }
    fn y(&self) -> f64 {
        self.position.y
    }
    fn x_transformed(&self, width: i32) -> f64 {
        (self.position.x / self.size.0 * width as f64).max(0.0)
    }
    fn y_transformed(&self, height: i32) -> f64 {
        (self.position.y / self.size.1 * height as f64).max(0.0)
    }
}
impl TouchEvent<NativeInput> for TouchPositionEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}
impl TouchDownEvent<NativeInput> for TouchPositionEvent {}
impl TouchMotionEvent<NativeInput> for TouchPositionEvent {}
impl TouchEvent<NativeInput> for TouchEndEvent {
    fn slot(&self) -> TouchSlot {
        Some(self.id as u32).into()
    }
}
impl TouchUpEvent<NativeInput> for TouchEndEvent {}
impl TouchCancelEvent<NativeInput> for TouchEndEvent {}
impl TouchFrameEvent<NativeInput> for TouchFrame {}

impl InputBackend for NativeInput {
    type Device = NativeDevice;
    type KeyboardKeyEvent = KeyEvent;
    type PointerAxisEvent = WheelEvent;
    type PointerButtonEvent = ButtonEvent;
    type PointerMotionEvent = UnusedEvent;
    type PointerMotionAbsoluteEvent = MotionEvent;
    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GesturePinchBeginEvent = UnusedEvent;
    type GesturePinchUpdateEvent = UnusedEvent;
    type GesturePinchEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;
    type TouchDownEvent = TouchPositionEvent;
    type TouchUpEvent = TouchEndEvent;
    type TouchMotionEvent = TouchPositionEvent;
    type TouchCancelEvent = TouchEndEvent;
    type TouchFrameEvent = TouchFrame;
    type TabletToolAxisEvent = UnusedEvent;
    type TabletToolProximityEvent = UnusedEvent;
    type TabletToolTipEvent = UnusedEvent;
    type TabletToolButtonEvent = UnusedEvent;
    type SwitchToggleEvent = UnusedEvent;
    type SpecialEvent = UnusedEvent;
}

#[derive(Debug)]
pub enum NativeWindowEvent {
    Resized(Size<i32, Physical>),
    Input(InputEvent<NativeInput>),
    Focus,
    Redraw,
    CloseRequested,
}

/// Cloneable handle to the SDL3 host window used by the Vulkan nested backend.
#[derive(Clone)]
pub struct HostWindow {
    window: sdl3::video::Window,
    window_id: u32,
    redraw_requested: Arc<AtomicBool>,
}

impl HostWindow {
    /// Pixel dimensions of the host drawable.
    pub fn surface_size(&self) -> Size<i32, Physical> {
        let (width, height) = self.window.size_in_pixels();
        ((width.max(1) as i32), (height.max(1) as i32)).into()
    }

    /// Requests a redraw on the next event-source poll.
    pub fn request_redraw(&self) {
        self.redraw_requested.store(true, Ordering::SeqCst);
    }

    #[allow(dead_code)]
    pub fn window_id(&self) -> u32 {
        self.window_id
    }

    /// Borrows the SDL window drawable; `pre_present_notify` is not needed
    /// because SDL3 presents directly through the compositor surface.
    #[allow(dead_code)]
    pub fn present_notify(&self) {}

    /// Raw handles for Vulkan surface creation (Wayland, X11/Xlib).
    pub fn raw_handles(&self) -> anyhow::Result<(RawWindowHandle, RawDisplayHandle)> {
        let window_handle = self
            .window
            .window_handle()
            .context("SDL3 window has no raw window handle")?
            .as_raw();
        let display_handle = self
            .window
            .display_handle()
            .context("SDL3 window has no raw display handle")?
            .as_raw();
        Ok((window_handle, display_handle))
    }

    /// Converts SDL window-coordinate pointer values to pixel coordinates.
    fn pointer_scale(&self) -> (f64, f64) {
        let (pixel_w, pixel_h) = self.window.size_in_pixels();
        let (logical_w, logical_h) = self.window.size();
        let sx = f64::from(pixel_w) / f64::from(logical_w.max(1));
        let sy = f64::from(pixel_h) / f64::from(logical_h.max(1));
        (sx.max(1.0), sy.max(1.0))
    }

    fn pointer_size(&self) -> (f64, f64) {
        let (pixel_w, pixel_h) = self.window.size_in_pixels();
        (f64::from(pixel_w.max(1)), f64::from(pixel_h.max(1)))
    }
}

/// Owns the SDL3 video context, window, event pump and Calloop bridge.
pub struct NativeWindowLoop {
    host: HostWindow,
    _sdl: sdl3::Sdl,
    _video: sdl3::VideoSubsystem,
    pump: sdl3::EventPump,
    key_count: u32,
    pending: Vec<NativeWindowEvent>,
    fake_token: Option<Token>,
}

impl NativeWindowLoop {
    pub fn create(
        title: &str,
        width: u32,
        height: u32,
    ) -> anyhow::Result<(HostWindow, Self)> {
        let sdl = sdl3::init().map_err(|err| anyhow!("SDL3 init failed: {err}"))?;
        let video = sdl.video().map_err(|err| anyhow!("SDL3 video init failed: {err}"))?;
        let mut builder = video.window(title, width.max(1), height.max(1));
        builder.vulkan().resizable();
        let window = builder.build().map_err(|err| anyhow!("SDL3 window creation failed: {err}"))?;
        let window_id = window.id();
        let pump = sdl.event_pump().map_err(|err| anyhow!("SDL3 event pump failed: {err}"))?;
        let redraw_requested = Arc::new(AtomicBool::new(true));
        let host = HostWindow {
            window,
            window_id,
            redraw_requested,
        };
        let mut pending = Vec::new();
        pending.push(NativeWindowEvent::Input(InputEvent::DeviceAdded {
            device: NativeDevice,
        }));
        let event_loop = Self {
            host: host.clone(),
            _sdl: sdl,
            _video: video,
            pump,
            key_count: 0,
            pending,
            fake_token: None,
        };
        Ok((host, event_loop))
    }

    fn dims(&self) -> (f64, f64) {
        self.host.pointer_size()
    }

    fn pointer_position(&self, x: f32, y: f32) -> PhysicalPosition<f64> {
        let (sx, sy) = self.host.pointer_scale();
        PhysicalPosition::new(f64::from(x) * sx, f64::from(y) * sy)
    }

    fn push_touch_frame(&mut self, time: u64) {
        self.pending.push(NativeWindowEvent::Input(InputEvent::TouchFrame {
            event: TouchFrame { time },
        }));
    }

    /// Drains SDL events into semantic compositor input/window events.
    fn poll(&mut self) {
        let mut events = Vec::new();
        while let Some(event) = self.pump.poll_event() {
            events.push(event);
        }
        for event in events {
            self.handle_event(event);
        }
        if self.host.redraw_requested.swap(false, Ordering::SeqCst) {
            self.pending.push(NativeWindowEvent::Redraw);
        }
    }

    fn handle_event(&mut self, event: SdlEvent) {
        let time = get_monotonic_time();
        match event {
            SdlEvent::Quit { .. } => self.pending.push(NativeWindowEvent::CloseRequested),
            SdlEvent::Window {
                window_id, win_event, ..
            } if window_id == self.host.window_id => match win_event {
                SdlWindowEvent::Resized(_, _)
                | SdlWindowEvent::PixelSizeChanged(_, _) => {
                    self.pending.push(NativeWindowEvent::Resized(self.host.surface_size()));
                }
                SdlWindowEvent::CloseRequested => {
                    self.pending.push(NativeWindowEvent::CloseRequested);
                }
                SdlWindowEvent::Exposed => self.host.request_redraw(),
                SdlWindowEvent::FocusGained | SdlWindowEvent::FocusLost => {
                    self.pending.push(NativeWindowEvent::Focus);
                }
                _ => {}
            },
            SdlEvent::KeyDown {
                window_id,
                scancode,
                repeat,
                ..
            } if window_id == self.host.window_id && !repeat => {
                let Some(scancode) = scancode else { return };
                let key = scancode_to_evdev(scancode);
                if key == 0 {
                    return;
                }
                self.key_count += 1;
                let count = self.key_count;
                self.pending.push(NativeWindowEvent::Input(InputEvent::Keyboard {
                    event: KeyEvent {
                        time,
                        key,
                        count,
                        state: ElementState::Pressed,
                    },
                }));
            }
            SdlEvent::KeyUp {
                window_id,
                scancode,
                ..
            } if window_id == self.host.window_id => {
                let Some(scancode) = scancode else { return };
                let key = scancode_to_evdev(scancode);
                if key == 0 {
                    return;
                }
                self.key_count = self.key_count.saturating_sub(1);
                let count = self.key_count;
                self.pending.push(NativeWindowEvent::Input(InputEvent::Keyboard {
                    event: KeyEvent {
                        time,
                        key,
                        count,
                        state: ElementState::Released,
                    },
                }));
            }
            SdlEvent::MouseMotion {
                window_id, x, y, ..
            } if window_id == self.host.window_id => {
                let position = self.pointer_position(x, y);
                let size = self.dims();
                self.pending.push(NativeWindowEvent::Input(
                    InputEvent::PointerMotionAbsolute {
                        event: MotionEvent { time, position, size },
                    },
                ));
            }
            SdlEvent::MouseButtonDown {
                window_id,
                mouse_btn,
                x,
                y,
                ..
            } if window_id == self.host.window_id => {
                let position = self.pointer_position(x, y);
                let size = self.dims();
                match sdl_mouse_button(mouse_btn) {
                    Some(button) => self.pending.push(NativeWindowEvent::Input(
                        InputEvent::PointerButton {
                            event: ButtonEvent {
                                time,
                                button,
                                state: ElementState::Pressed,
                            },
                        },
                    )),
                    None => {
                        let id = 0;
                        self.pending.push(NativeWindowEvent::Input(InputEvent::TouchDown {
                            event: TouchPositionEvent { time, id, position, size },
                        }));
                        self.push_touch_frame(time);
                    }
                }
            }
            SdlEvent::MouseButtonUp {
                window_id,
                mouse_btn,
                x,
                y,
                ..
            } if window_id == self.host.window_id => {
                let _position = self.pointer_position(x, y);
                let _size = self.dims();
                match sdl_mouse_button(mouse_btn) {
                    Some(button) => self.pending.push(NativeWindowEvent::Input(
                        InputEvent::PointerButton {
                            event: ButtonEvent {
                                time,
                                button,
                                state: ElementState::Released,
                            },
                        },
                    )),
                    None => {
                        let id = 0;
                        self.pending.push(NativeWindowEvent::Input(InputEvent::TouchUp {
                            event: TouchEndEvent { time, id },
                        }));
                        self.push_touch_frame(time);
                    }
                }
            }
            SdlEvent::MouseWheel {
                window_id,
                x,
                y,
                direction,
                ..
            } if window_id == self.host.window_id => {
                let sign = if direction == MouseWheelDirection::Flipped { -1.0 } else { 1.0 };
                self.pending.push(NativeWindowEvent::Input(InputEvent::PointerAxis {
                    event: WheelEvent {
                        time,
                        delta: MouseScrollDelta::LineDelta(
                            (x * sign) as f32,
                            (y * sign) as f32,
                        ),
                    },
                }));
            }
            SdlEvent::FingerDown {
                window_id,
                finger_id,
                x,
                y,
                ..
            } if window_id == self.host.window_id => {
                let (size_w, size_h) = self.dims();
                let (sx, sy) = self.host.pointer_scale();
                let position = PhysicalPosition::new(
                    f64::from(x) * f64::from(size_w as u32) * sx,
                    f64::from(y) * f64::from(size_h as u32) * sy,
                );
                self.pending.push(NativeWindowEvent::Input(InputEvent::TouchDown {
                    event: TouchPositionEvent {
                        time,
                        id: finger_id,
                        position,
                        size: (size_w, size_h),
                    },
                }));
                self.push_touch_frame(time);
            }
            SdlEvent::FingerMotion {
                window_id,
                finger_id,
                x,
                y,
                ..
            } if window_id == self.host.window_id => {
                let (size_w, size_h) = self.dims();
                let (sx, sy) = self.host.pointer_scale();
                let position = PhysicalPosition::new(
                    f64::from(x) * f64::from(size_w as u32) * sx,
                    f64::from(y) * f64::from(size_h as u32) * sy,
                );
                self.pending.push(NativeWindowEvent::Input(InputEvent::TouchMotion {
                    event: TouchPositionEvent {
                        time,
                        id: finger_id,
                        position,
                        size: (size_w, size_h),
                    },
                }));
                self.push_touch_frame(time);
            }
            SdlEvent::FingerUp {
                window_id,
                finger_id,
                ..
            } if window_id == self.host.window_id => {
                self.pending.push(NativeWindowEvent::Input(InputEvent::TouchUp {
                    event: TouchEndEvent { time, id: finger_id },
                }));
                self.push_touch_frame(time);
            }
            SdlEvent::FingerCanceled {
                window_id,
                finger_id,
                ..
            } if window_id == self.host.window_id => {
                self.pending.push(NativeWindowEvent::Input(InputEvent::TouchCancel {
                    event: TouchEndEvent { time, id: finger_id },
                }));
                self.push_touch_frame(time);
            }
            _ => {}
        }
    }
}

fn sdl_mouse_button(button: SdlMouseButton) -> Option<NativeMouseButton> {
    match button {
        SdlMouseButton::Left => Some(NativeMouseButton::Left),
        SdlMouseButton::Right => Some(NativeMouseButton::Right),
        SdlMouseButton::Middle => Some(NativeMouseButton::Middle),
        SdlMouseButton::X1 => Some(NativeMouseButton::Back),
        SdlMouseButton::X2 => Some(NativeMouseButton::Forward),
        SdlMouseButton::Unknown => None,
    }
}

impl EventSource for NativeWindowLoop {
    type Event = NativeWindowEvent;
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;
    const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

    fn before_sleep(&mut self) -> calloop::Result<Option<(Readiness, Token)>> {
        self.poll();
        Ok(if self.pending.is_empty() {
            None
        } else {
            self.fake_token.map(|token| (Readiness::EMPTY, token))
        })
    }

    fn process_events<F>(
        &mut self,
        _: Readiness,
        _: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        for event in self.pending.drain(..) {
            callback(event, &mut ());
        }
        self.poll();
        Ok(PostAction::Continue)
    }

    fn register(
        &mut self,
        _poll: &mut calloop::Poll,
        tokens: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.fake_token = Some(tokens.token());
        Ok(())
    }

    fn reregister(
        &mut self,
        _poll: &mut calloop::Poll,
        _tokens: &mut TokenFactory,
    ) -> calloop::Result<()> {
        Ok(())
    }

    fn unregister(&mut self, _poll: &mut calloop::Poll) -> calloop::Result<()> {
        Ok(())
    }
}

/// Maps an SDL3 HID-usage scancode to a Linux evdev keycode.
fn scancode_to_evdev(scancode: Scancode) -> u32 {
    use Scancode::*;
    match scancode {
        A => 30, B => 48, C => 46, D => 32, E => 18, F => 33, G => 34, H => 35,
        I => 23, J => 36, K => 37, L => 38, M => 50, N => 49, O => 24, P => 25,
        Q => 16, R => 19, S => 31, T => 20, U => 22, V => 47, W => 17, X => 45,
        Y => 21, Z => 44,
        _1 => 2, _2 => 3, _3 => 4, _4 => 5, _5 => 6, _6 => 7, _7 => 8, _8 => 9,
        _9 => 10, _0 => 11,
        Return | KpEnter => 28, Escape => 1, Backspace => 14, Tab => 15, Space => 57,
        Minus => 12, Equals => 13, LeftBracket => 26, RightBracket => 27,
        Backslash | NonUsHash => 43, Semicolon => 39, Apostrophe => 40, Grave => 41,
        Comma => 51, Period | KpPeriod => 52, Slash => 53, CapsLock => 58,
        F1 => 59, F2 => 60, F3 => 61, F4 => 62, F5 => 63, F6 => 64, F7 => 65,
        F8 => 66, F9 => 67, F10 => 68, F11 => 87, F12 => 88,
        PrintScreen => 99, ScrollLock => 70, Pause => 119, Insert => 110, Home => 102,
        PageUp => 104, Delete => 111, End => 107, PageDown => 109,
        Right => 106, Left => 105, Down => 108, Up => 103,
        NumLockClear => 69, KpDivide => 98, KpMultiply => 55, KpMinus => 74,
        KpPlus => 78, Kp0 => 82, Kp1 => 79, Kp2 => 80, Kp3 => 81, Kp4 => 75,
        Kp5 => 76, Kp6 => 77, Kp7 => 71, Kp8 => 72, Kp9 => 73, KpEquals => 117,
        LCtrl => 29, LShift => 42, LAlt => 56, LGui => 125, RCtrl => 97,
        RShift => 54, RAlt => 100, RGui => 126, Application | Menu => 127,
        Mute => 113, VolumeDown => 114, VolumeUp => 115,
        MediaNextTrack => 163, MediaPreviousTrack => 165, MediaStop => 166,
        MediaPlayPause => 164, Power => 116, Sleep => 142, Wake => 143,
        KpComma => 121, International1 => 89, International2 => 90,
        International3 => 91, International4 => 92, International5 => 93,
        F13 => 183, F14 => 184, F15 => 185, F16 => 186, F17 => 187,
        F18 => 188, F19 => 189, F20 => 190, F21 => 191, F22 => 192,
        F23 => 193, F24 => 194,
        _ => 0,
    }
}
