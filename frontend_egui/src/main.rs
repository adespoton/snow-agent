#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // hide console window on Windows in release

#[cfg(all(
    any(
        feature = "sdl2-bundled",
        feature = "sdl2-pkgconfig",
        feature = "sdl2-static"
    ),
    not(feature = "audio_sdl2")
))]
compile_error!("sdl2-* features require feature audio_sdl2");

mod agent;
mod app;
#[cfg(not(feature = "audio_sdl2"))]
mod audio_cpal;
#[cfg(feature = "audio_sdl2")]
mod audio_sdl2;
mod capped_log;
mod consts;
mod dialogs;
mod emulator;
mod headless;
mod helpers;
mod joystick;
mod keymap;
mod settings;
mod shader_pipeline;
mod uniform;
mod util;
mod widgets;
mod workspace;

mod built_info {
    include!(concat!(env!("OUT_DIR"), "/built.rs"));
}

use crate::app::SnowGui;
use crate::emulator::{EmulatorInitArgs, EmulatorState};
use crate::headless::{find_free_port, launch_ard, start_wayshare_server};

use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser};
use eframe::egui;
use egui_winit::winit::{self, application::ApplicationHandler};
use log::LevelFilter;
use serde_json;
use snow_core::emulator::comm;
use snow_core::renderer::FrameReceiver;
use std::cell::OnceCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const SNOW_ICON: &[u8] = include_bytes!("../../assets/snow_icon.png");

#[derive(Parser)]
#[command(
    about = "Snow - Classic Macintosh emulator",
    author = "Thomas <thomas@thomasw.dev>",
    long_about = None)]
struct Args {
    /// Filename to load on start (ROM or workspace)
    filename: Option<String>,

    /// UI scale
    #[arg(long, default_value_t = 1.0)]
    ui_scale: f32,

    /// Start in fullscreen (specify ROM or workspace)
    #[arg(long, short)]
    fullscreen: bool,

    /// Start in Zen mode (specify ROM or workspace)
    #[arg(long)]
    zen: bool,

    /// Enable serial bridge on SCC channel A (modem port).
    /// Values: "pty" for PTY mode (Unix only), "tcp:PORT" for TCP mode,
    /// "localtalk" for LocalTalk over UDP
    #[arg(long, value_name = "MODE")]
    serial_bridge_a: Option<String>,

    /// Enable serial bridge on SCC channel B (printer port).
    /// Values: "pty" for PTY mode (Unix only), "tcp:PORT" for TCP mode,
    /// "localtalk" for LocalTalk over UDP
    #[arg(long, value_name = "MODE")]
    serial_bridge_b: Option<String>,

    /// Floppy image(s) to load at start (can be specified multiple times)
    #[arg(long)]
    floppy: Vec<String>,

    /// Floppy image(s) to load write-protected at start (can be specified
    /// multiple times)
    #[arg(long)]
    floppy_wp: Vec<String>,

    /// Load an SCSI hard disk image at start.
    /// Format: "--scsi <id>=<path>". Prefix the path with "volume:" to load a
    /// Mini vMac-style HFS volume image (a synthetic partition map is added
    /// so the disk is bootable).
    #[arg(long)]
    scsi: Vec<String>,

    /// Run headlessly and ignore host keyboard/mouse input.
    #[arg(
        long,
        value_name = "PATH",
        default_missing_value = "/tmp/snow-agent.sock"
    )]
    offscreen: Option<Option<String>>,

    /// Run without a visible window (headless). The emulator runs in the
    /// background; combine with --viewer to serve its display over wayshare
    /// (Apple Remote Desktop-compatible RFB/RDP).
    #[arg(long)]
    headless: bool,

    /// Serve the emulator display via wayshare (Apple Remote Desktop-compatible
    /// RFB/RDP) on a local port and launch Apple Remote Desktop (Screen Sharing)
    /// to connect to it. Implies --headless.
    #[arg(long)]
    viewer: bool,

    /// Extension ROM (e.g. video ROM for Mac II).
    #[arg(long)]
    extension_rom: Option<String>,
}

/// Returns the images given with --floppy and --floppy-wp in command line
/// order, each with a flag that is true if the image is to be mounted
/// write-protected.
fn floppies_in_order(args: &Args, matches: &ArgMatches) -> Vec<(String, bool)> {
    let mut floppies = Vec::new();
    for (paths, id, wp) in [
        (&args.floppy, "floppy", false),
        (&args.floppy_wp, "floppy_wp", true),
    ] {
        let Some(indices) = matches.indices_of(id) else {
            continue;
        };
        for (index, path) in indices.zip(paths) {
            floppies.push((index, path.clone(), wp));
        }
    }
    floppies.sort_by_key(|&(index, _, _)| index);
    floppies
        .into_iter()
        .map(|(_, path, wp)| (path, wp))
        .collect()
}

/// Returns the SCSI devices given with --scsi in command line order,
/// each as a tuple of (target_id, image_path, is_virtual_volume).
fn scsis_in_order(args: &Args, _matches: &ArgMatches) -> Vec<(String, String, bool)> {
    let mut scsis = Vec::new();
    for arg in &args.scsi {
        let (slot, media) = match arg.split_once('=') {
            Some((s, m)) => (s.to_string(), m.to_string()),
            None => (arg.to_string(), arg.to_string()),
        };
        // A "volume:" prefix means a Mini vMac-style HFS volume image that
        // needs a synthesized partition map to be bootable.
        let (media, virtual_volume) = match media.strip_prefix("volume:") {
            Some(path) => (path.to_string(), true),
            None => (media, false),
        };
        scsis.push((slot, media, virtual_volume));
    }
    scsis
}

fn main() -> eframe::Result {
    let matches = Args::command().get_matches();
    let args = Args::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let floppies = floppies_in_order(&args, &matches);

    let is_headless = args.headless || args.viewer;

    let mut env_logger = env_logger::builder();
    env_logger
        .filter_level(LevelFilter::Debug)
        .filter_module("tracing::span", LevelFilter::Off)
        .filter_module("winit", LevelFilter::Off);
    if let Ok(filters) = std::env::var("RUST_LOG") {
        env_logger.parse_filters(&filters);
    }
    let logger_env = Box::new(env_logger.build());
    let logger_egui = Box::new(capped_log::CappedLog::new(Box::new(
        egui_logger::builder()
            .max_level(LevelFilter::Debug)
            .add_blacklist("tracing::span")
            .add_blacklist("winit::event_loop")
            .add_blacklist("winit::window")
            .build(),
    )));
    multi_log::MultiLogger::init(vec![logger_env, logger_egui], log::Level::Debug).unwrap();

    log::info!(
        "Snow v{} ({} {}) [{}]",
        snow_core::build_version(),
        snow_core::built_info::TARGET,
        snow_core::built_info::PROFILE,
        built_info::FEATURES.join(", "),
    );

    // In headless/viewer mode, bypass eframe entirely and drive the emulator
    // directly via EmulatorState. No visible GUI window is created.
    if is_headless {
        return run_headless(&args, &floppies, &matches);
    }

    // egui/eframe does not expose all the keys we need, so we capture raw keyboard events
    // and pass them through a channel.
    // See also https://github.com/emilk/egui/issues/3653
    let (s, r) = crossbeam_channel::unbounded();

    // --offscreen starts a local agent control socket.
    let offscreen_path = args
        .offscreen
        .as_ref()
        .map(|path| path.as_deref().unwrap_or("/tmp/snow-agent.sock"));
    let agent_receiver = offscreen_path.as_deref().and_then(|path| {
        agent::start(std::path::Path::new(path))
            .map_err(|error| log::error!("cannot start agent socket {path}: {error}"))
            .ok()
    });

    // Shared handle to the egui context so the winit wrapper can access egui state.
    let egui_ctx_cell: Rc<OnceCell<egui::Context>> = Rc::new(OnceCell::new());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(eframe::icon_data::from_png_bytes(SNOW_ICON).expect("Icon is not valid PNG"))
            .with_inner_size([1000.0, 750.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    let event_loop = winit::event_loop::EventLoop::with_user_event().build()?;

    let mut winit_app = eframe::create_native(
        "Snow",
        options,
        Box::new({
            let egui_ctx_cell = egui_ctx_cell.clone();
            move |cc| {
                // Force dark theme as UI elements and colors are not light-friendly (yet)
                cc.egui_ctx.set_theme(egui::Theme::Dark);

                let _ = egui_ctx_cell.set(cc.egui_ctx.clone());

                let mut gui = SnowGui::new(
                    cc,
                    r,
                    args.filename,
                    args.ui_scale,
                    args.fullscreen,
                    args.zen,
                    false, // offscreen
                    agent_receiver,
                    args.serial_bridge_a.as_deref(),
                    args.serial_bridge_b.as_deref(),
                    &floppies,
                );
                Ok(Box::new(gui))
            }
        }),
        &event_loop,
    );

    // Wrap the winit app so we can capture WindowEvents and send them to Snow.
    // This allows us to capture raw keyboard input.
    struct AppWrapper<'a>(
        &'a mut dyn ApplicationHandler<eframe::UserEvent>,
        crossbeam_channel::Sender<winit::event::WindowEvent>,
        Rc<OnceCell<egui::Context>>,
    );

    impl ApplicationHandler<eframe::UserEvent> for AppWrapper<'_> {
        fn new_events(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            cause: winit::event::StartCause,
        ) {
            self.0.new_events(event_loop, cause);
        }

        fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            self.0.resumed(event_loop);
        }

        fn user_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            event: eframe::UserEvent,
        ) {
            self.0.user_event(event_loop, event);
        }

        fn window_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            window_id: winit::window::WindowId,
            event: winit::event::WindowEvent,
        ) {
            // Send the WindowEvent through the channel
            let _ = self.1.send(event.clone());

            // Suppress TAB (and Shift+TAB) from reaching egui when no widget is
            // focused. Otherwise, egui grabs focus on the first focusable widget
            // and starts stepping through controls, which gets in the way of the
            // emulator receiving the key.
            if let winit::event::WindowEvent::KeyboardInput {
                event:
                    winit::event::KeyEvent {
                        physical_key:
                            winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Tab),
                        ..
                    },
                ..
            } = &event
                && let Some(ctx) = self.2.get()
                && ctx.memory(|m| m.focused().is_none())
            {
                return;
            }

            self.0.window_event(event_loop, window_id, event);
        }

        fn device_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            device_id: winit::event::DeviceId,
            event: winit::event::DeviceEvent,
        ) {
            self.0.device_event(event_loop, device_id, event);
        }

        fn about_to_wait(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            self.0.about_to_wait(event_loop);
        }

        fn suspended(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            self.0.suspended(event_loop);
        }

        fn exiting(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            self.0.exiting(event_loop);
        }

        fn memory_warning(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            self.0.memory_warning(event_loop);
        }
    }

    event_loop.run_app(&mut AppWrapper(&mut winit_app, s, egui_ctx_cell))?;

    Ok(())
}

/// Run Snow in headless mode: no visible GUI window, emulator driven directly
/// via `EmulatorState`. When `--viewer` is set, serves the framebuffer via an
/// wayshare RFB server and launches Apple Remote Desktop.
/// When `--offscreen` is set, starts a JSON-lines agent control socket on the
/// given path for remote control (mouse, keyboard, media, quit, etc.).
fn run_headless(args: &Args, _floppies: &[(String, bool)], matches: &ArgMatches) -> eframe::Result {
    let rom_path = match &args.filename {
        Some(path) => Path::new(path),
        None => {
            log::error!("Headless mode requires a ROM file (specify a .rom path)");
            return Ok(());
        }
    };

    let extension_rom_path = args.extension_rom.as_deref().map(Path::new);

    if let Some(ext) = extension_rom_path {
        log::info!("Using extension ROM: {}", ext.display());
    }

    log::info!(
        "Starting Snow in headless mode with ROM: {}",
        rom_path.display()
    );

    // Read the ROM to detect the Mac model; Mac II family models have no
    // built-in video and need a default NuBus video card to produce a screen.
    let rom = match std::fs::read(rom_path) {
        Ok(r) => r,
        Err(e) => {
            log::error!("Failed to read ROM file: {e}");
            return Ok(());
        }
    };
    let model = match snow_core::mac::MacModel::detect_from_rom(&rom) {
        Some(m) => m,
        None => {
            log::error!("Unsupported ROM file");
            return Ok(());
        }
    };

    // Mac II family models have no built-in video; add a default NuBus
    // video card so the machine has a screen. If an extension ROM was
    // provided, use it as the video card's ROM (e.g. 341-0868 for the
    // Display Card 8-24).
    let mut devices = vec![];
    let mut video_card_rom_path: Option<&Path> = None;
    if matches!(
        model,
        snow_core::mac::MacModel::MacII
            | snow_core::mac::MacModel::MacIIFDHD
            | snow_core::mac::MacModel::MacIIx
            | snow_core::mac::MacModel::MacIIcx
    ) {
        video_card_rom_path = extension_rom_path;
        log::info!("Added default NuBus video card (DisplayCard824) for Mac II model");
    }

    let mut emu = EmulatorState::default();
    let result = emu.init_from_rom(
        rom_path,
        None, // extension_rom_path (used as video card ROM instead for Mac II)
        {
            if let Some(card_rom) = video_card_rom_path {
                devices.push(snow_core::devices::DeviceConfig {
                    bus: snow_core::devices::bus_id::NUBUS.into(),
                    slot: "9".into(),
                    model: Some(snow_core::devices::DeviceModel::DisplayCard824),
                    rom: Some(card_rom.to_path_buf()),
                    function: snow_core::devices::FunctionConfig::Display(
                        snow_core::devices::DisplayConfig {
                            monitor: None,
                            vram_size: None,
                        },
                    ),
                });
                log::info!("Using {} as DisplayCard824 ROM", card_rom.display());
            }
            devices
        },
        None, // pram_path
        &EmulatorInitArgs::default(),
        Some(model), // model (detected from ROM)
        None,        // shared_dir
        None,        // custom_datetime
    );

    match result {
        Ok(init_result) => {
            let receivers: Vec<FrameReceiver> = init_result
                .displays
                .into_iter()
                .map(|d| d.receiver)
                .collect();

            if receivers.is_empty() {
                log::error!("Headless mode: no display receivers available");
                return Ok(());
            }

            let receiver = receivers.into_iter().next().unwrap();

            // Load any SCSI devices from command line args before starting.
            let scsis = scsis_in_order(&args, &matches);
            if !scsis.is_empty() {
                for (id, path, virtual_volume) in scsis {
                    let config = snow_core::devices::DeviceConfig {
                        bus: snow_core::devices::bus_id::SCSI.into(),
                        slot: id.clone(),
                        model: Some(snow_core::devices::DeviceModel::ScsiHardDisk),
                        rom: None,
                        function: snow_core::devices::FunctionConfig::HardDisk(
                            snow_core::devices::HardDiskConfig {
                                media: Some(Path::new(&path).to_path_buf()),
                                virtual_volume,
                            },
                        ),
                    };
                    if let Err(e) = emu.send_command(
                        snow_core::emulator::comm::EmulatorCommand::AddDevice(config),
                    ) {
                        log::warn!("Failed to add SCSI device id={}: {}", path, e);
                    } else {
                        log::info!(
                            "Added SCSI device id={} from {}{}",
                            id,
                            path,
                            if virtual_volume { " (virtual volume)" } else { "" }
                        );
                    }
                }
            }

            // Headless mode defaults to full (uncapped) speed. Agents can change
            // it at runtime via the agent socket (EmulatorCommand::SetSpeed).
            if let Err(e) = emu.send_command(comm::EmulatorCommand::SetSpeed(
                comm::EmulatorSpeed::Uncapped,
            )) {
                log::warn!("Failed to set headless speed to Uncapped: {e}");
            } else {
                log::info!("Headless speed set to Uncapped (full speed)");
            }

            // Start the agent control socket if --offscreen was given.
            let offscreen_path = args.offscreen.as_ref().and_then(|p| p.as_deref());
            let agent_receiver = offscreen_path
                .map(|path| {
                    agent::start(Path::new(path))
                        .map_err(|e| {
                            log::error!("cannot start agent socket {path}: {e}");
                        })
                        .ok()
                })
                .flatten();

            if args.viewer {
                let port = find_free_port().unwrap_or(5900);
                let cmd_sender = emu
                    .command_sender()
                    .expect("emulator command sender should be available after init");
                match start_wayshare_server(port, receiver, cmd_sender) {
                    Ok(_) => {
                        launch_ard("127.0.0.1", port);
                        log::info!(
                            "Snow headless viewer: wayshare RFB server on localhost:{port}, Apple Remote Desktop launched"
                        );
                    }
                    Err(e) => {
                        log::error!("Failed to start wayshare RFB server on localhost:{port}: {e}");
                    }
                }
            } else {
                log::info!("Snow running headless (no display server)");
            }

            // Main loop: process agent control requests until Ctrl+C or Quit command.
            log::info!("Snow headless running. Press Ctrl+C to exit.");
            let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
            rt.block_on(async {
                let shutdown = tokio::signal::ctrl_c();
                tokio::pin!(shutdown);
                let mut should_quit = false;
                loop {
                    tokio::select! {
                        _ = &mut shutdown => {
                            log::info!("Snow headless shutting down.");
                            break;
                        }
                        _ = async {
                            // Poll for agent requests (non-blocking).
                            if let Some(ref recv) = agent_receiver {
                                while let Ok(request) = recv.try_recv() {
                                    let response = if let Some(command) = request.command {
                                        let is_quit = matches!(command.clone(), snow_core::emulator::comm::EmulatorCommand::Quit);
                                        match emu.send_command(command) {
                                            Ok(()) => {
                                                if is_quit {
                                                    should_quit = true;
                                                }
                                                serde_json::json!({"ok": true})
                                            }
                                            Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
                                        }
                                    } else if request.action.as_deref() == Some("status") {
                                        serde_json::json!({
                                            "ok": true,
                                            "initialized": emu.is_initialized(),
                                            "running": emu.is_running(),
                                            "cycles": emu.get_cycles(),
                                            "model": emu.get_model().map(|model| format!("{model:?}")),
                                            "pc": emu.get_pc(),
                                            "ram_size": emu.get_ram_size(),
                                            "mouse_mode": format!("{:?}", emu.mouse_mode()),
                                        })
                                    } else {
                                        serde_json::json!({"ok": false, "error": "unknown action"})
                                    };
                                    let _ = request.reply.send(response.to_string());
                                }
                            }
                            // Poll emulator events so status (running, cycles, etc.) stays current.
                            emu.poll();
                            // Yield briefly so we don't spin too hot.
                            tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
                        } => {}
                    }
                    if should_quit {
                        break;
                    }
                }
            });
        }
        Err(e) => {
            log::error!("Failed to initialize emulator: {e}");
            return Ok(());
        }
    }

    Ok(())
}
