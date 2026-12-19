#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    pub const fn from_parts(origin: Point, size: Size) -> Self {
        Self { origin, size }
    }

    pub const fn min_x(self) -> f64 {
        self.origin.x
    }

    pub const fn max_x(self) -> f64 {
        self.origin.x + self.size.width
    }

    pub const fn mid_x(self) -> f64 {
        self.origin.x + self.size.width / 2.0
    }

    pub const fn min_y(self) -> f64 {
        self.origin.y
    }

    pub const fn max_y(self) -> f64 {
        self.origin.y + self.size.height
    }

    pub const fn mid_y(self) -> f64 {
        self.origin.y + self.size.height / 2.0
    }

    pub fn inset(self, dx: f64, dy: f64) -> Self {
        Self::new(
            self.origin.x + dx,
            self.origin.y + dy,
            (self.size.width - 2.0 * dx).max(0.0),
            (self.size.height - 2.0 * dy).max(0.0),
        )
    }

    pub fn contains_point(self, p: Point) -> bool {
        p.x >= self.min_x() && p.x <= self.max_x() && p.y >= self.min_y() && p.y <= self.max_y()
    }

    pub fn contains_rect(self, inner: Rect) -> bool {
        inner.min_x() >= self.min_x() - 1e-6
            && inner.max_x() <= self.max_x() + 1e-6
            && inner.min_y() >= self.min_y() - 1e-6
            && inner.max_y() <= self.max_y() + 1e-6
    }
}

pub fn clamped_origin(point: Point, size: Size, screen: Rect) -> Point {
    Point {
        x: screen.min_x().max(point.x.min(screen.max_x() - size.width)),
        y: screen
            .min_y()
            .max(point.y.min(screen.max_y() - size.height)),
    }
}

pub fn menu_anchor(point: Point, size: Size, screen: Rect, right_to_left: bool) -> Point {
    let clamped_size = Size::new(
        size.width.min(screen.size.width),
        size.height.min(screen.size.height),
    );
    let left = if right_to_left {
        point.x - clamped_size.width
    } else {
        point.x
    };
    let origin = clamped_origin(
        Point::new(left, point.y - clamped_size.height),
        clamped_size,
        screen,
    );
    Point::new(
        origin.x
            + if right_to_left {
                clamped_size.width
            } else {
                0.0
            },
        origin.y + clamped_size.height,
    )
}

pub fn fitted_frame(frame: Rect, screen: Rect) -> Rect {
    let size = Size::new(
        frame.size.width.min(screen.size.width),
        frame.size.height.min(screen.size.height),
    );
    Rect::from_parts(clamped_origin(frame.origin, size, screen), size)
}

pub fn island_text_origins(title: Rect, value: Rect, bounds: Rect) -> (Point, Point) {
    let gap = 5.0;
    let top = bounds.mid_y() + (title.size.height + gap + value.size.height) / 2.0;
    let title_pos = Point::new(bounds.mid_x() - title.mid_x(), top - title.max_y());
    let value_pos = Point::new(
        bounds.mid_x() - value.mid_x(),
        top - title.size.height - gap - value.max_y(),
    );
    (title_pos, value_pos)
}

pub fn edge_snap_target(start: Point, size: Size, screen: Rect) -> Point {
    let mut target = clamped_origin(start, size, screen);
    if (target.x - screen.min_x()).abs() < 24.0 {
        target.x = screen.min_x() + 8.0;
    } else if (target.x + size.width - screen.max_x()).abs() < 24.0 {
        target.x = screen.max_x() - size.width - 8.0;
    }
    if (target.y - screen.min_y()).abs() < 24.0 {
        target.y = screen.min_y() + 8.0;
    } else if (target.y + size.height - screen.max_y()).abs() < 24.0 {
        target.y = screen.max_y() - size.height - 8.0;
    }
    clamped_origin(target, size, screen)
}

/// Evaluates the cubic-bezier(0.34, 1.56, 0.64, 1.0) overshoot snap easing curve.
pub fn cubic_ease_snap(from: Point, to: Point, progress: f64, size: Size, screen: Rect) -> Point {
    let p = progress.clamp(0.0, 1.0);
    if p >= 1.0 {
        return clamped_origin(to, size, screen);
    }
    let mut low = 0.0;
    let mut high = 1.0;
    let mut t = p;
    for _ in 0..18 {
        let u = 1.0 - t;
        let x = 3.0 * u * u * t * 0.34 + 3.0 * u * t * t * 0.64 + t * t * t;
        if x < p {
            low = t;
        } else {
            high = t;
        }
        t = (low + high) / 2.0;
    }
    let u = 1.0 - t;
    let eased = 3.0 * u * u * t * 1.56 + 3.0 * u * t * t + t * t * t;
    let point = Point::new(
        from.x + (to.x - from.x) * eased,
        from.y + (to.y - from.y) * eased,
    );
    clamped_origin(point, size, screen)
}

pub fn detail_panel_frame(orbit_frame: Rect, desired_size: Size, screen: Rect) -> Rect {
    let safe = screen.inset(8.0, 8.0);
    let size = Size::new(
        desired_size.width.min(safe.size.width),
        desired_size
            .height
            .ceil()
            .clamp(112.0, 640.0_f64.min(safe.size.height)),
    );
    let left = orbit_frame.min_x() - size.width - 10.0;
    let x = if left >= safe.min_x() {
        left
    } else {
        orbit_frame.max_x() + 10.0
    };
    let origin = clamped_origin(
        Point::new(x, orbit_frame.mid_y() - size.height / 2.0),
        size,
        safe,
    );
    Rect::from_parts(origin, size)
}
