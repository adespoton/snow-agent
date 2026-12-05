//! Headless mode: run the emulator without a visible GUI window.
//! `--headless` runs the emulator with no window.
//! `--viewer` runs headless and additionally serves the framebuffer via
//! wayshare (Apple Remote Desktop-compatible RFB/RDP server).
//!
//! https://github.com/wesleygrimes/wayshare

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use log::{error, info, warn};
use snow_core::renderer::{DisplayBuffer, FrameReceiver};
use wayshare::auth::StaticPassword;
use wayshare::input::{InputFactory, InputSink};
use wayshare::rfb::{self, AuthConfig, Config};
use wayshare::source::CursorSourceFactory;
use wayshare::source::{CursorImage, CursorSource, Frame, FrameSource, FrameSourceFactory};

/// Pixel format of `DisplayBuffer`: always 24-bit color, RRGGBBAA.
///
/// wayshare's `Frame` expects `0x00RRGGBB` pixels as `Vec<u32>` (row-major).
/// Each DisplayBuffer pixel is 4 bytes [R, G, B, A]; we drop alpha and pack
/// into a u32.
fn display_buffer_to_wayshare_frame(buf: &[u8], width: u16, height: u16) -> Frame {
    let num_pixels = width as usize * height as usize;
    let mut pixels = Vec::with_capacity(num_pixels);
    for i in 0..num_pixels {
        let offset = i * 4;
        let r = buf[offset] as u32;
        let g = buf[offset + 1] as u32;
        let b = buf[offset + 2] as u32;
        // wayshare expects 0x00RRGGBB per pixel
        pixels.push((r << 16) | (g << 8) | b);
    }
    Frame {
        width,
        height,
        pixels,
    }
}

/// A `wayshare::source::FrameSource` adapter wrapping a Snow `FrameReceiver`.
///
/// wayshare pulls frames via `advance()`/`frame()`; Snow pushes frames into
/// the `FrameReceiver` mutex. This adapter non-blockingly takes the latest
/// frame on each `advance()` call and caches it for `frame()`.
pub struct SnowFrameSource {
    receiver: FrameReceiver,
    cached: Option<Frame>,
    size: (u16, u16),
}

impl SnowFrameSource {
    pub fn new(receiver: FrameReceiver) -> Self {
        Self {
            receiver,
            cached: None,
            size: (0, 0),
        }
    }
}

impl FrameSource for SnowFrameSource {
    fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Non-blocking: take the latest frame from the receiver if one is ready.
    /// Returns `false` when nothing changed (no new frame available).
    fn advance(&mut self) -> bool {
        let frame_opt = self.receiver.lock().unwrap().take();
        let Some(frame) = frame_opt else {
            return false;
        };

        let w = frame.width();
        let h = frame.height();
        self.size = (w, h);
        self.cached = Some(display_buffer_to_wayshare_frame(&frame, w, h));
        true
    }

    fn frame(&self) -> &Frame {
        self.cached
            .as_ref()
            .expect("SnowFrameSource: frame() called before advance()")
    }
}

/// A `CursorSource` adapter that provides a static arrow cursor and tracks
/// cursor position from RFB pointer events.
pub struct SnowCursorSource {
    image: CursorImage,
    position: Arc<Mutex<(u16, u16)>>,
}

impl SnowCursorSource {
    pub fn new(position: Arc<Mutex<(u16, u16)>>) -> Self {
        const W: u16 = 12;
        const H: u16 = 19;
        let mut pixels = vec![0u32; W as usize * H as usize];
        for y in 0..H {
            let len = if y < 12 { y + 1 } else { 0 };
            for x in 0..len.min(W) {
                let edge = x == 0 || x + 1 == len || y == 11;
                pixels[y as usize * W as usize + x as usize] =
                    if edge { 0xffffffff } else { 0xff000000 };
            }
        }
        for y in 12..H {
            let x0 = 4 + (y - 12) / 2;
            for x in x0..(x0 + 3).min(W) {
                let edge = x == x0 || x == x0 + 2 || y + 1 == H;
                pixels[y as usize * W as usize + x as usize] =
                    if edge { 0xffffffff } else { 0xff000000 };
            }
        }
        Self {
            image: CursorImage {
                serial: 1,
                width: W,
                height: H,
                hotspot: (0, 0),
                pixels,
            },
            position,
        }
    }
}

impl CursorSource for SnowCursorSource {
    fn image(&self) -> Option<&CursorImage> {
        Some(&self.image)
    }

    fn position(&self) -> Option<(u16, u16)> {
        self.position.lock().ok().map(|g| *g)
    }
}

/// An `InputSink` that injects RFB viewer input into the Snow emulator.
///
/// Pointer events are sent as `MouseUpdateAbsolute` commands so the Snow
/// cursor moves with the viewer's mouse. Mouse button state is tracked and
/// sent as `MouseUpdateRelative` with zero delta when buttons change.
///
/// Keyboard input is not yet wired: RFB key events from the viewer are not
/// translated into Snow scancodes (see known issues). Use the agent socket
/// (`--offscreen`) for keyboard control instead.
struct CursorInputSink {
    position: Arc<Mutex<(u16, u16)>>,
    buttons: u8,
    cmd_sender: crossbeam_channel::Sender<snow_core::emulator::comm::EmulatorCommand>,
}

impl CursorInputSink {
    fn new(
        position: Arc<Mutex<(u16, u16)>>,
        cmd_sender: crossbeam_channel::Sender<snow_core::emulator::comm::EmulatorCommand>,
    ) -> Self {
        Self {
            position,
            buttons: 0,
            cmd_sender,
        }
    }

    fn send_mouse_absolute(&mut self, x: i32, y: i32) -> anyhow::Result<()> {
        if let Ok(mut pos) = self.position.lock() {
            *pos = (x as u16, y as u16);
        }
        self.cmd_sender.send(
            snow_core::emulator::comm::EmulatorCommand::MouseUpdateAbsolute {
                x: x as u16,
                y: y as u16,
                display: 0,
            },
        )?;
        Ok(())
    }

    fn send_button_change(&mut self, new_buttons: u8) -> anyhow::Result<()> {
        let changed = self.buttons ^ new_buttons;
        if changed != 0 {
            for bit in 0..3 {
                let mask = 1u8 << bit;
                if changed & mask != 0 {
                    let down = new_buttons & mask != 0;
                    self.cmd_sender.send(
                        snow_core::emulator::comm::EmulatorCommand::MouseUpdateRelative {
                            relx: 0,
                            rely: 0,
                            btn: Some(down),
                        },
                    )?;
                }
            }
            self.buttons = new_buttons;
        }
        Ok(())
    }
}

impl InputSink for CursorInputSink {
    fn key(&mut self, down: bool, keysym: u32, _mac_keycode: Option<u16>) -> anyhow::Result<()> {
        // Translate the RFB/X11 keysym to a Snow universal scancode and inject
        // it as a key event. Modifier/shift state is handled by the core from
        // the separate shift/control events the viewer sends.
        let Some(scancode) = crate::keymap::map_rfb_keysym(keysym) else {
            return Ok(());
        };
        let event = if down {
            snow_core::keymap::KeyEvent::KeyDown(scancode, snow_core::keymap::Keymap::Universal)
        } else {
            snow_core::keymap::KeyEvent::KeyUp(scancode, snow_core::keymap::Keymap::Universal)
        };
        self.cmd_sender
            .send(snow_core::emulator::comm::EmulatorCommand::KeyEvent(event))?;
        Ok(())
    }

    fn pointer(&mut self, x: i32, y: i32, buttons: u8) -> anyhow::Result<()> {
        self.send_mouse_absolute(x, y)?;
        self.send_button_change(buttons)?;
        Ok(())
    }

    fn scroll(&mut self, _ev: &wayshare::input::ScrollEvent) -> anyhow::Result<()> {
        Ok(())
    }

    fn set_extent(&mut self, _width: u32, _height: u32) {}

    fn set_input_source(&mut self, _id: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn release_all(&mut self) -> anyhow::Result<()> {
        self.buttons = 0;
        self.cmd_sender
            .send(snow_core::emulator::comm::EmulatorCommand::ReleaseAllInputs)?;
        Ok(())
    }
}

/// Start an RFB server via wayshare serving `receiver` on `port`.
/// `cmd_sender` is used to inject viewer input (mouse, etc.) into the emulator.
/// Returns a `JoinHandle` for the server thread (which runs a tokio runtime).
pub fn start_wayshare_server(
    port: u16,
    receiver: FrameReceiver,
    cmd_sender: crossbeam_channel::Sender<snow_core::emulator::comm::EmulatorCommand>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let handle = thread::spawn(move || {
        let rt = match tokio::runtime::Runtime::new() {
            Ok(rt) => rt,
            Err(e) => {
                error!("Failed to create tokio runtime for wayshare RFB server: {e}");
                return;
            }
        };

        let frame_source: FrameSourceFactory = Arc::new(move || {
            Ok(Box::new(SnowFrameSource::new(Arc::clone(&receiver))) as Box<dyn FrameSource>)
        });

        // Shared cursor position: the cursor source reads it, the input sink writes it.
        let cursor_pos = Arc::new(Mutex::new((0u16, 0u16)));
        let cursor_pos_for_input = Arc::clone(&cursor_pos);

        let cursor_source: CursorSourceFactory = Arc::new(move || {
            Box::new(SnowCursorSource::new(Arc::clone(&cursor_pos))) as Box<dyn CursorSource>
        });

        let input: Option<InputFactory> = Some(Arc::new(move |_w, _h| {
            Ok(Box::new(CursorInputSink::new(
                Arc::clone(&cursor_pos_for_input),
                cmd_sender.clone(),
            )) as Box<dyn InputSink>)
        }));

        let auth = AuthConfig {
            dh: Some(Arc::new(StaticPassword::new("snow", "snow"))),
            srp: None,
        };
        let cfg = Config::new("Snow Emulator", 640, 480, auth);
        let cfg = Arc::new(wayshare::rfb::Config {
            frame_source,
            cursor_source,
            input,
            ..cfg
        });

        let listen_addr = format!("127.0.0.1:{port}")
            .parse::<std::net::SocketAddr>()
            .unwrap();
        let shutdown = async {
            // Run forever until the process is terminated (Ctrl+C).
            tokio::signal::ctrl_c().await.ok();
        };

        if let Err(e) = rt.block_on(rfb::serve(listen_addr, cfg, shutdown)) {
            error!("wayshare RFB server error: {e}");
        }
    });
    Ok(handle)
}

/// Find a free TCP port on localhost by binding to port 0 and reading the
/// assigned port.
pub fn find_free_port() -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    drop(listener);
    Ok(addr.port())
}

/// Launch Apple Remote Desktop / Screen Sharing to connect to `vnc://user:pass@host:port`.
///
/// wayshare requires DH authentication (StaticPassword), so credentials are embedded
/// in the VNC URL: `vnc://snow:snow@host:port`.
pub fn launch_ard(host: &str, port: u16) {
    let url = format!("vnc://snow:snow@{host}:{port}");
    if let Err(e) = std::process::Command::new("open").arg(&url).spawn() {
        error!("Failed to launch Apple Remote Desktop for {}: {}", url, e);
    } else {
        info!("Launched Apple Remote Desktop -> {}", url);
    }
}

/// Wait until a frame is available in the receiver, then return its dimensions
/// and pixel data.
pub fn wait_for_frame(receiver: &FrameReceiver) -> std::io::Result<(u16, u16, Vec<u8>)> {
    loop {
        if let Some(frame) = receiver.lock().unwrap().take() {
            return Ok((frame.width(), frame.height(), frame.into_inner()));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Take the current frame from the receiver, if any.
pub fn read_frame(receiver: &FrameReceiver) -> Option<(u16, u16, Vec<u8>)> {
    receiver
        .lock()
        .unwrap()
        .take()
        .map(|frame| (frame.width(), frame.height(), frame.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rrggbbaa_to_0x00rrggbb() {
        // Two pixels: [R=0x11, G=0x22, B=0x33, A=0xff, R=0x44, G=0x55, B=0x66, A=0xff]
        let buf = vec![0x11, 0x22, 0x33, 0xff, 0x44, 0x55, 0x66, 0xff];
        let frame = display_buffer_to_wayshare_frame(&buf, 2, 1);
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.pixels.len(), 2);
        // 0x00112233 and 0x00445566
        assert_eq!(frame.pixels[0], 0x00112233);
        assert_eq!(frame.pixels[1], 0x00445566);
    }
}
