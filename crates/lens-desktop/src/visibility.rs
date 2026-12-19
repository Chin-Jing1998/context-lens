use crate::geometry::{Point, Rect, Size, clamped_origin, cubic_ease_snap, edge_snap_target};
use crate::model::{LensIsland, LensMotion, LensUIStyle, OrbitGeometry};

/// Polling never changes this state; only explicit UI and frontmost-application events do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LensVisibility {
    pub ball: bool,
    pub panel: bool,
    pub temporarily_hidden: bool,
    pub last_external: String,
}

impl LensVisibility {
    pub fn activate(&mut self, identity: &str, supported: bool, own: bool) {
        if own || identity == self.last_external {
            return;
        }
        if supported && identity != self.last_external {
            self.temporarily_hidden = false;
        }
        self.last_external = identity.to_owned();
        self.ball = supported && !self.temporarily_hidden;
        self.panel = false;
    }

    pub fn hide(&mut self) {
        self.temporarily_hidden = true;
        self.ball = false;
        self.panel = false;
    }

    pub fn restore(&mut self) {
        self.temporarily_hidden = false;
        self.ball = true;
    }

    pub fn open(&mut self) {
        self.restore();
        self.panel = true;
    }

    pub fn collapse(&mut self) {
        self.panel = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionSnap {
    pub from: Point,
    pub to: Point,
    pub started: f64,
}

/// Deterministic controller state for drag ownership, edge snapping, orbit alignment, and
/// missing-identity guards (shared by macOS, Windows, and `--self-test`).
#[derive(Debug, Clone)]
pub struct DesktopState {
    pub visibility: LensVisibility,
    pub ui_style: LensUIStyle,
    pub is_position_locked: bool,
    pub positioning: bool,
    pub position_revision: u64,
    pub position_snap: Option<PositionSnap>,
    pub orbit_open: bool,
    pub collapsed_origin: Option<Point>,
    pub pinned: bool,
    pub active_island: LensIsland,
    pub settings_presented: bool,
    pub detail_transition: u64,
    pub detail_sizing: bool,
    pub ball_origin: Point,
    pub orbit_origin: Point,
    pub panel_frame: Rect,
    pub saved_position: Option<Point>,
    pub target_client: Option<String>,
    pub selection: String,
    pub orca_session: String,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            visibility: LensVisibility::default(),
            ui_style: LensUIStyle::default(),
            is_position_locked: false,
            positioning: false,
            position_revision: 0,
            position_snap: None,
            orbit_open: false,
            collapsed_origin: None,
            pinned: false,
            active_island: LensIsland::Context,
            settings_presented: false,
            detail_transition: 0,
            detail_sizing: false,
            ball_origin: Point::new(800.0, 400.0),
            orbit_origin: Point::ZERO,
            panel_frame: Rect::new(0.0, 0.0, 360.0, 320.0),
            saved_position: None,
            target_client: None,
            selection: String::new(),
            orca_session: String::new(),
        }
    }
}

impl DesktopState {
    pub const BALL_SIZE: Size = Size::new(OrbitGeometry::BALL_SIZE, OrbitGeometry::BALL_SIZE);
    pub const ORBIT_SIZE: Size = Size::new(OrbitGeometry::DIAMETER, OrbitGeometry::DIAMETER);

    pub fn ball_frame(&self) -> Rect {
        Rect::from_parts(self.ball_origin, Self::BALL_SIZE)
    }

    pub fn orbit_frame(&self) -> Rect {
        Rect::from_parts(self.orbit_origin, Self::ORBIT_SIZE)
    }

    pub fn should_clear_unidentified_desktop(&self, visible_id: &str, visible_title: &str) -> bool {
        matches!(
            self.target_client.as_deref(),
            Some("codex" | "claude" | "agy")
        ) && visible_id.is_empty()
            && visible_title.is_empty()
    }

    pub fn show_orbit(&mut self, screen: Rect) -> bool {
        if self.positioning || !self.visibility.ball {
            return false;
        }
        if self.orbit_open {
            return true;
        }
        self.orbit_open = true;
        self.collapsed_origin = Some(self.ball_origin);
        let bf = self.ball_frame();
        let origin = clamped_origin(
            Point::new(
                bf.mid_x() - OrbitGeometry::CENTER.x,
                bf.mid_y() - OrbitGeometry::CENTER.y,
            ),
            Self::ORBIT_SIZE,
            screen.inset(8.0, 8.0),
        );
        self.orbit_origin = origin;
        self.ball_origin = Point::new(
            origin.x + OrbitGeometry::CENTER.x - Self::BALL_SIZE.width / 2.0,
            origin.y + OrbitGeometry::CENTER.y - Self::BALL_SIZE.height / 2.0,
        );
        true
    }

    pub fn close_orbit(&mut self, restore: bool) {
        self.orbit_open = false;
        self.pinned = false;
        self.detail_transition += 1;
        self.detail_sizing = false;
        self.visibility.collapse();
        if restore && let Some(origin) = self.collapsed_origin {
            self.ball_origin = origin;
        }
        self.collapsed_origin = None;
    }

    pub fn begin_ball_drag(&mut self) {
        self.position_revision += 1;
        self.positioning = true;
        self.position_snap = None;
        self.close_orbit(false);
    }

    pub fn move_ball_during_drag(&mut self, next_origin: Point, screen: Rect) {
        if !self.positioning || self.is_position_locked {
            return;
        }
        self.ball_origin = clamped_origin(next_origin, Self::BALL_SIZE, screen);
    }

    /// Returns `true` if animated edge-snapping started, `false` if finished immediately.
    pub fn end_ball_drag(&mut self, screen: Rect, motion_allowed: bool, now: f64) -> bool {
        if !self.positioning {
            return false;
        }
        let rev = self.position_revision;
        let start = self.ball_origin;
        let target = edge_snap_target(start, Self::BALL_SIZE, screen);
        if target == start || self.ui_style.motion() == LensMotion::Instant || !motion_allowed {
            self.finish_ball_position(target, rev, screen);
            return false;
        }
        self.position_snap = Some(PositionSnap {
            from: start,
            to: target,
            started: now,
        });
        true
    }

    /// Returns `true` if the snap animation completed on this tick.
    pub fn advance_ball_position(&mut self, revision: u64, now: f64, screen: Rect) -> bool {
        if !self.positioning || self.position_revision != revision {
            return false;
        }
        let Some(snap) = self.position_snap else {
            return false;
        };
        let progress = ((now - snap.started) / 0.28).clamp(0.0, 1.0);
        if progress >= 1.0 {
            self.finish_ball_position(snap.to, revision, screen);
            return true;
        }
        self.ball_origin = cubic_ease_snap(snap.from, snap.to, progress, Self::BALL_SIZE, screen);
        false
    }

    pub fn finish_ball_position(&mut self, point: Point, revision: u64, screen: Rect) {
        if !self.positioning || self.position_revision != revision {
            return;
        }
        self.position_snap = None;
        let clamped = clamped_origin(point, Self::BALL_SIZE, screen);
        self.ball_origin = clamped;
        self.saved_position = Some(clamped);
        self.positioning = false;
    }
}
