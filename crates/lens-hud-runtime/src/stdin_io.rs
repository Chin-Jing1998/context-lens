use lens_hud_core::StdinData;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const NO_DATA_TIMEOUT_MS: u64 = 250;
pub const IDLE_TIMEOUT_MS: u64 = 250;
pub const MAX_STDIN_BYTES: usize = 256 * 1024;

/// `CONTEXT_LENS_DISABLE=1` blanks the HUD for one session while keeping `statusLine`.
pub fn is_hud_disabled(env: &HashMap<String, String>) -> bool {
    let Some(raw) = env.get("CONTEXT_LENS_DISABLE") else {
        return false;
    };
    let val = raw.trim().to_ascii_lowercase();
    !val.is_empty() && !matches!(val.as_str(), "0" | "false" | "off" | "no")
}

/// Parses a raw stdin buffer if and only if it is a JSON object.
pub fn parse_stdin_json(raw: &str) -> Option<(Value, StdinData)> {
    let val: Value = serde_json::from_str(raw).ok()?;
    if !val.is_object() {
        return None;
    }
    let data: StdinData = serde_json::from_value(val.clone()).ok()?;
    Some((val, data))
}

/// Reads stdin JSON with a 256 KiB cap and 250ms no-data / idle timeouts.
/// Returns `None` for a TTY, no data, oversized input, or invalid JSON.
pub fn read_stdin_from_reader<R: Read + Send + 'static>(
    mut reader: R,
    is_tty: bool,
) -> Option<(Value, StdinData)> {
    if is_tty {
        return None;
    }
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut raw = Vec::new();
    let start = Instant::now();
    loop {
        let timeout = if raw.is_empty() {
            Duration::from_millis(NO_DATA_TIMEOUT_MS).saturating_sub(start.elapsed())
        } else {
            Duration::from_millis(IDLE_TIMEOUT_MS)
        };
        if timeout.is_zero() {
            let text = String::from_utf8_lossy(&raw);
            return parse_stdin_json(&text);
        }
        match rx.recv_timeout(timeout) {
            Ok(chunk) => {
                raw.extend_from_slice(&chunk);
                if raw.len() > MAX_STDIN_BYTES {
                    return None;
                }
                if let Ok(text) = std::str::from_utf8(&raw)
                    && let Some(parsed) = parse_stdin_json(text)
                {
                    return Some(parsed);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                let text = String::from_utf8_lossy(&raw);
                return parse_stdin_json(&text);
            }
        }
    }
}

pub fn read_process_stdin() -> Option<(Value, StdinData)> {
    let stdin = std::io::stdin();
    let is_tty = stdin.is_terminal();
    if is_tty {
        return None;
    }
    read_stdin_from_reader(stdin, false)
}
