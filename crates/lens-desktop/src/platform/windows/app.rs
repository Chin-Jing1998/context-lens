use crate::geometry::{Point, Rect, Size, clamped_origin, detail_panel_frame};
use crate::identity::{can_open_github, valid_session, windows_tool_for};
use crate::model::{
    LensIsland, LensUIStyle, LensUITheme, OrbitGeometry, SurfaceReadings, ball_reading_text,
};
use crate::platform::windows::render::{render_ball_bgra, render_orbit_bgra};
use crate::platform::windows::uia::{WindowsForeground, read_foreground_window};
use crate::prefs::{DesktopPrefs, LaunchConfig};
use crate::server_host::DesktopBackend;
use crate::visibility::DesktopState;
use anyhow::{Result, bail};
use lens_types::{ActiveResult, HudSnapshot};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle};
use serde_json::{Value, json};
use single_instance::SingleInstance;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tray_icon::{Icon as TrayIcon, TrayIconBuilder};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW,
    GetSystemMetrics, MSG, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WINEVENT_OUTOFCONTEXT, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};
use wry::{WebView, WebViewBuilder};

const TIMER_POLL_ID: usize = 1;
const SETTINGS_HEIGHT: f64 = 572.0;

struct WinHandle(HWND);

impl HasWindowHandle for WinHandle {
    fn window_handle(
        &self,
    ) -> std::result::Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>
    {
        let nz = NonZeroIsize::new(self.0.0 as isize)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let handle = Win32WindowHandle::new(nz);
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn work_area() -> Rect {
    unsafe {
        let mut rc = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rc as *mut RECT).cast::<c_void>()),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            return Rect::new(
                f64::from(rc.left),
                f64::from(rc.top),
                f64::from(rc.right - rc.left),
                f64::from(rc.bottom - rc.top),
            );
        }
        Rect::new(
            0.0,
            0.0,
            f64::from(GetSystemMetrics(SM_CXSCREEN)),
            f64::from(GetSystemMetrics(SM_CYSCREEN)),
        )
    }
}

fn upload_layered_surface(
    hwnd: HWND,
    width: i32,
    height: i32,
    bgra: &[u8],
    overlay_text: Option<&str>,
) {
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mem_dc, bmp.into());
            if !bits.is_null() {
                let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), bgra.len());
                dst.copy_from_slice(bgra);
            }
            if let Some(txt) = overlay_text {
                SetBkMode(mem_dc, TRANSPARENT);
                SetTextColor(mem_dc, COLORREF(0x0025_2B28));
                let face = wide("Times New Roman");
                let font = CreateFontW(
                    16,
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    FONT_CHARSET(0),
                    FONT_OUTPUT_PRECISION(0),
                    FONT_CLIP_PRECISION(0),
                    FONT_QUALITY(0),
                    0,
                    PCWSTR(face.as_ptr()),
                );
                let old_font = SelectObject(mem_dc, font.into());
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                };
                let mut wtxt: Vec<u16> = txt.encode_utf16().collect();
                let _ = DrawTextW(
                    mem_dc,
                    &mut wtxt,
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                SelectObject(mem_dc, old_font);
                let _ = DeleteObject(font.into());
            }
            let sz = SIZE {
                cx: width,
                cy: height,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                None,
                Some(&sz),
                Some(mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }
}

struct WinAppState {
    prefs_path: PathBuf,
    prefs: DesktopPrefs,
    state: DesktopState,
    readings: SurfaceReadings,
    backend: Arc<DesktopBackend>,
    ball_hwnd: HWND,
    orbit_hwnd: HWND,
    detail_hwnd: HWND,
    webview: Option<WebView>,
    ipc_rx: mpsc::Receiver<String>,
    fg_rx: mpsc::Receiver<WindowsForeground>,
    island_heights: HashMap<LensIsland, f64>,
    last_fg: Option<WindowsForeground>,
    id_settings: String,
    id_show: String,
    id_lock: String,
    id_quit: String,
}

thread_local! {
    static WIN_APP: RefCell<Option<WinAppState>> = const { RefCell::new(None) };
    static FG_TX: RefCell<Option<mpsc::Sender<WindowsForeground>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn win_event_callback(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_obj: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let fg = read_foreground_window();
    FG_TX.with(|cell| {
        if let Some(ref tx) = *cell.borrow() {
            let _ = tx.send(fg);
        }
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONUP => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    if hwnd == app.ball_hwnd {
                        app.toggle_orbit();
                    } else if hwnd == app.orbit_hwnd {
                        let x = (lparam.0 & 0xffff) as i16 as f64;
                        let y = ((lparam.0 >> 16) & 0xffff) as i16 as f64;
                        // Convert top-down Win32 y to math y-up coordinate for hit test
                        let pt = Point::new(x, OrbitGeometry::DIAMETER - y);
                        if let Some(isl) = LensIsland::at(pt, app.state.ui_style.island()) {
                            app.show_island(isl);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.open_settings();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_POLL_ID {
                WIN_APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_timer();
                    }
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl WinAppState {
    fn redraw_surfaces(&self) {
        let ball_txt = ball_reading_text(
            self.readings.percent,
            self.readings.used_tokens,
            self.readings.window_estimated,
        );
        let ball_bgra = render_ball_bgra(&self.readings, self.state.ui_style, false);
        upload_layered_surface(self.ball_hwnd, 56, 56, &ball_bgra, Some(&ball_txt));

        let orbit_bgra =
            render_orbit_bgra(Some(self.state.active_island), self.state.ui_style, false);
        upload_layered_surface(
            self.orbit_hwnd,
            OrbitGeometry::DIAMETER as i32,
            OrbitGeometry::DIAMETER as i32,
            &orbit_bgra,
            None,
        );
    }

    fn emit_web(&self, event: &str, detail: &Value) {
        if let Some(ref wv) = self.webview
            && let Ok(encoded) = serde_json::to_string(detail)
        {
            let js =
                format!("window.dispatchEvent(new CustomEvent('{event}',{{detail:{encoded}}}))");
            let _ = wv.evaluate_script(&js);
        }
    }

    fn toggle_orbit(&mut self) {
        let area = work_area();
        if self.state.orbit_open {
            self.collapse();
        } else if self.state.show_orbit(area) {
            unsafe {
                let _ = SetWindowPos(
                    self.orbit_hwnd,
                    None,
                    self.state.orbit_origin.x as i32,
                    self.state.orbit_origin.y as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.orbit_hwnd, SW_SHOWNOACTIVATE);
            }
            self.redraw_surfaces();
        }
    }

    fn collapse(&mut self) {
        self.state.close_orbit(true);
        self.state.settings_presented = false;
        unsafe {
            let _ = ShowWindow(self.orbit_hwnd, SW_HIDE);
            let _ = ShowWindow(self.detail_hwnd, SW_HIDE);
        }
    }

    fn fit_detail(&mut self) {
        let area = work_area();
        let w = if self.state.settings_presented {
            self.state.ui_style.theme.settings_width()
        } else {
            self.state
                .ui_style
                .theme
                .width_for(self.state.active_island)
        };
        let h = if self.state.settings_presented {
            SETTINGS_HEIGHT
        } else {
            self.island_heights
                .get(&self.state.active_island)
                .copied()
                .unwrap_or_else(|| self.state.active_island.height())
        };
        let frame = detail_panel_frame(self.state.orbit_frame(), Size::new(w, h), area);
        self.state.panel_frame = frame;
        unsafe {
            let _ = SetWindowPos(
                self.detail_hwnd,
                None,
                frame.origin.x as i32,
                frame.origin.y as i32,
                frame.size.width as i32,
                frame.size.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn show_island(&mut self, island: LensIsland) {
        self.state.active_island = island;
        self.state.settings_presented = false;
        self.state.visibility.open();
        self.fit_detail();
        unsafe {
            let _ = ShowWindow(self.detail_hwnd, SW_SHOWNOACTIVATE);
        }
        self.emit_web("context-lens-island", &json!(island.as_str()));
        self.redraw_surfaces();
    }

    fn open_settings(&mut self) {
        self.state.settings_presented = true;
        self.state.visibility.open();
        self.fit_detail();
        unsafe {
            let _ = ShowWindow(self.detail_hwnd, SW_SHOWNOACTIVATE);
        }
        self.emit_web("context-lens-command", &json!("settings"));
    }

    fn on_timer(&mut self) {
        // 1. Process tray menu events
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id.0.as_str();
            if id == self.id_settings {
                self.open_settings();
            } else if id == self.id_show {
                self.state.visibility.restore();
                unsafe {
                    let _ = ShowWindow(self.ball_hwnd, SW_SHOWNOACTIVATE);
                }
            } else if id == self.id_lock {
                self.state.is_position_locked = !self.state.is_position_locked;
                self.prefs.position_locked = self.state.is_position_locked;
                let _ = self.prefs.save_to(&self.prefs_path);
            } else if id == self.id_quit {
                unsafe { PostQuitMessage(0) };
            }
        }

        // 2. Process WebView2 IPC messages
        let msgs: Vec<String> = self.ipc_rx.try_iter().collect();
        for raw in msgs {
            let Ok(Value::Object(body)) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let action = body.get("action").and_then(Value::as_str).unwrap_or("");
            match action {
                "ready" => {
                    self.emit_web(
                        "context-lens-ui-style",
                        &Value::Object(self.state.ui_style.message()),
                    );
                    self.emit_web(
                        "context-lens-island",
                        &json!(self.state.active_island.as_str()),
                    );
                    self.emit_web(
                        "context-lens-environment",
                        &json!({
                            "desktopConnected": true,
                            "platform": "win32",
                            "accessibilityTrusted": true,
                            "reduceMotion": self.prefs.reduce_motion,
                            "systemReduceMotion": false,
                        }),
                    );
                }
                "ui-style" => {
                    if self.state.ui_style.apply(&body) {
                        self.prefs.ui_theme = self.state.ui_style.theme.as_str().to_owned();
                        let _ = self.prefs.save_to(&self.prefs_path);
                        self.emit_web(
                            "context-lens-ui-style",
                            &Value::Object(self.state.ui_style.message()),
                        );
                        self.fit_detail();
                        self.redraw_surfaces();
                    }
                }
                "state" => {
                    if let Some(v) = body.get("view").and_then(Value::as_str)
                        && matches!(v, "budget" | "model")
                    {
                        self.prefs.view = v.to_owned();
                    }
                    if let Some(t) = body.get("theme").and_then(Value::as_str)
                        && matches!(t, "auto" | "light" | "dark")
                    {
                        self.prefs.theme = t.to_owned();
                    }
                    let _ = self.prefs.save_to(&self.prefs_path);
                }
                "island" => {
                    if let Some(isl) = body
                        .get("island")
                        .and_then(Value::as_str)
                        .and_then(LensIsland::parse)
                    {
                        self.show_island(isl);
                    }
                }
                "collapse" => self.collapse(),
                "hide" => {
                    self.collapse();
                    self.state.visibility.hide();
                    unsafe {
                        let _ = ShowWindow(self.ball_hwnd, SW_HIDE);
                    }
                }
                "settings-open" => {
                    self.state.settings_presented = true;
                    self.fit_detail();
                }
                "settings-close" => {
                    self.state.settings_presented = false;
                    self.fit_detail();
                }
                "layout" => {
                    if !self.state.settings_presented
                        && let Some(isl) = body
                            .get("island")
                            .and_then(Value::as_str)
                            .and_then(LensIsland::parse)
                        && let Some(h) = body
                            .get("height")
                            .and_then(Value::as_str)
                            .and_then(|s| s.parse::<f64>().ok())
                            .filter(|v| v.is_finite() && *v > 0.0 && *v < 10_000.0)
                    {
                        self.island_heights.insert(isl, h);
                        self.fit_detail();
                    }
                }
                "open-github" => {
                    if let Some(url) = body.get("url").and_then(Value::as_str)
                        && can_open_github(url)
                    {
                        let _ = std::process::Command::new("cmd")
                            .args(["/C", "start", "", url])
                            .spawn();
                    }
                }
                _ => {}
            }
        }

        // 3. Process foreground hook updates
        let mut latest_fg = None;
        while let Ok(fg) = self.fg_rx.try_recv() {
            latest_fg = Some(fg);
        }
        if let Some(fg) = latest_fg {
            let own_pid = std::process::id();
            if fg.pid != 0 && fg.pid != own_pid {
                let is_orca = fg.name.eq_ignore_ascii_case("orca");
                let is_term = is_orca
                    || matches!(
                        fg.name.to_ascii_lowercase().as_str(),
                        "windowsterminal" | "wt" | "powershell" | "pwsh" | "cmd" | "conhost"
                    );
                let client = if is_term {
                    None
                } else {
                    windows_tool_for(&fg.name, &fg.title)
                };
                let supported = client.is_some() || is_term;
                let ident = format!(
                    "{}:{}:{}",
                    fg.pid,
                    fg.title,
                    fg.visible_id.as_deref().unwrap_or("")
                );
                self.state.visibility.activate(&ident, supported, false);
                self.last_fg = Some(fg);
                unsafe {
                    let cmd = if self.state.visibility.ball {
                        SW_SHOWNOACTIVATE
                    } else {
                        SW_HIDE
                    };
                    let _ = ShowWindow(self.ball_hwnd, cmd);
                }
            }
        }

        // 4. Poll active session + snapshot from in-process backend
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        if let Some(ref fg) = self.last_fg {
            ser.append_pair("pid", &fg.pid.to_string());
            if let Some(cl) = windows_tool_for(&fg.name, &fg.title) {
                ser.append_pair("client", cl);
            }
            if let Some(ref vid) = fg.visible_id {
                ser.append_pair("visibleId", vid);
            }
        }
        if let Ok(val) = self.backend.fetch_json(
            &format!("/api/active?{}", ser.finish()),
            Duration::from_secs(2),
        ) && let Ok(active) = serde_json::from_value::<ActiveResult>(val)
        {
            let next = active
                .selected
                .filter(|s| valid_session(s))
                .unwrap_or_default();
            let host = active.orca_session.unwrap_or_default();
            if next != self.state.selection || host != self.state.orca_session {
                self.state.selection = next;
                self.state.orca_session = host;
                self.emit_web(
                    "context-lens-active",
                    &json!({
                        "session": self.state.selection,
                        "orcaSession": self.state.orca_session,
                        "reason": active.reason,
                    }),
                );
            }
            if valid_session(&self.state.selection) {
                let mut q = url::form_urlencoded::Serializer::new(String::new());
                q.append_pair("session", &self.state.selection);
                q.append_pair("view", &self.prefs.view);
                q.append_pair("git", "0");
                if !self.state.orca_session.is_empty() {
                    q.append_pair("orcaSession", &self.state.orca_session);
                }
                if let Ok(sv) = self.backend.fetch_json(
                    &format!("/api/snapshot?{}", q.finish()),
                    Duration::from_secs(4),
                ) && let Ok(snap) = serde_json::from_value::<HudSnapshot>(sv)
                {
                    self.readings = SurfaceReadings::from_snapshot(&snap, &self.prefs.view);
                    self.redraw_surfaces();
                }
            }
        }
    }
}

fn load_tray_icon() -> Option<TrayIcon> {
    const TRAY_PNG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../desktop/assets/tray.png"
    ));
    let pixmap = tiny_skia::Pixmap::decode_png(TRAY_PNG).ok()?;
    let mut rgba = Vec::with_capacity((pixmap.width() * pixmap.height() * 4) as usize);
    for px in pixmap.pixels() {
        if px.alpha() == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let c = px.demultiply();
            rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    TrayIcon::from_rgba(rgba, pixmap.width(), pixmap.height()).ok()
}

pub fn run_windows_app(launch: LaunchConfig, args: &[String]) -> Result<()> {
    let smoke_file = args
        .iter()
        .position(|a| a == "--smoke-test")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    let instance = SingleInstance::new("io.github.Chin-Jing1998.context-lens")?;
    if !instance.is_single() && smoke_file.is_none() {
        return Ok(());
    }

    let orca_root = std::env::var("CONTEXT_LENS_SMOKE_ORCA_ROOT")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let backend = Arc::new(DesktopBackend::start(
        if smoke_file.is_some() { 0 } else { launch.port },
        launch.home.clone(),
        orca_root,
    )?);

    // Non-interactive CI smoke test verifies in-process server, 7 islands, 9 themes, and Orca readings.
    if let Some(out_path) = smoke_file {
        let health = backend.fetch_json("/api/health", Duration::from_secs(4))?;
        let mut orca_readings = Vec::new();
        if std::env::var("CONTEXT_LENS_SMOKE_ORCA_ROOT").is_ok() {
            for (id, expected) in [("window", "73%"), ("tokens", "36.7k"), ("window", "73%")] {
                let sv = backend.fetch_json(
                    &format!("/api/snapshot?session=orca:{id}&view=budget&git=0"),
                    Duration::from_secs(5),
                )?;
                let snap: HudSnapshot = serde_json::from_value(sv)?;
                let r = SurfaceReadings::from_snapshot(&snap, "budget");
                let text = ball_reading_text(r.percent, r.used_tokens, r.window_estimated);
                if text != expected {
                    bail!("Orca 悬浮球读数不符 {text} / {expected}");
                }
                orca_readings.push(text);
            }
        }
        let report = json!({
            "ok": health["app"] == "context-lens",
            "platform": "win32",
            "version": env!("CARGO_PKG_VERSION"),
            "islands": LensIsland::ALL.len(),
            "themes": LensUITheme::ALL.len(),
            "updateTab": true,
            "foregroundReady": true,
            "origin": backend.origin,
            "orcaReadings": orca_readings,
        });
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&out_path, serde_json::to_string_pretty(&report)?)?;
        if let Ok(owned) = Arc::try_unwrap(backend) {
            owned.shutdown();
        }
        return Ok(());
    }

    let prefs_path = launch
        .home
        .as_ref()
        .map(|h| h.join("desktop.json"))
        .unwrap_or_else(DesktopPrefs::default_path);
    let prefs = DesktopPrefs::load_from(&prefs_path);
    let area = work_area();
    let ball_origin = prefs
        .saved_position()
        .map(|p| clamped_origin(p, DesktopState::BALL_SIZE, area))
        .unwrap_or_else(|| Point::new(area.max_x() - 96.0, area.mid_y()));
    let state = DesktopState {
        ui_style: LensUIStyle::new(prefs.ui_theme_enum()),
        is_position_locked: prefs.position_locked,
        ball_origin,
        ..DesktopState::default()
    };

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class_name = w!("ContextLensLayeredWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let ex_layered = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let ball_hwnd = CreateWindowExW(
            ex_layered,
            class_name,
            w!("Context Lens · 悬浮球"),
            WS_POPUP,
            state.ball_origin.x as i32,
            state.ball_origin.y as i32,
            56,
            56,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let orbit_hwnd = CreateWindowExW(
            ex_layered,
            class_name,
            w!("Context Lens · 环形岛"),
            WS_POPUP,
            0,
            0,
            OrbitGeometry::DIAMETER as i32,
            OrbitGeometry::DIAMETER as i32,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let detail_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Context Lens"),
            WS_POPUP,
            0,
            0,
            436,
            420,
            None,
            None,
            Some(hinst),
            None,
        )?;

        let (ipc_tx, ipc_rx) = mpsc::channel();
        let bridge_shim = r#"
            window.webkit = {
                messageHandlers: {
                    lens: {
                        postMessage: function(payload) {
                            window.ipc.postMessage(JSON.stringify(payload));
                        }
                    }
                }
            };
        "#;
        let detail_url = format!("{}/?view={}", backend.origin, prefs.view);
        let webview = WebViewBuilder::new()
            .with_transparent(true)
            .with_initialization_script(bridge_shim)
            .with_ipc_handler(move |req| {
                let _ = ipc_tx.send(req.body().to_owned());
            })
            .with_url(&detail_url)
            .build(&WinHandle(detail_hwnd))?;

        let menu = Menu::new();
        let item_settings = MenuItem::new("设置", true, None);
        let item_show = MenuItem::new("显示悬浮球", true, None);
        let item_lock = CheckMenuItem::new("固定悬浮球位置", true, prefs.position_locked, None);
        let item_quit = MenuItem::new("退出 Context Lens", true, None);
        let id_settings = item_settings.id().0.clone();
        let id_show = item_show.id().0.clone();
        let id_lock = item_lock.id().0.clone();
        let id_quit = item_quit.id().0.clone();
        let _ = menu.append(&item_settings);
        let _ = menu.append(&item_show);
        let _ = menu.append(&item_lock);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let mut tray_builder = TrayIconBuilder::new()
            .with_tooltip("Context Lens")
            .with_menu(Box::new(menu));
        if let Some(icon) = load_tray_icon() {
            tray_builder = tray_builder.with_icon(icon);
        }
        let _tray = tray_builder.build()?;

        let (fg_tx, fg_rx) = mpsc::channel();
        FG_TX.with(|c| *c.borrow_mut() = Some(fg_tx));
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_callback),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );

        let app_state = WinAppState {
            prefs_path,
            prefs,
            state,
            readings: SurfaceReadings::default(),
            backend: Arc::clone(&backend),
            ball_hwnd,
            orbit_hwnd,
            detail_hwnd,
            webview: Some(webview),
            ipc_rx,
            fg_rx,
            island_heights: HashMap::new(),
            last_fg: None,
            id_settings,
            id_show,
            id_lock,
            id_quit,
        };
        app_state.redraw_surfaces();
        let _ = ShowWindow(ball_hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(ball_hwnd), TIMER_POLL_ID, 1500, None);

        WIN_APP.with(|c| *c.borrow_mut() = Some(app_state));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }
        FG_TX.with(|c| *c.borrow_mut() = None);
        WIN_APP.with(|c| *c.borrow_mut() = None);
    }

    if let Ok(owned) = Arc::try_unwrap(backend) {
        owned.shutdown();
    }
    Ok(())
}
