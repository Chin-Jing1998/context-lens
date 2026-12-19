mod setup;

use anyhow::{Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};
use lens_core::agy::capture_agy_statusline;
use lens_core::sessions::{NATIVE_CLIENTS, session_key_info};
use lens_core::settings::LaunchSettings;
use lens_core::snapshot::{SessionCollector, SnapshotOptions};
use lens_core::statusline::hud_lens_hooks;
use lens_core::terminal::render_lens_lines;
use lens_hud_runtime::{HUD_COMMANDS, execute_hud};
use lens_server::{DEFAULT_PORT, ServerOptions, start_server};
use lens_types::{ContextView, sanitize_display_text};
use serde_json::json;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const HELP: &str = "\
Context Lens
  context-lens hud [--statusline] [--extra-cmd <cmd>] [doctor|schema|preview|set|report|install]
  context-lens desktop [--port 47831] [--install]
  context-lens serve [--port 47831]
  context-lens list [--client claude|codex|agy] [--json]
  context-lens watch --session codex:<session-id> [--view budget|model] [--once] [--json]
  context-lens watch [--client claude|codex|agy] [--cwd <project>]  (interactive selector)
  context-lens codex -- <native Codex arguments>
  context-lens agy-statusline
  context-lens setup inspect|install [--shell posix|gitbash|powershell] [--lens]
  context-lens --version | -V

Settings: ~/.config/context-lens/config.json (or CONTEXT_LENS_HOME)
Desktop: native floating ball; --install adds the app and its login watcher.
Codex keeps the official CLI and its native status line in the original terminal position.
The watcher exits with q / Ctrl+C; it does not terminate the native CLI.
";

struct ParsedFlags {
    help: bool,
    version: bool,
    port: Option<String>,
    session: Option<String>,
    client: Option<String>,
    cwd: Option<String>,
    once: bool,
    json: bool,
    view: Option<String>,
    install: bool,
    positionals: Vec<String>,
}

fn parse_lens_flags(args: &[String]) -> Result<ParsedFlags> {
    let mut out = ParsedFlags {
        help: false,
        version: false,
        port: None,
        session: None,
        client: None,
        cwd: None,
        once: false,
        json: false,
        view: None,
        install: false,
        positionals: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => out.help = true,
            "-V" | "--version" => out.version = true,
            "--once" => out.once = true,
            "--json" => out.json = true,
            "--install" => out.install = true,
            "--port" | "--session" | "--client" | "--cwd" | "--view" => {
                let Some(val) = args.get(i + 1) else {
                    bail!("Missing value for {a}");
                };
                match a {
                    "--port" => out.port = Some(val.clone()),
                    "--session" => out.session = Some(val.clone()),
                    "--client" => out.client = Some(val.clone()),
                    "--cwd" => out.cwd = Some(val.clone()),
                    "--view" => out.view = Some(val.clone()),
                    _ => {}
                }
                i += 2;
                continue;
            }
            _ => {
                if let Some(v) = a.strip_prefix("--port=") {
                    out.port = Some(v.to_owned());
                } else if let Some(v) = a.strip_prefix("--session=") {
                    out.session = Some(v.to_owned());
                } else if let Some(v) = a.strip_prefix("--client=") {
                    out.client = Some(v.to_owned());
                } else if let Some(v) = a.strip_prefix("--cwd=") {
                    out.cwd = Some(v.to_owned());
                } else if let Some(v) = a.strip_prefix("--view=") {
                    out.view = Some(v.to_owned());
                } else if a.starts_with('-') {
                    bail!("Unknown option: {a}");
                } else {
                    out.positionals.push(a.to_owned());
                }
            }
        }
        i += 1;
    }
    Ok(out)
}

fn run_hud_dispatch(args: &[String]) -> i32 {
    let mut statusline_padding = false;
    let mut forwarded = Vec::with_capacity(args.len());
    for a in args {
        if a == "--statusline" {
            statusline_padding = true;
        } else {
            forwarded.push(a.clone());
        }
    }
    let hooks = hud_lens_hooks();
    let res = if let Some(first) = forwarded.first()
        && HUD_COMMANDS.contains(&first.as_str())
    {
        execute_hud(
            Some(first.as_str()),
            &forwarded[1..],
            statusline_padding,
            None,
            None,
            None,
            None,
            &hooks,
        )
    } else {
        execute_hud(
            None,
            &forwarded,
            statusline_padding,
            None,
            None,
            None,
            None,
            &hooks,
        )
    };
    let mut stdout = io::stdout().lock();
    for line in &res.stdout_lines {
        let _ = writeln!(stdout, "{line}");
    }
    res.exit_code
}

fn choose_session(
    collector: &mut SessionCollector,
    client: Option<&str>,
    cwd: Option<&str>,
) -> Result<String> {
    if !io::stdin().is_terminal() {
        bail!("请使用 context-lens list 查找会话，再传入 --session <客户端:ID>");
    }
    let resolved_cwd = cwd.map(|c| std::fs::canonicalize(c).unwrap_or_else(|_| PathBuf::from(c)));
    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        let files: Vec<_> = collector
            .list(true)
            .iter()
            .filter(|f| {
                f.info.parent_id.is_none()
                    && client.is_none_or(|cl| f.info.client.as_str() == cl)
                    && resolved_cwd.as_ref().is_none_or(|want| {
                        let got = std::fs::canonicalize(&f.info.cwd)
                            .unwrap_or_else(|_| PathBuf::from(&f.info.cwd));
                        got == *want
                    })
            })
            .take(12)
            .cloned()
            .collect();
        println!(
            "Context Lens · select a session (never binds to the most recently modified log automatically)"
        );
        for (idx, f) in files.iter().enumerate() {
            let base = Path::new(&f.info.cwd)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&f.info.cwd);
            println!(
                "{}. {} {} · {}",
                idx + 1,
                f.info.client.as_str(),
                f.info.id,
                sanitize_display_text(base)
            );
        }
        if files.is_empty() {
            println!("No matching session yet. Start the CLI, then enter r to refresh.");
        }
        print!("Session number / r refresh / q quit: ");
        let _ = io::stdout().flush();
        line.clear();
        if stdin.read_line(&mut line)? == 0 {
            bail!("Session selection cancelled");
        }
        let ans = line.trim();
        if ans == "q" {
            bail!("Session selection cancelled");
        }
        if let Ok(num) = ans.parse::<usize>()
            && num >= 1
            && let Some(chosen) = files.get(num - 1)
        {
            return Ok(session_key_info(&chosen.info));
        }
    }
}

fn launch_codex(args: &[String]) -> Result<i32> {
    let status = Command::new("codex")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()?;
    Ok(status.code().unwrap_or(1))
}

fn launch_desktop(port: u16, install: bool) -> Result<()> {
    if port == 0 {
        bail!("Desktop port must be between 1 and 65535");
    }
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok();
        let home = std::env::var("HOME").ok().map(PathBuf::from);
        let mut candidates = Vec::new();
        if let Some(ref e) = exe
            && let Some(dir) = e.parent()
        {
            candidates.push(dir.join("ContextLens"));
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("desktop/build/Context Lens.app/Contents/MacOS/ContextLens"));
        }
        if let Some(ref h) = home {
            candidates.push(h.join("Applications/Context Lens.app/Contents/MacOS/ContextLens"));
        }
        candidates.push(PathBuf::from(
            "/Applications/Context Lens.app/Contents/MacOS/ContextLens",
        ));
        if install {
            let status = Command::new("cargo")
                .args([
                    "xtask",
                    "build-macos-app",
                    "--port",
                    &port.to_string(),
                    "--install",
                ])
                .status();
            match status {
                Ok(s) if s.success() => return Ok(()),
                _ => {}
            }
        }
        if let Some(bin) = candidates.into_iter().find(|p| p.is_file()) {
            let mut cmd = Command::new(&bin);
            cmd.arg("--port").arg(port.to_string());
            let _ = cmd.spawn()?;
            println!("Context Lens desktop launched ({})", bin.display());
            return Ok(());
        }
        bail!("Context Lens.app not found. Build it first with: cargo xtask build-macos-app");
    }
    #[cfg(windows)]
    {
        let _ = install;
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let bin = dir.join("ContextLens.exe");
            if bin.is_file() {
                let _ = Command::new(&bin)
                    .arg("--port")
                    .arg(port.to_string())
                    .spawn()?;
                return Ok(());
            }
        }
        bail!("ContextLens.exe not found next to context-lens.exe");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (port, install);
        bail!(
            "Desktop floating ball supports macOS and Windows. Use `context-lens serve` on other platforms."
        );
    }
}

struct WatchTerminalGuard {
    interactive: bool,
    raw: bool,
}

impl Drop for WatchTerminalGuard {
    fn drop(&mut self) {
        if self.raw {
            let _ = disable_raw_mode();
        }
        if self.interactive {
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
        }
    }
}

fn terminal_columns() -> usize {
    crossterm::terminal::size()
        .map(|(cols, _)| usize::from(cols).max(20))
        .unwrap_or(100)
}

fn run_watch(
    session_opt: Option<&str>,
    client: Option<&str>,
    cwd: Option<&str>,
    view: ContextView,
    once: bool,
    json_mode: bool,
) -> Result<()> {
    let mut collector = SessionCollector::default();
    let session = match session_opt {
        Some(s) => s.to_owned(),
        None => choose_session(&mut collector, client, cwd)?,
    };
    let launch: Option<LaunchSettings> = match std::env::var("CONTEXT_LENS_LAUNCH") {
        Ok(raw) if !raw.trim().is_empty() => Some(
            serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid launcher settings"))?,
        ),
        _ => None,
    };
    let opts = SnapshotOptions {
        view: Some(view),
        launch,
        live: None,
        git: true,
    };

    if once {
        let data = collector.get(&session, &opts)?;
        if json_mode {
            println!("{}", serde_json::to_string(&data)?);
        } else {
            println!(
                "{}",
                render_lens_lines(&data, terminal_columns()).join("\n")
            );
        }
        return Ok(());
    }

    let interactive = io::stdout().is_terminal() && !json_mode;
    let raw = io::stdin().is_terminal();
    if interactive {
        let _ = execute!(io::stdout(), EnterAlternateScreen);
    }
    if raw {
        let _ = enable_raw_mode();
    }
    let _guard = WatchTerminalGuard { interactive, raw };

    let stopped = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stopped);
    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        // Background thread only for Ctrl+C signal in non-raw mode
        std::thread::spawn(move || {
            let _ = rt.block_on(tokio::signal::ctrl_c());
            stop_flag.store(true, Ordering::SeqCst);
        });
    }

    while !stopped.load(Ordering::SeqCst) {
        match collector.get(&session, &opts) {
            Ok(data) => {
                if json_mode {
                    if let Ok(line) = serde_json::to_string(&data) {
                        println!("{line}");
                    }
                } else {
                    if interactive {
                        let _ = execute!(
                            io::stdout(),
                            cursor::MoveTo(0, 0),
                            crossterm::terminal::Clear(crossterm::terminal::ClearType::All)
                        );
                    }
                    let lines = render_lens_lines(&data, terminal_columns());
                    let joined = if raw {
                        lines.join("\r\n")
                    } else {
                        lines.join("\n")
                    };
                    print!("{joined}\r\n");
                    let _ = io::stdout().flush();
                }
            }
            Err(err) => {
                eprintln!("{}", sanitize_display_text(&err.to_string()));
            }
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !stopped.load(Ordering::SeqCst) {
            if raw && event::poll(Duration::from_millis(100)).unwrap_or(false) {
                if let Ok(Event::Key(key)) = event::read() {
                    let is_quit = matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q'))
                        || (key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL));
                    if is_quit {
                        stopped.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Ok(())
}

fn run_serve(port: u16) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let srv = start_server(ServerOptions {
            port,
            ..Default::default()
        })
        .await?;
        println!(
            "Context Lens: {}\nOpen this URL in the Claude Code or Codex desktop browser panel. Press Ctrl+C to stop.",
            srv.url
        );
        let _ = tokio::signal::ctrl_c().await;
        srv.shutdown().await;
        Ok(())
    })
}

fn run_cli(argv: &[String]) -> Result<i32> {
    if argv.is_empty() {
        if !io::stdin().is_terminal() {
            return Ok(run_hud_dispatch(&[]));
        }
        print!("{HELP}");
        return Ok(0);
    }

    if argv[0] == "hud" {
        return Ok(run_hud_dispatch(&argv[1..]));
    }
    if HUD_COMMANDS.contains(&argv[0].as_str()) {
        return Ok(run_hud_dispatch(argv));
    }
    if argv[0] == "setup" {
        let report = setup::run_setup(&argv[1..])?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(0);
    }

    let separator = argv.iter().position(|a| a == "--");
    let (head, native) = match separator {
        Some(idx) => (&argv[..idx], &argv[idx + 1..]),
        None => (argv, &[][..]),
    };

    let flags = parse_lens_flags(head)?;
    if flags.version {
        println!("context-lens {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    let command = flags.positionals.first().map(String::as_str);
    if flags.help || command.is_none() {
        print!("{HELP}");
        return Ok(0);
    }

    if let Some(ref cl) = flags.client
        && !NATIVE_CLIENTS.iter().any(|c| c.as_str() == cl)
    {
        bail!("--client 支持 claude、codex 或 agy");
    }
    let view = match flags.view.as_deref() {
        None | Some("budget") => ContextView::Budget,
        Some("model") => ContextView::Model,
        Some(_) => bail!("--view must be budget or model"),
    };

    match command.unwrap_or("") {
        "agy-statusline" => {
            capture_agy_statusline();
            Ok(0)
        }
        "codex" => launch_codex(native),
        "desktop" => {
            let port: u16 = match flags.port.as_deref() {
                None => DEFAULT_PORT,
                Some(raw) => raw
                    .parse::<u16>()
                    .map_err(|_| anyhow::anyhow!("Desktop port must be between 1 and 65535"))?,
            };
            launch_desktop(port, flags.install)?;
            Ok(0)
        }
        "serve" => {
            let port: u16 = match flags.port.as_deref() {
                None => DEFAULT_PORT,
                Some(raw) => raw
                    .parse::<u16>()
                    .map_err(|_| anyhow::anyhow!("Port must be an integer from 0 to 65535"))?,
            };
            run_serve(port)?;
            Ok(0)
        }
        "list" => {
            let mut collector = SessionCollector::default();
            let sessions: Vec<_> = collector
                .list(false)
                .iter()
                .filter(|s| {
                    flags
                        .client
                        .as_deref()
                        .is_none_or(|cl| s.info.client.as_str() == cl)
                })
                .map(|s| {
                    json!({
                        "key": session_key_info(&s.info),
                        "client": s.info.client.as_str(),
                        "cwd": s.info.cwd,
                        "updatedAt": s.info.updated_at,
                        "parentId": s.info.parent_id,
                        "surface": s.info.surface,
                    })
                })
                .collect();
            if flags.json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else {
                for s in &sessions {
                    let key = s["key"].as_str().unwrap_or("");
                    let cwd = sanitize_display_text(s["cwd"].as_str().unwrap_or(""));
                    let parent = s["parentId"]
                        .as_str()
                        .map(|p| format!(" (agent of {p})"))
                        .unwrap_or_default();
                    println!("{key}\t{cwd}{parent}");
                }
            }
            Ok(0)
        }
        "watch" => {
            run_watch(
                flags.session.as_deref(),
                flags.client.as_deref(),
                flags.cwd.as_deref(),
                view,
                flags.once,
                flags.json,
            )?;
            Ok(0)
        }
        _ => bail!("Unknown command.\n{HELP}"),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match run_cli(&argv) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(err) => {
            eprintln!("context-lens: {}", sanitize_display_text(&err.to_string()));
            ExitCode::FAILURE
        }
    }
}
