use crate::geometry::Point;
use crate::model::LensUITheme;
use anyhow::Result;
use lens_core::settings::{atomic_json, lens_home};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

fn default_menu_bar_metric() -> String {
    "context".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPrefs {
    pub ui_theme: String,
    pub view: String,
    pub theme: String,
    pub reduce_motion: bool,
    pub position_locked: bool,
    #[serde(default = "default_menu_bar_metric")]
    pub menu_bar_metric: String,
    #[serde(default = "default_true")]
    pub global_hotkey_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_y: Option<f64>,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        let default_theme = if cfg!(windows) { "ink" } else { "native" };
        Self {
            ui_theme: default_theme.to_owned(),
            view: "budget".to_owned(),
            theme: "auto".to_owned(),
            reduce_motion: false,
            position_locked: false,
            menu_bar_metric: default_menu_bar_metric(),
            global_hotkey_enabled: true,
            position_x: None,
            position_y: None,
        }
    }
}

impl DesktopPrefs {
    pub fn default_path() -> PathBuf {
        lens_home().join("desktop.json")
    }

    pub fn load_from(path: &Path) -> Self {
        let mut prefs = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return prefs;
        };
        let Ok(saved) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return prefs;
        };
        if let Some(t) = saved.get("uiTheme").and_then(|v| v.as_str())
            && LensUITheme::parse(t).is_some()
        {
            prefs.ui_theme = t.to_owned();
        }
        if let Some(v) = saved.get("view").and_then(|v| v.as_str())
            && matches!(v, "budget" | "model")
        {
            prefs.view = v.to_owned();
        }
        if let Some(th) = saved.get("theme").and_then(|v| v.as_str())
            && matches!(th, "auto" | "light" | "dark")
        {
            prefs.theme = th.to_owned();
        }
        if let Some(rm) = saved.get("reduceMotion").and_then(|v| v.as_bool()) {
            prefs.reduce_motion = rm;
        }
        if let Some(pl) = saved
            .get("positionLocked")
            .or_else(|| saved.get("locked"))
            .and_then(|v| v.as_bool())
        {
            prefs.position_locked = pl;
        }
        if let Some(metric) = saved.get("menuBarMetric").and_then(|v| v.as_str())
            && matches!(metric, "none" | "context" | "cost" | "both")
        {
            prefs.menu_bar_metric = metric.to_owned();
        }
        if let Some(hk) = saved.get("globalHotkeyEnabled").and_then(|v| v.as_bool()) {
            prefs.global_hotkey_enabled = hk;
        }
        if let (Some(x), Some(y)) = (
            saved
                .get("positionX")
                .or_else(|| saved.get("x"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite()),
            saved
                .get("positionY")
                .or_else(|| saved.get("y"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite()),
        ) {
            prefs.position_x = Some(x);
            prefs.position_y = Some(y);
        }
        prefs
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        atomic_json(path, self)
    }

    pub fn ui_theme_enum(&self) -> LensUITheme {
        LensUITheme::parse(&self.ui_theme).unwrap_or(LensUITheme::Native)
    }

    pub fn saved_position(&self) -> Option<Point> {
        Some(Point::new(self.position_x?, self.position_y?))
    }

    pub fn set_position(&mut self, point: Point) {
        self.position_x = Some(point.x);
        self.position_y = Some(point.y);
    }
}

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub port: u16,
    pub home: Option<PathBuf>,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            port: lens_server::DEFAULT_PORT,
            home: None,
        }
    }
}

impl LaunchConfig {
    pub fn resolve(args: &[String]) -> Self {
        let mut cfg = Self::default();

        // Check bundle Resources/launch.json if running inside Context Lens.app
        if let Ok(exe) = std::env::current_exe()
            && let Some(macos_dir) = exe.parent()
            && let Some(contents_dir) = macos_dir.parent()
        {
            let launch_file = contents_dir.join("Resources").join("launch.json");
            if let Ok(raw) = fs::read_to_string(&launch_file)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                if let Some(p) = val
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u16::try_from(v).ok())
                    .filter(|&p| p > 0)
                {
                    cfg.port = p;
                }
                if let Some(h) = val
                    .get("home")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    cfg.home = Some(PathBuf::from(h));
                }
            }
        }

        // CLI `--port` overrides launch.json
        for i in 0..args.len() {
            if args[i] == "--port"
                && let Some(raw) = args.get(i + 1)
                && let Ok(p) = raw.parse::<u16>()
            {
                cfg.port = p;
            } else if let Some(raw) = args[i].strip_prefix("--port=")
                && let Ok(p) = raw.parse::<u16>()
            {
                cfg.port = p;
            }
        }

        cfg
    }
}
