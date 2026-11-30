//! Local JSON-lines control plane for automation and agent use.

use crossbeam_channel::{Receiver, Sender};
use serde::Deserialize;
use snow_core::emulator::comm::EmulatorCommand;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;

pub struct AgentRequest {
    pub command: Option<EmulatorCommand>,
    pub action: Option<String>,
    pub reply: Sender<String>,
}

#[derive(Deserialize)]
struct WireRequest {
    command: Option<EmulatorCommand>,
    action: Option<String>,
}

fn send_json(stream: &mut UnixStream, value: serde_json::Value) -> bool {
    serde_json::to_writer(&mut *stream, &value).is_ok()
        && stream.write_all(b"\n").is_ok()
        && stream.flush().is_ok()
}

fn serve_client(mut stream: UnixStream, requests: &Sender<AgentRequest>) {
    let reader = match stream.try_clone() {
        Ok(stream) => BufReader::new(stream),
        Err(_) => return,
    };
    for line in reader.lines() {
        let line = match line {
            Ok(line) if !line.trim().is_empty() => line,
            _ => break,
        };
        let request = match serde_json::from_str::<WireRequest>(&line) {
            Ok(request) if request.command.is_some() || request.action.is_some() => request,
            Ok(_) => {
                let _ = send_json(
                    &mut stream,
                    serde_json::json!({
                        "ok": false, "error": "request needs command or action"
                    }),
                );
                continue;
            }
            Err(error) => {
                let _ = send_json(
                    &mut stream,
                    serde_json::json!({
                        "ok": false, "error": format!("invalid request: {error}")
                    }),
                );
                continue;
            }
        };
        let (reply, response) = crossbeam_channel::bounded(1);
        if requests
            .send(AgentRequest {
                command: request.command,
                action: request.action,
                reply,
            })
            .is_err()
        {
            break;
        }
        if let Ok(response) = response.recv() {
            if stream.write_all(response.as_bytes()).is_err()
                || stream.write_all(b"\n").is_err()
                || stream.flush().is_err()
            {
                break;
            }
        } else {
            break;
        }
    }
}

/// Start a local-only control socket. Emulator changes are dispatched on the
/// egui thread, so the emulator remains single-threaded.
pub fn start(path: &Path) -> std::io::Result<Receiver<AgentRequest>> {
    let path = PathBuf::from(path);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    let (sender, receiver) = crossbeam_channel::unbounded();
    thread::Builder::new()
        .name("snow-agent-control".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => serve_client(stream, &sender),
                    Err(error) => log::warn!("agent control connection failed: {error}"),
                }
            }
            let _ = std::fs::remove_file(path);
        })
        .expect("failed to start agent control thread");
    Ok(receiver)
}
