use crate::geometry::{
    Point, Rect, Size, clamped_origin, detail_panel_frame, fitted_frame, menu_anchor,
};
use crate::identity::{
    AntigravityAXGate, FrontmostSession, agent_client, can_open_github, terminal_host,
    valid_session,
};
use crate::model::{
    LensIsland, LensMotion, LensUIStyle, LensUITheme, OrbitGeometry, SurfaceReadings,
    context_reading,
};
use crate::platform::macos::ax::{
    frontmost_session, is_process_trusted, prompt_accessibility_trust, set_manual_accessibility,
};
use crate::platform::macos::draw::{
    CGContextRef, CGPathRelease, build_orbit_surface_mask, draw_ball_in_context,
    draw_orbit_in_context,
};
use crate::platform::macos::system::{
    GlobalHotKey, SingleInstanceLock, post_activate_notification, register_activate_observer,
    unregister_activate_observer,
};
use crate::prefs::{DesktopPrefs, LaunchConfig};
use crate::server_host::DesktopBackend;
use crate::visibility::DesktopState;
use anyhow::{Result, bail};
use block2::Block;
use lens_types::{ActiveResult, HudSnapshot, UsageThresholds};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, Sel};
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAppearance, NSAppearanceCustomization,
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent,
    NSGraphicsContext, NSImage, NSMenu, NSMenuItem, NSPanel, NSRunningApplication, NSScreen,
    NSStatusBar, NSStatusItem, NSTrackingArea, NSTrackingAreaOptions,
    NSUserInterfaceLayoutDirection, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSString,
    NSTimer, NSURL, NSURLRequest,
};
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming, CAShapeLayer, CATransaction};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKScriptMessage,
    WKUserContentController, WKWebView, WKWebViewConfiguration,
};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const FLOATING_WINDOW_LEVEL: isize = 3; // kCGFloatingWindowLevel
const SETTINGS_HEIGHT: f64 = 572.0;

#[derive(Debug)]
enum PollCommand {
    FetchActive {
        revision: u64,
        client: Option<String>,
        pid: Option<i32>,
        hint: FrontmostSession,
        manual: bool,
    },
    FetchSnapshot {
        revision: u64,
        session: String,
        view: String,
        orca_session: String,
    },
    Shutdown,
}

#[derive(Debug)]
enum PollReply {
    Active {
        revision: u64,
        result: Result<ActiveResult, String>,
        manual: bool,
    },
    Snapshot {
        revision: u64,
        session: String,
        view: String,
        result: Result<Box<HudSnapshot>, String>,
    },
}

struct BallRenderData {
    percent: Option<f64>,
    used_tokens: Option<f64>,
    window_estimated: bool,
    thresholds: UsageThresholds,
    protected_branch: bool,
    style: LensUIStyle,
    pressed_highlight: bool,
}

struct OrbitRenderData {
    selected: Option<LensIsland>,
    values: std::collections::BTreeMap<LensIsland, String>,
    style: LensUIStyle,
}

struct AppController {
    mtm: MainThreadMarker,
    prefs_path: PathBuf,
    prefs: DesktopPrefs,
    state: DesktopState,
    backend_port: u16,
    origin: String,
    poll_tx: mpsc::Sender<PollCommand>,
    poll_rx: mpsc::Receiver<PollReply>,

    ball: Option<Retained<NSPanel>>,
    ball_view: Option<Retained<LensBallView>>,
    orbit: Option<Retained<NSPanel>>,
    orbit_view: Option<Retained<LensOrbitView>>,
    panel: Option<Retained<LensDetailPanel>>,
    web: Option<Retained<LensDetailWebView>>,
    status: Option<Retained<NSStatusItem>>,
    ball_menu: Option<Retained<NSMenu>>,
    delegate: Option<Retained<LensAppDelegate>>,
    tick_timer: Option<Retained<NSTimer>>,

    ball_render: BallRenderData,
    orbit_render: OrbitRenderData,
    last_readings: SurfaceReadings,
    backend_change_seq: Option<Arc<AtomicU64>>,
    last_seen_seq: u64,
    last_seq_refresh_at: Instant,
    hotkey: Option<GlobalHotKey>,
    island_heights: HashMap<LensIsland, f64>,
    hover_island: Option<LensIsland>,
    hover_since: Instant,
    left_since: Option<Instant>,
    last_poll_at: Instant,
    mouse_start: Point,
    window_start: Point,
    dragged: bool,
    control_click: bool,
    ball_menu_open: bool,
    suppress_ball_hover: bool,

    target_pid: Option<i32>,
    visible_hint: FrontmostSession,
    agy_ax_gate: AntigravityAXGate,
    supported_foreground: bool,
    target_revision: u64,
    active_in_flight: bool,
    snapshot_in_flight: bool,
    detection_requested: bool,
    reported_accessibility: Option<bool>,
    pending_settings: bool,
    web_ready: bool,
    started_at: Instant,
    audit_path: Option<PathBuf>,
    audit_events: Vec<String>,
}

thread_local! {
    static CTRL: RefCell<Option<AppController>> = const { RefCell::new(None) };
}

fn with_ctrl<R>(f: impl FnOnce(&mut AppController) -> R) -> Option<R> {
    CTRL.with(|cell| {
        let mut borrow = cell.try_borrow_mut().ok()?;
        borrow.as_mut().map(f)
    })
}

fn with_ctrl_ref<R>(f: impl FnOnce(&AppController) -> R) -> Option<R> {
    CTRL.with(|cell| {
        let borrow = cell.try_borrow().ok()?;
        borrow.as_ref().map(f)
    })
}

fn event_screen_point(view: &NSView, event: &NSEvent) -> Point {
    let loc = event.locationInWindow();
    view.window()
        .map(|w| {
            let p = w.convertPointToScreen(loc);
            Point::new(p.x, p.y)
        })
        .unwrap_or_else(|| {
            let p = NSEvent::mouseLocation();
            Point::new(p.x, p.y)
        })
}

struct BallMenuGuard;

impl Drop for BallMenuGuard {
    fn drop(&mut self) {
        with_ctrl(|c| c.finish_ball_menu());
    }
}

fn present_ball_menu(point: Point) -> bool {
    let Some((menu, anchor)) = with_ctrl(|c| c.prepare_ball_menu(point)).flatten() else {
        return false;
    };
    let _guard = BallMenuGuard;
    // Run AppKit's modal menu loop with CTRL unborrowed so menuWillOpen:,
    // menu actions (showPanel:, showSettings:, toggleBall:, etc.), and
    // drawRect: can safely re-enter AppController.
    let _ = menu.popUpMenuPositioningItem_atLocation_inView(
        None,
        NSPoint::new(anchor.x, anchor.y),
        None,
    );
    true
}

fn ns_rect(r: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(r.origin.x, r.origin.y),
        NSSize::new(r.size.width, r.size.height),
    )
}

fn rect_from_ns(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

fn is_dark_view(view: &NSView) -> bool {
    let appearance = view.effectiveAppearance();
    let dark_name = NSString::from_str("NSAppearanceNameDarkAqua");
    let aqua_name = NSString::from_str("NSAppearanceNameAqua");
    let arr = NSArray::from_slice(&[&*dark_name, &*aqua_name]);
    appearance
        .bestMatchFromAppearancesWithNames(&arr)
        .is_some_and(|m| m.to_string() == "NSAppearanceNameDarkAqua")
}

fn current_cg_context() -> Option<CGContextRef> {
    let ctx = NSGraphicsContext::currentContext()?;
    let ptr: *mut c_void = unsafe { msg_send![&ctx, CGContext] };
    (!ptr.is_null()).then_some(ptr)
}

fn system_reduce_motion() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldReduceMotion()
}

fn system_reduce_transparency() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldReduceTransparency()
}

fn system_increase_contrast() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldIncreaseContrast()
}

fn main_screen_visible(mtm: MainThreadMarker) -> Rect {
    NSScreen::mainScreen(mtm)
        .map(|s| rect_from_ns(s.visibleFrame()))
        .unwrap_or_else(|| Rect::new(0.0, 24.0, 1440.0, 876.0))
}

fn screen_visible_for_point(mtm: MainThreadMarker, pt: Point) -> Rect {
    let screens = NSScreen::screens(mtm);
    for screen in screens.iter() {
        let frame = rect_from_ns(screen.frame());
        if frame.contains_point(pt) {
            return rect_from_ns(screen.visibleFrame());
        }
    }
    main_screen_visible(mtm)
}

fn screen_visible_for_window(mtm: MainThreadMarker, win: &NSWindow) -> Rect {
    win.screen()
        .map(|s| rect_from_ns(s.visibleFrame()))
        .unwrap_or_else(|| main_screen_visible(mtm))
}

fn glass_content(
    mtm: MainThreadMarker,
    content: &NSView,
    radius: f64,
    mask_path: Option<crate::platform::macos::draw::CGPathRef>,
) -> Retained<NSView> {
    let frame = content.frame();
    let container: Retained<NSView> = if let Some(glass_cls) = AnyClass::get(c"NSGlassEffectView") {
        unsafe {
            let raw: *mut NSView = msg_send![glass_cls, alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: frame];
            let _: () = msg_send![raw, setStyle: 0isize]; // NSGlassEffectViewStyleRegular
            let _: () = msg_send![raw, setCornerRadius: radius];
            let _: () = msg_send![raw, setContentView: content];
            Retained::from_raw(raw)
                .unwrap_or_else(|| NSView::initWithFrame(NSView::alloc(mtm), frame))
        }
    } else {
        let material = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        material.setMaterial(NSVisualEffectMaterial::HUDWindow);
        material.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        material.setState(NSVisualEffectState::Active);
        material.setWantsLayer(true);
        if let Some(layer) = material.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
        content.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        material.addSubview(content);
        Retained::into_super(material)
    };

    container.setWantsLayer(true);
    if let Some(layer) = container.layer() {
        if let Some(path) = mask_path {
            let shape = CAShapeLayer::layer();
            unsafe {
                let _: () = msg_send![&shape, setPath: path];
                let _: () = msg_send![&layer, setMask: &*shape];
            }
        } else {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
    }
    container
}

// =========================================================================
// Objective-C Subclasses
// =========================================================================

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "ContextLensBallView"]
    struct LensBallView;

    impl LensBallView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
                let existing = self.trackingAreas();
                for area in existing.iter() {
                    self.removeTrackingArea(&area);
                }
                let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect;
                let area = NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                    opts,
                    Some(self.as_ref()),
                    None,
                );
                self.addTrackingArea(&area);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            with_ctrl(|c| {
                if !c.ball_menu_open && !c.suppress_ball_hover {
                    c.show_orbit();
                }
            });
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            with_ctrl(|c| {
                c.suppress_ball_hover = false;
            });
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_perform_press(&self) -> Bool {
            with_ctrl(|c| c.toggle_orbit());
            Bool::YES
        }

        #[unsafe(method(accessibilityPerformShowMenu))]
        fn accessibility_perform_show_menu(&self) -> Bool {
            let Some(win) = self.window() else {
                return Bool::NO;
            };
            let frame = rect_from_ns(win.frame());
            if present_ball_menu(Point::new(frame.mid_x(), frame.mid_y())) {
                Bool::YES
            } else {
                Bool::NO
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            present_ball_menu(event_screen_point(self, event));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let flags = event.modifierFlags();
            if flags.contains(objc2_app_kit::NSEventModifierFlags::Control) {
                with_ctrl(|c| c.control_click = true);
                present_ball_menu(event_screen_point(self, event));
                return;
            }
            let mouse_pt = event_screen_point(self, event);
            let win_origin = self
                .window()
                .map(|w| {
                    let o = w.frame().origin;
                    Point::new(o.x, o.y)
                })
                .unwrap_or(Point::ZERO);
            with_ctrl(|c| {
                c.control_click = false;
                c.mouse_start = mouse_pt;
                c.window_start = win_origin;
                c.dragged = false;
                c.ball_render.pressed_highlight = true;
                c.stop_ball_pulse();
            });
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let loc = event.locationInWindow();
            let mouse_pt = self
                .window()
                .map(|w| {
                    let p = w.convertPointToScreen(loc);
                    Point::new(p.x, p.y)
                })
                .unwrap_or_else(|| {
                    let p = NSEvent::mouseLocation();
                    Point::new(p.x, p.y)
                });
            with_ctrl(|c| {
                if c.state.is_position_locked || c.control_click {
                    return;
                }
                let dist = (mouse_pt.x - c.mouse_start.x).hypot(mouse_pt.y - c.mouse_start.y);
                if dist < 3.0 && !c.dragged {
                    return;
                }
                if !c.dragged {
                    c.begin_ball_drag();
                    if let Some(ref b) = c.ball {
                        let o = b.frame().origin;
                        c.window_start = Point::new(o.x, o.y);
                    }
                    c.dragged = true;
                }
                let screen = screen_visible_for_point(c.mtm, mouse_pt);
                let next = Point::new(
                    c.window_start.x + mouse_pt.x - c.mouse_start.x,
                    c.window_start.y + mouse_pt.y - c.mouse_start.y,
                );
                c.state.move_ball_during_drag(next, screen);
                if let Some(ref b) = c.ball {
                    b.setFrameOrigin(NSPoint::new(c.state.ball_origin.x, c.state.ball_origin.y));
                }
            });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            with_ctrl(|c| {
                if c.control_click {
                    c.control_click = false;
                    return;
                }
                c.ball_render.pressed_highlight = false;
                if c.ball_render
                    .percent
                    .is_some_and(|p| p >= c.ball_render.thresholds.warning)
                {
                    c.start_ball_pulse();
                }
                if c.dragged {
                    c.end_ball_drag();
                } else {
                    c.toggle_orbit();
                }
            });
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            let is_space = event
                .characters()
                .is_some_and(|s| s.to_string() == " ");
            if code == 36 || is_space {
                with_ctrl(|c| c.toggle_orbit());
            } else {
                unsafe {
                    let _: () = msg_send![super(self), keyDown: event];
                }
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ctx) = current_cg_context() else {
                return;
            };
            let bounds = rect_from_ns(self.bounds());
            let dark = is_dark_view(self);
            with_ctrl_ref(|c| {
                draw_ball_in_context(
                    ctx,
                    bounds,
                    c.ball_render.percent,
                    c.ball_render.used_tokens,
                    c.ball_render.window_estimated,
                    c.ball_render.thresholds,
                    c.ball_render.protected_branch,
                    c.ball_render.style,
                    dark,
                    c.ball_render.pressed_highlight,
                );
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            unsafe {
                let _: () = msg_send![super(self), viewDidChangeEffectiveAppearance];
            }
            self.setNeedsDisplay(true);
        }
    }
);

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "ContextLensOrbitView"]
    struct LensOrbitView;

    impl LensOrbitView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            let hit = with_ctrl_ref(|c| {
                LensIsland::at(Point::new(point.x, point.y), c.orbit_render.style.island())
                    .is_some()
            })
            .unwrap_or(false);
            if hit {
                (self as *const Self).cast_mut().cast()
            } else {
                std::ptr::null_mut()
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            present_ball_menu(event_screen_point(self, event));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let flags = event.modifierFlags();
            if flags.contains(objc2_app_kit::NSEventModifierFlags::Control) {
                present_ball_menu(event_screen_point(self, event));
                return;
            }
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            with_ctrl(|c| {
                if let Some(island) =
                    LensIsland::at(Point::new(local.x, local.y), c.orbit_render.style.island())
                {
                    c.show_island(island, true);
                }
            });
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(ctx) = current_cg_context() else {
                return;
            };
            let dark = is_dark_view(self);
            with_ctrl_ref(|c| {
                draw_orbit_in_context(
                    ctx,
                    c.orbit_render.selected,
                    &c.orbit_render.values,
                    c.orbit_render.style,
                    dark,
                );
            });
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            unsafe {
                let _: () = msg_send![super(self), viewDidChangeEffectiveAppearance];
            }
            self.setNeedsDisplay(true);
        }
    }
);

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "ContextLensDetailPanel"]
    struct LensDetailPanel;

    impl LensDetailPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.escape_layer());
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            if event.r#type() == objc2_app_kit::NSEventType::LeftMouseDown {
                if !self.isKeyWindow() {
                    self.makeKeyWindow();
                }
                with_ctrl(|c| {
                    c.state.pinned = true;
                    c.trace_event("detail-press");
                });
            }
            unsafe {
                let _: () = msg_send![super(self), sendEvent: event];
            }
        }
    }
);

define_class!(
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    #[name = "ContextLensDetailWebView"]
    struct LensDetailWebView;

    impl LensDetailWebView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        #[unsafe(method(needsPanelToBecomeKey))]
        fn needs_panel_to_become_key(&self) -> Bool {
            Bool::YES
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ContextLensAppDelegate"]
    struct LensAppDelegate;

    unsafe impl NSObjectProtocol for LensAppDelegate {}

    impl LensAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn app_did_finish_launching(&self, _notif: &NSNotification) {
            with_ctrl(|c| c.did_finish_launching());
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn app_will_terminate(&self, _notif: &NSNotification) {
            with_ctrl(|c| c.will_terminate());
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn app_should_reopen(&self, _app: &NSApplication, _flag: Bool) -> Bool {
            with_ctrl(|c| c.show_panel());
            Bool::YES
        }

        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> Bool {
            with_ctrl(|c| {
                c.trace_event("window-close");
                c.close_orbit(true, "window-close", false);
            });
            Bool::NO
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notif: &NSNotification) {
            with_ctrl(|c| {
                c.trace_event("resign-key");
                c.state.pinned = false;
            });
        }

        #[unsafe(method(workspaceChanged:))]
        fn workspace_changed(&self, notif: &NSNotification) {
            let app: Option<Retained<NSRunningApplication>> = notif.userInfo().and_then(|info| {
                let key = NSString::from_str("NSWorkspaceApplicationKey");
                let raw: Option<Retained<AnyObject>> = info.objectForKey(&key);
                raw.and_then(|o| o.downcast::<NSRunningApplication>().ok())
            });
            if let Some(app) = app {
                with_ctrl(|c| c.follow_running_app(&app));
            }
        }

        #[unsafe(method(accessibilityChanged:))]
        fn accessibility_changed(&self, _notif: &NSNotification) {
            with_ctrl(|c| c.accessibility_changed());
        }

        #[unsafe(method(screensChanged:))]
        fn screens_changed(&self, _notif: &NSNotification) {
            with_ctrl(|c| c.screens_changed());
        }

        #[unsafe(method(tickTimerFired:))]
        fn tick_timer_fired(&self, _timer: &NSTimer) {
            with_ctrl(|c| c.on_tick());
        }

        #[unsafe(method(showPanel:))]
        fn act_show_panel(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.show_panel());
        }

        #[unsafe(method(collapsePanel:))]
        fn act_collapse_panel(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.close_orbit(true, "collapse", false));
        }

        #[unsafe(method(toggleBall:))]
        fn act_toggle_ball(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.toggle_ball());
        }

        #[unsafe(method(togglePositionLock:))]
        fn act_toggle_position_lock(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.toggle_position_lock());
        }

        #[unsafe(method(chooseUITheme:))]
        fn act_choose_ui_theme(&self, sender: &NSMenuItem) {
            let raw: Option<String> = sender
                .representedObject()
                .and_then(|o| o.downcast::<NSString>().ok())
                .map(|s| s.to_string());
            if let Some(id) = raw
                && let Some(preset) = LensUITheme::parse(&id)
            {
                with_ctrl(|c| {
                    c.state.ui_style.theme = preset;
                    c.prefs.ui_theme = preset.as_str().to_owned();
                    let _ = c.prefs.save_to(&c.prefs_path);
                    c.apply_ui_style();
                });
            }
        }

        #[unsafe(method(chooseMenuBarMetric:))]
        fn act_choose_menu_bar_metric(&self, sender: &NSMenuItem) {
            let raw: Option<String> = sender
                .representedObject()
                .and_then(|o| o.downcast::<NSString>().ok())
                .map(|s| s.to_string());
            if let Some(metric) = raw {
                with_ctrl(|c| c.set_menu_bar_metric(&metric));
            }
        }

        #[unsafe(method(toggleGlobalHotkey:))]
        fn act_toggle_global_hotkey(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.toggle_global_hotkey());
        }

        #[unsafe(method(activateFromExternal:))]
        fn act_external_activate(&self, _note: Option<&NSNotification>) {
            with_ctrl(|c| c.activate_from_external());
        }

        #[unsafe(method(showSettings:))]
        fn act_show_settings(&self, _sender: Option<&AnyObject>) {
            with_ctrl(|c| c.show_settings());
        }

        #[unsafe(method(quitApp:))]
        fn act_quit(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            NSApplication::sharedApplication(mtm).terminate(None);
        }

        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, menu: &NSMenu) {
            with_ctrl(|c| c.sync_menu_items(menu));
        }

        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive_script_message(
            &self,
            _ucc: &WKUserContentController,
            message: &WKScriptMessage,
        ) {
            let (is_main, proto, host, port, body) = unsafe {
                let frame_info = message.frameInfo();
                let is_main = frame_info.isMainFrame();
                let sec = frame_info.securityOrigin();
                let proto = sec.protocol().to_string();
                let host = sec.host().to_string();
                let port = sec.port();
                let body = message.body();
                (is_main, proto, host, port, body)
            };
            if !is_main {
                return;
            }

            let port_ok = with_ctrl_ref(|c| {
                proto == "http" && host == "127.0.0.1" && port == c.backend_port as isize
            })
            .unwrap_or(false);
            if !port_ok {
                return;
            }

            let Ok(dict) = body.downcast::<NSDictionary<AnyObject, AnyObject>>() else {
                return;
            };
            let mut map = Map::new();
            let keys = dict.allKeys();
            for k in keys.iter() {
                let Ok(ks) = k.downcast::<NSString>() else {
                    continue;
                };
                if let Some(val) = dict.objectForKey(ks.as_ref())
                    && let Ok(vs) = val.downcast::<NSString>()
                {
                    map.insert(ks.to_string(), Value::String(vs.to_string()));
                }
            }
            with_ctrl(|c| c.handle_web_message(&map));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn web_did_finish(&self, _web: &WKWebView, _nav: Option<&WKNavigation>) {
            with_ctrl(|c| c.request_active_poll(false));
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn web_decide_policy(
            &self,
            _web: &WKWebView,
            action: &WKNavigationAction,
            handler: &Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let allow = unsafe { action.request() }
                .URL()
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .and_then(|raw| url::Url::parse(&raw).ok())
                .is_some_and(|u| {
                    with_ctrl_ref(|c| {
                        u.scheme() == "http"
                            && u.host_str() == Some("127.0.0.1")
                            && u.port() == Some(c.backend_port)
                    })
                    .unwrap_or(false)
                });
            let policy = if allow {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
            handler.call((policy,));
        }
    }
);

// =========================================================================
// AppController Implementation
// =========================================================================

impl AppController {
    fn reduce_motion(&self) -> bool {
        system_reduce_motion() || self.prefs.reduce_motion
    }

    fn trace_event(&mut self, name: &str) {
        if self.audit_path.is_none() {
            return;
        }
        let secs = self.started_at.elapsed().as_secs_f64();
        self.audit_events.push(format!("{secs:.3} {name}"));
        if self.audit_events.len() > 16 {
            self.audit_events.remove(0);
        }
    }

    fn record_ui_audit(&self) {
        let Some(ref path) = self.audit_path else {
            return;
        };
        let reading = context_reading(self.ball_render.percent, self.ball_render.used_tokens);
        let record = json!({
            "ball": self.state.visibility.ball,
            "panel": self.state.visibility.panel,
            "hidden": self.state.visibility.temporarily_hidden,
            "orbitOpen": self.state.orbit_open,
            "island": self.state.active_island.as_str(),
            "selection": self.state.selection,
            "targetPid": self.target_pid.unwrap_or(0),
            "ballReading": reading,
            "theme": self.prefs.theme,
            "uiStyle": self.state.ui_style.message(),
            "events": self.audit_events,
            "accessibilityTrusted": is_process_trusted(),
            "visibleId": self.visible_hint.id,
            "visibleTitle": self.visible_hint.title,
        });
        if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
            let _ = std::fs::write(path, bytes);
        }
    }

    fn did_finish_launching(&mut self) {
        self.make_windows();
        self.apply_theme();
        self.apply_ui_style();

        // Workspace & screen observers
        if let Some(ref delegate) = self.delegate {
            let ws_nc = NSWorkspace::sharedWorkspace().notificationCenter();
            let activate_name = NSString::from_str("NSWorkspaceDidActivateApplicationNotification");
            let a11y_name =
                NSString::from_str("NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification");
            unsafe {
                ws_nc.addObserver_selector_name_object(
                    delegate.as_ref(),
                    sel!(workspaceChanged:),
                    Some(&activate_name),
                    None,
                );
                ws_nc.addObserver_selector_name_object(
                    delegate.as_ref(),
                    sel!(accessibilityChanged:),
                    Some(&a11y_name),
                    None,
                );
            }
            let nc = NSNotificationCenter::defaultCenter();
            let screen_name =
                NSString::from_str("NSApplicationDidChangeScreenParametersNotification");
            unsafe {
                nc.addObserver_selector_name_object(
                    delegate.as_ref(),
                    sel!(screensChanged:),
                    Some(&screen_name),
                    None,
                );
            }
            register_activate_observer(delegate.as_ref(), sel!(activateFromExternal:));

            // Main-thread 20ms run-loop timer drives 60fps snap animation, 80ms hover tracking,
            // incoming poll replies, and 2s periodic refresh.
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.02,
                    delegate.as_ref(),
                    sel!(tickTimerFired:),
                    None,
                    true,
                )
            };
            self.tick_timer = Some(timer);
        }
        self.sync_global_hotkey();

        // Load initial URL into WKWebView
        if let Some(ref web) = self.web {
            let url_str = format!("{}/?view={}", self.origin, self.prefs.view);
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url_str)) {
                let req = NSURLRequest::requestWithURL(&url);
                let _ = unsafe { web.loadRequest(&req) };
            }
        }

        // Inspect current frontmost application
        if let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() {
            self.follow_running_app(&front);
        }
        self.request_active_poll(false);
    }

    fn make_windows(&mut self) {
        let mtm = self.mtm;
        let screen = main_screen_visible(mtm);
        let initial_origin = self
            .prefs
            .saved_position()
            .map(|pt| {
                let disp = screen_visible_for_point(mtm, pt);
                clamped_origin(pt, DesktopState::BALL_SIZE, disp)
            })
            .unwrap_or_else(|| Point::new(screen.max_x() - 76.0, screen.mid_y()));
        self.state.ball_origin = initial_origin;

        let panel_style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary;

        // 1. Floating Ball NSPanel (56x56)
        let ball = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            ns_rect(Rect::from_parts(initial_origin, DesktopState::BALL_SIZE)),
            panel_style,
            NSBackingStoreType::Buffered,
            false,
        );
        ball.setTitle(&NSString::from_str("Context Lens 悬浮球"));
        ball.setLevel(FLOATING_WINDOW_LEVEL);
        ball.setOpaque(false);
        ball.setBackgroundColor(Some(&NSColor::clearColor()));
        ball.setHasShadow(true);
        ball.setHidesOnDeactivate(false);
        ball.setCollectionBehavior(behavior);

        let ball_view: Retained<LensBallView> = unsafe {
            let alloc = LensBallView::alloc(mtm);
            msg_send![
                alloc,
                initWithFrame: ns_rect(Rect::new(0.0, 0.0, OrbitGeometry::BALL_SIZE, OrbitGeometry::BALL_SIZE))
            ]
        };
        ball_view.setWantsLayer(true);
        ball_view.setAccessibilityElement(true);
        unsafe {
            ball_view.setAccessibilityRole(Some(NSAccessibilityButtonRole));
        }
        ball_view.setAccessibilityLabel(Some(&NSString::from_str(
            "Context Lens 悬浮球；点击展开，拖动移动，右键打开菜单",
        )));
        let ball_container = glass_content(mtm, &ball_view, 28.0, None);
        ball.setContentView(Some(&ball_container));
        ball.layoutIfNeeded();

        // 2. Radial Orbit NSPanel (256x256)
        let orbit = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            ns_rect(Rect::new(
                0.0,
                0.0,
                OrbitGeometry::DIAMETER,
                OrbitGeometry::DIAMETER,
            )),
            panel_style,
            NSBackingStoreType::Buffered,
            false,
        );
        orbit.setTitle(&NSString::from_str("Context Lens 环形岛"));
        orbit.setLevel(FLOATING_WINDOW_LEVEL);
        orbit.setOpaque(false);
        orbit.setBackgroundColor(Some(&NSColor::clearColor()));
        orbit.setHasShadow(true);
        orbit.setHidesOnDeactivate(false);
        orbit.setCollectionBehavior(behavior);

        let orbit_view: Retained<LensOrbitView> = unsafe {
            let alloc = LensOrbitView::alloc(mtm);
            msg_send![
                alloc,
                initWithFrame: ns_rect(Rect::new(0.0, 0.0, OrbitGeometry::DIAMETER, OrbitGeometry::DIAMETER))
            ]
        };
        orbit_view.setWantsLayer(true);
        let mask_path = build_orbit_surface_mask(self.state.ui_style.island());
        let orbit_container = glass_content(mtm, &orbit_view, 28.0, Some(mask_path));
        unsafe { CGPathRelease(mask_path) };
        orbit.setContentView(Some(&orbit_container));
        orbit.layoutIfNeeded();

        // 3. Detail Panel + WKWebView
        let init_size = Size::new(
            self.state.active_island.width(),
            self.state.active_island.height(),
        );
        let detail_style = panel_style | NSWindowStyleMask::Resizable;
        let detail_panel: Retained<LensDetailPanel> = unsafe {
            let alloc = LensDetailPanel::alloc(mtm);
            msg_send![
                alloc,
                initWithContentRect: ns_rect(Rect::from_parts(Point::ZERO, init_size)),
                styleMask: detail_style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        detail_panel.setOpaque(false);
        detail_panel.setBackgroundColor(Some(&NSColor::clearColor()));
        detail_panel.setHasShadow(true);
        detail_panel.setTitle(&NSString::from_str("Context Lens"));
        detail_panel.setLevel(FLOATING_WINDOW_LEVEL);
        detail_panel.setHidesOnDeactivate(false);
        detail_panel.setCollectionBehavior(behavior);
        detail_panel.setContentMinSize(NSSize::new(280.0, 112.0));
        unsafe { detail_panel.setReleasedWhenClosed(false) };
        if let Some(ref delegate) = self.delegate {
            unsafe {
                let _: () = msg_send![&detail_panel, setDelegate: &**delegate];
            }
        }

        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        if let Some(ref delegate) = self.delegate {
            let handler_name = NSString::from_str("lens");
            unsafe {
                let ucc = config.userContentController();
                let _: () =
                    msg_send![&ucc, addScriptMessageHandler: &**delegate, name: &*handler_name];
            }
        }
        let web: Retained<LensDetailWebView> = unsafe {
            let alloc = LensDetailWebView::alloc(mtm);
            msg_send![
                alloc,
                initWithFrame: ns_rect(Rect::from_parts(Point::ZERO, init_size)),
                configuration: &*config
            ]
        };
        if let Some(ref delegate) = self.delegate {
            unsafe {
                let _: () = msg_send![&web, setNavigationDelegate: &**delegate];
            }
        }
        unsafe {
            let key = NSString::from_str("drawsBackground");
            let val = objc2_foundation::NSNumber::new_bool(false);
            let _: () = msg_send![&web, setValue: &*val, forKey: &*key];
        }
        web.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let detail_container =
            glass_content(mtm, &web, self.state.ui_style.theme.card_radius(), None);
        detail_panel.setContentView(Some(&detail_container));

        // 4. Status Bar Item + Menus
        let status = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0); // NSVariableStatusItemLength = -1.0
        if let Some(btn) = status.button(mtm) {
            let sym = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("scope"),
                Some(&NSString::from_str("Context Lens")),
            );
            if let Some(img) = sym {
                btn.setImage(Some(&img));
            }
        }
        let status_menu = self.make_menu();
        status.setMenu(Some(&status_menu));
        let ball_menu = self.make_menu();

        self.ball = Some(ball);
        self.ball_view = Some(ball_view);
        self.orbit = Some(orbit);
        self.orbit_view = Some(orbit_view);
        self.panel = Some(detail_panel);
        self.web = Some(web);
        self.status = Some(status);
        self.ball_menu = Some(ball_menu);
        self.sync_status_bar_title();
    }

    fn make_menu(&self) -> Retained<NSMenu> {
        let mtm = self.mtm;
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        if let Some(ref delegate) = self.delegate {
            unsafe {
                let _: () = msg_send![&menu, setDelegate: &**delegate];
            }
        }

        let add_item = |m: &NSMenu, title: &str, action: Sel, key: &str, symbol: Option<&str>| {
            let item = unsafe {
                m.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(key),
                )
            };
            if let Some(ref del) = self.delegate {
                unsafe { item.setTarget(Some(del.as_ref())) };
            }
            if let Some(sym_name) = symbol
                && let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym_name),
                    None,
                )
            {
                item.setImage(Some(&img));
            }
        };

        add_item(&menu, "打开面板", sel!(showPanel:), "", Some("rectangle"));
        add_item(
            &menu,
            "收起面板",
            sel!(collapsePanel:),
            "",
            Some("rectangle.compress.vertical"),
        );
        add_item(
            &menu,
            "隐藏悬浮球",
            sel!(toggleBall:),
            "",
            Some("eye.slash"),
        );
        add_item(
            &menu,
            "锁定位置",
            sel!(togglePositionLock:),
            "",
            Some("lock"),
        );

        let theme_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("界面主题"),
                None,
                &NSString::from_str(""),
            )
        };
        let themes_menu = NSMenu::new(mtm);
        themes_menu.setAutoenablesItems(false);
        if let Some(ref delegate) = self.delegate {
            unsafe {
                let _: () = msg_send![&themes_menu, setDelegate: &**delegate];
            }
        }
        for preset in LensUITheme::ALL {
            let choice = unsafe {
                themes_menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(preset.title()),
                    Some(sel!(chooseUITheme:)),
                    &NSString::from_str(""),
                )
            };
            if let Some(ref del) = self.delegate {
                unsafe { choice.setTarget(Some(del.as_ref())) };
            }
            let rep = NSString::from_str(preset.as_str());
            unsafe { choice.setRepresentedObject(Some(rep.as_ref())) };
        }
        theme_item.setSubmenu(Some(&themes_menu));
        menu.addItem(&theme_item);

        let metric_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("菜单栏读数"),
                None,
                &NSString::from_str(""),
            )
        };
        let metric_menu = NSMenu::new(mtm);
        metric_menu.setAutoenablesItems(false);
        if let Some(ref delegate) = self.delegate {
            unsafe {
                let _: () = msg_send![&metric_menu, setDelegate: &**delegate];
            }
        }
        for (id, label) in [
            ("none", "仅图标"),
            ("context", "上下文"),
            ("cost", "费用"),
            ("both", "上下文与费用"),
        ] {
            let choice = unsafe {
                metric_menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(label),
                    Some(sel!(chooseMenuBarMetric:)),
                    &NSString::from_str(""),
                )
            };
            if let Some(ref del) = self.delegate {
                unsafe { choice.setTarget(Some(del.as_ref())) };
            }
            let rep = NSString::from_str(id);
            unsafe { choice.setRepresentedObject(Some(rep.as_ref())) };
        }
        metric_item.setSubmenu(Some(&metric_menu));
        menu.addItem(&metric_item);

        add_item(
            &menu,
            "全局快捷键 (⌥⇧L)",
            sel!(toggleGlobalHotkey:),
            "",
            Some("command"),
        );

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            &menu,
            "设置…",
            sel!(showSettings:),
            ",",
            Some("slider.horizontal.3"),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(&menu, "退出 Context Lens", sel!(quitApp:), "q", None);
        menu
    }

    fn sync_menu_items(&self, menu: &NSMenu) {
        let items = menu.itemArray();
        for item in items.iter() {
            if let Some(sub) = item.submenu() {
                self.sync_menu_items(&sub);
            }
            let Some(action) = item.action() else {
                continue;
            };
            if action == sel!(toggleBall:) {
                let title = if self.state.visibility.ball {
                    "隐藏悬浮球"
                } else {
                    "恢复悬浮球"
                };
                let sym = if self.state.visibility.ball {
                    "eye.slash"
                } else {
                    "eye"
                };
                item.setTitle(&NSString::from_str(title));
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym),
                    None,
                ) {
                    item.setImage(Some(&img));
                }
            } else if action == sel!(collapsePanel:) {
                item.setEnabled(self.state.visibility.panel);
            } else if action == sel!(togglePositionLock:) {
                let title = if self.state.is_position_locked {
                    "解锁位置"
                } else {
                    "锁定位置"
                };
                let sym = if self.state.is_position_locked {
                    "lock.open"
                } else {
                    "lock"
                };
                item.setTitle(&NSString::from_str(title));
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym),
                    None,
                ) {
                    item.setImage(Some(&img));
                }
            } else if action == sel!(chooseUITheme:) {
                let is_selected = item
                    .representedObject()
                    .and_then(|o| o.downcast::<NSString>().ok())
                    .is_some_and(|s| s.to_string() == self.state.ui_style.theme.as_str());
                item.setState(if is_selected { 1 } else { 0 });
            } else if action == sel!(chooseMenuBarMetric:) {
                let is_selected = item
                    .representedObject()
                    .and_then(|o| o.downcast::<NSString>().ok())
                    .is_some_and(|s| s.to_string() == self.prefs.menu_bar_metric);
                item.setState(if is_selected { 1 } else { 0 });
            } else if action == sel!(toggleGlobalHotkey:) {
                item.setState(if self.prefs.global_hotkey_enabled {
                    1
                } else {
                    0
                });
            }
        }
    }

    fn prepare_ball_menu(&mut self, point: Point) -> Option<(Retained<NSMenu>, Point)> {
        if !self.state.visibility.ball || self.state.positioning || self.ball_menu_open {
            return None;
        }
        let menu = self.ball_menu.clone()?;
        let screen = screen_visible_for_point(self.mtm, point);
        self.ball_menu_open = true;
        self.close_orbit(true, "ball-menu", true);
        self.sync_menu_items(&menu);
        menu.update();
        let sz = menu.size();
        let right_to_left = NSApplication::sharedApplication(self.mtm)
            .userInterfaceLayoutDirection()
            == NSUserInterfaceLayoutDirection::RightToLeft;
        let anchor = menu_anchor(
            point,
            Size::new(sz.width, sz.height),
            screen.inset(8.0, 8.0),
            right_to_left,
        );
        Some((menu, anchor))
    }

    fn finish_ball_menu(&mut self) {
        let cur_mouse = NSEvent::mouseLocation();
        if let Some(ref b) = self.ball {
            self.suppress_ball_hover = !self.state.orbit_open
                && rect_from_ns(b.frame()).contains_point(Point::new(cur_mouse.x, cur_mouse.y));
        }
        self.control_click = false;
        self.ball_menu_open = false;
    }

    fn apply_theme(&mut self) {
        let appearance: Option<Retained<NSAppearance>> = match self.prefs.theme.as_str() {
            "light" => NSAppearance::appearanceNamed(&NSString::from_str("NSAppearanceNameAqua")),
            "dark" => {
                NSAppearance::appearanceNamed(&NSString::from_str("NSAppearanceNameDarkAqua"))
            }
            _ => None,
        };
        if let Some(ref b) = self.ball {
            b.setAppearance(appearance.as_deref());
        }
        if let Some(ref o) = self.orbit {
            o.setAppearance(appearance.as_deref());
        }
        if let Some(ref p) = self.panel {
            p.setAppearance(appearance.as_deref());
        }
        if let Some(ref bv) = self.ball_view {
            bv.setNeedsDisplay(true);
        }
        if let Some(ref ov) = self.orbit_view {
            ov.setNeedsDisplay(true);
        }
    }

    fn apply_ui_style(&mut self) {
        self.ball_render.style = self.state.ui_style;
        self.orbit_render.style = self.state.ui_style;
        self.stop_ball_pulse();
        if self
            .ball_render
            .percent
            .is_some_and(|p| p >= self.ball_render.thresholds.warning)
        {
            self.start_ball_pulse();
        }
        if let Some(ref bv) = self.ball_view {
            bv.setNeedsDisplay(true);
        }
        if let Some(ref ov) = self.orbit_view {
            ov.setNeedsDisplay(true);
        }
        if let Some(ref o) = self.orbit
            && let Some(cv) = o.contentView()
            && let Some(layer) = cv.layer()
        {
            let mask_path = build_orbit_surface_mask(self.state.ui_style.island());
            let shape = CAShapeLayer::layer();
            unsafe {
                let _: () = msg_send![&shape, setPath: mask_path];
                let _: () = msg_send![&layer, setMask: &*shape];
                CGPathRelease(mask_path);
            }
        }
        if let Some(ref p) = self.panel
            && let Some(cv) = p.contentView()
        {
            let radius = self.state.ui_style.theme.card_radius();
            if AnyClass::get(c"NSGlassEffectView").is_some()
                && cv.class().name().to_str() == Ok("NSGlassEffectView")
            {
                unsafe {
                    let _: () = msg_send![&cv, setCornerRadius: radius];
                }
            } else if let Some(layer) = cv.layer() {
                layer.setCornerRadius(radius);
            }
        }
        if self.state.visibility.panel && !self.state.settings_presented {
            let h = self
                .island_heights
                .get(&self.state.active_island)
                .copied()
                .unwrap_or_else(|| self.state.active_island.height());
            let w = self
                .state
                .ui_style
                .theme
                .width_for(self.state.active_island);
            self.fit_detail(h, Some(w));
        }
        if self.web_ready {
            self.dispatch_web(
                "context-lens-ui-style",
                &Value::Object(self.state.ui_style.message()),
            );
        }
        self.trace_event(&format!("ui-theme-{}", self.state.ui_style.theme.as_str()));
        self.record_ui_audit();
    }

    fn start_ball_pulse(&self) {
        if !self.state.ui_style.warning_pulse()
            || self.state.ui_style.motion() == LensMotion::Instant
            || self.reduce_motion()
        {
            return;
        }
        let Some(ref bv) = self.ball_view else {
            return;
        };
        let Some(layer) = bv.layer() else {
            return;
        };
        let key = NSString::from_str("pulse");
        if unsafe { layer.animationForKey(&key) }.is_some() {
            return;
        }
        let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
        unsafe {
            let from = objc2_foundation::NSNumber::new_f64(1.0);
            let to = objc2_foundation::NSNumber::new_f64(0.86);
            anim.setFromValue(Some(from.as_ref()));
            anim.setToValue(Some(to.as_ref()));
            anim.setDuration(0.9);
            anim.setAutoreverses(true);
            anim.setRepeatCount(f32::INFINITY);
            layer.addAnimation_forKey(&anim, Some(&key));
        }
    }

    fn stop_ball_pulse(&self) {
        if let Some(ref bv) = self.ball_view
            && let Some(layer) = bv.layer()
        {
            layer.removeAnimationForKey(&NSString::from_str("pulse"));
        }
    }

    fn apply_visibility(&self) {
        if let Some(ref b) = self.ball {
            if self.state.visibility.ball {
                b.setAlphaValue(1.0);
                b.orderFrontRegardless();
            } else if b.isVisible() {
                b.orderOut(None);
            }
        }
        if let Some(ref p) = self.panel {
            if self.state.visibility.panel {
                p.setAlphaValue(1.0);
                p.orderFrontRegardless();
            } else if p.isVisible() {
                p.orderOut(None);
            }
        }
    }

    fn show_orbit(&mut self) -> bool {
        let screen = self
            .ball
            .as_ref()
            .map(|b| screen_visible_for_window(self.mtm, b))
            .unwrap_or_else(|| main_screen_visible(self.mtm));
        if !self.state.show_orbit(screen) {
            return false;
        }
        self.left_since = None;
        if let Some(ref o) = self.orbit {
            o.setFrameOrigin(NSPoint::new(
                self.state.orbit_origin.x,
                self.state.orbit_origin.y,
            ));
            o.setAlphaValue(1.0);
            o.orderFrontRegardless();
        }
        if let Some(ref b) = self.ball {
            b.setFrameOrigin(NSPoint::new(
                self.state.ball_origin.x,
                self.state.ball_origin.y,
            ));
            b.orderFrontRegardless();
        }
        true
    }

    fn close_orbit(&mut self, restore: bool, reason: &str, _immediately: bool) {
        self.trace_event(&format!("close-{reason}"));
        self.state.close_orbit(restore);
        self.hover_island = None;
        self.orbit_render.selected = None;
        if let Some(ref ov) = self.orbit_view {
            ov.setNeedsDisplay(true);
        }
        if self.web_ready {
            self.dispatch_web("context-lens-card-transition", &json!("end"));
        }
        if let Some(ref p) = self.panel {
            p.orderOut(None);
        }
        if let Some(ref o) = self.orbit {
            o.orderOut(None);
        }
        if let Some(ref b) = self.ball {
            b.setFrameOrigin(NSPoint::new(
                self.state.ball_origin.x,
                self.state.ball_origin.y,
            ));
        }
    }

    fn toggle_orbit(&mut self) {
        self.trace_event("ball-toggle");
        if self.state.orbit_open {
            self.close_orbit(true, "ball-toggle", false);
        } else if self.show_orbit() {
            self.state.pinned = true;
        }
    }

    fn begin_ball_drag(&mut self) {
        self.state.begin_ball_drag();
        self.hover_island = None;
        self.orbit_render.selected = None;
        if let Some(ref p) = self.panel {
            p.orderOut(None);
        }
        if let Some(ref o) = self.orbit {
            o.orderOut(None);
        }
    }

    fn end_ball_drag(&mut self) {
        let screen = self
            .ball
            .as_ref()
            .map(|b| screen_visible_for_window(self.mtm, b))
            .unwrap_or_else(|| main_screen_visible(self.mtm));
        let motion_allowed = !self.reduce_motion();
        let now = self.started_at.elapsed().as_secs_f64();
        let animating = self.state.end_ball_drag(screen, motion_allowed, now);
        if let Some(ref b) = self.ball {
            b.setFrameOrigin(NSPoint::new(
                self.state.ball_origin.x,
                self.state.ball_origin.y,
            ));
        }
        if !animating && let Some(saved) = self.state.saved_position {
            self.prefs.set_position(saved);
            let _ = self.prefs.save_to(&self.prefs_path);
        }
    }

    fn fit_detail(&mut self, height: f64, width: Option<f64>) {
        if self.state.positioning {
            return;
        }
        let screen = self
            .ball
            .as_ref()
            .map(|b| screen_visible_for_window(self.mtm, b))
            .unwrap_or_else(|| main_screen_visible(self.mtm));
        let cur_w = self
            .panel
            .as_ref()
            .map(|p| p.frame().size.width)
            .unwrap_or_else(|| self.state.active_island.width());
        let orbit_frame = self
            .orbit
            .as_ref()
            .map(|o| rect_from_ns(o.frame()))
            .unwrap_or_else(|| self.state.orbit_frame());
        let frame = detail_panel_frame(
            orbit_frame,
            Size::new(width.unwrap_or(cur_w), height),
            screen,
        );
        self.state.panel_frame = frame;
        if let Some(ref p) = self.panel {
            p.setFrame_display(ns_rect(frame), true);
        }
        if self.web_ready {
            self.dispatch_web("context-lens-card-transition", &json!("end"));
        }
    }

    fn show_island(&mut self, island: LensIsland, pin: bool) {
        if !self.show_orbit() {
            return;
        }
        self.trace_event(&format!(
            "show-{}-{}",
            island.as_str(),
            if pin { "pinned" } else { "hover" }
        ));
        self.state.pinned = pin;
        self.state.active_island = island;
        self.orbit_render.selected = Some(island);
        if let Some(ref ov) = self.orbit_view {
            ov.setNeedsDisplay(true);
        }
        if !self.state.settings_presented {
            let h = self
                .island_heights
                .get(&island)
                .copied()
                .unwrap_or_else(|| island.height());
            let w = self.state.ui_style.theme.width_for(island);
            self.fit_detail(h, Some(w));
        }
        self.dispatch_web("context-lens-island", &json!(island.as_str()));
        self.state.visibility.open();
        self.apply_visibility();
        if pin && let Some(ref p) = self.panel {
            p.makeKeyAndOrderFront(None);
        }
    }

    fn show_panel(&mut self) {
        if self.state.positioning {
            return;
        }
        self.state.visibility.restore();
        self.apply_visibility();
        let active = self.state.active_island;
        self.show_island(active, true);
    }

    fn toggle_ball(&mut self) {
        if self.state.visibility.ball {
            self.close_orbit(true, "hide", false);
            self.state.visibility.hide();
        } else {
            self.state.visibility.restore();
        }
        self.apply_visibility();
    }

    fn toggle_position_lock(&mut self) {
        self.state.is_position_locked = !self.state.is_position_locked;
        self.prefs.position_locked = self.state.is_position_locked;
        let _ = self.prefs.save_to(&self.prefs_path);
    }

    fn set_menu_bar_metric(&mut self, metric: &str) {
        if !matches!(metric, "none" | "context" | "cost" | "both") {
            return;
        }
        self.prefs.menu_bar_metric = metric.to_owned();
        let _ = self.prefs.save_to(&self.prefs_path);
        self.sync_status_bar_title();
    }

    fn sync_status_bar_title(&self) {
        if let Some(ref st) = self.status
            && let Some(btn) = st.button(self.mtm)
        {
            let title = self
                .last_readings
                .menu_bar_title(&self.prefs.menu_bar_metric);
            btn.setTitle(&NSString::from_str(&title));
            let ctx = self
                .last_readings
                .islands
                .get(&LensIsland::Context)
                .map(String::as_str)
                .unwrap_or("—");
            let label = if ctx == "—" {
                format!("Context Lens · {} 未知", self.last_readings.client_label)
            } else if self.last_readings.protected_branch {
                format!(
                    "Context Lens · {} {ctx} · 受保护分支",
                    self.last_readings.client_label
                )
            } else {
                format!("Context Lens · {} {ctx}", self.last_readings.client_label)
            };
            btn.setToolTip(Some(&NSString::from_str(&label)));
        }
    }

    fn sync_global_hotkey(&mut self) {
        if self.prefs.global_hotkey_enabled {
            if self.hotkey.is_none() {
                self.hotkey = GlobalHotKey::register(|| {
                    with_ctrl(|c| c.handle_global_hotkey());
                });
            }
        } else {
            self.hotkey = None;
        }
    }

    fn toggle_global_hotkey(&mut self) {
        self.prefs.global_hotkey_enabled = !self.prefs.global_hotkey_enabled;
        let _ = self.prefs.save_to(&self.prefs_path);
        self.sync_global_hotkey();
    }

    fn handle_global_hotkey(&mut self) {
        self.trace_event("global-hotkey");
        if self.state.positioning {
            return;
        }
        if !self.state.visibility.ball {
            self.state.visibility.restore();
            self.apply_visibility();
            self.show_panel();
        } else if self.state.orbit_open || self.state.visibility.panel {
            self.close_orbit(true, "hotkey", false);
        } else {
            self.show_panel();
        }
    }

    fn activate_from_external(&mut self) {
        self.trace_event("external-activate");
        if self.state.positioning {
            return;
        }
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm).activateIgnoringOtherApps(true);
        self.state.visibility.restore();
        self.apply_visibility();
        self.show_panel();
    }

    fn show_settings(&mut self) {
        if self.state.positioning {
            return;
        }
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm).activateIgnoringOtherApps(true);
        self.pending_settings = true;
        self.show_panel();
        self.deliver_settings();
    }

    fn deliver_settings(&mut self) {
        if !self.web_ready || !self.pending_settings {
            return;
        }
        self.pending_settings = false;
        self.dispatch_web("context-lens-command", &json!("settings"));
    }

    fn escape_layer(&mut self) {
        self.trace_event("escape");
        // Let the Leptos detail page consume Escape if a dialog/drawer is open;
        // if not, it sends `action: "collapse"` back through the bridge.
        if let Some(ref web) = self.web {
            let js = NSString::from_str(
                "if(!(typeof window.contextLensEscape==='function' && window.contextLensEscape())){window.webkit?.messageHandlers?.lens?.postMessage({action:'collapse'})}",
            );
            unsafe {
                let _: () = msg_send![web, evaluateJavaScript: &*js, completionHandler: std::ptr::null::<c_void>()];
            }
        } else {
            self.close_orbit(true, "escape", false);
        }
    }

    fn dispatch_web(&self, name: &str, detail: &Value) {
        let Some(ref web) = self.web else {
            return;
        };
        let Ok(encoded) = serde_json::to_string(detail) else {
            return;
        };
        let js = format!("window.dispatchEvent(new CustomEvent('{name}',{{detail:{encoded}}}))");
        let ns_js = NSString::from_str(&js);
        unsafe {
            let _: () = msg_send![web, evaluateJavaScript: &*ns_js, completionHandler: std::ptr::null::<c_void>()];
        }
    }

    fn send_environment(&mut self) {
        if !self.web_ready {
            return;
        }
        let trusted = is_process_trusted();
        self.reported_accessibility = Some(trusted);
        self.dispatch_web(
            "context-lens-environment",
            &json!({
                "reduceMotion": self.reduce_motion(),
                "systemReduceMotion": system_reduce_motion(),
                "reduceTransparency": system_reduce_transparency(),
                "increaseContrast": system_increase_contrast(),
                "accessibilityTrusted": trusted,
                "desktopConnected": true,
                "platform": "darwin",
            }),
        );
    }

    fn accessibility_changed(&mut self) {
        self.stop_ball_pulse();
        if self
            .ball_render
            .percent
            .is_some_and(|p| p >= self.ball_render.thresholds.warning)
        {
            self.start_ball_pulse();
        }
        self.send_environment();
    }

    fn screens_changed(&mut self) {
        self.close_orbit(true, "screen-change", true);
        let screen = self
            .ball
            .as_ref()
            .map(|b| screen_visible_for_window(self.mtm, b))
            .unwrap_or_else(|| main_screen_visible(self.mtm));
        self.state.ball_origin =
            clamped_origin(self.state.ball_origin, DesktopState::BALL_SIZE, screen);
        if let Some(ref b) = self.ball {
            b.setFrameOrigin(NSPoint::new(
                self.state.ball_origin.x,
                self.state.ball_origin.y,
            ));
        }
        if let Some(ref p) = self.panel {
            let fitted = fitted_frame(rect_from_ns(p.frame()), screen);
            p.setFrame_display(ns_rect(fitted), true);
        }
    }

    fn open_accessibility_settings(&mut self) {
        let _ = prompt_accessibility_trust();
        let url_str = NSString::from_str(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        );
        let opened = NSURL::URLWithString(&url_str)
            .is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u));
        self.dispatch_web(
            "context-lens-detection",
            &json!({ "state": if opened { "permission" } else { "failed" } }),
        );
        self.send_environment();
    }

    fn scan_frontmost_session(
        &mut self,
        app: &NSRunningApplication,
        client: Option<&str>,
    ) -> FrontmostSession {
        let pid = app.processIdentifier();
        let bundle = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let launched_at = app.launchDate().map(|d| d.timeIntervalSinceReferenceDate());
        let now_secs = self.started_at.elapsed().as_secs_f64();
        let mut requested_ax = false;

        let hint = frontmost_session(
            pid,
            &bundle,
            &name,
            client,
            || {
                NSWorkspace::sharedWorkspace()
                    .frontmostApplication()
                    .map(|a| a.processIdentifier())
            },
            || {
                if client == Some("agy")
                    && NSWorkspace::sharedWorkspace()
                        .frontmostApplication()
                        .map(|a| a.processIdentifier())
                        == Some(pid)
                    && self.agy_ax_gate.should_request(pid, launched_at, now_secs)
                {
                    let err = set_manual_accessibility(pid);
                    requested_ax = err == 0;
                }
            },
        );
        if requested_ax {
            self.trace_event("agy-manual-ax-0");
        }
        hint
    }

    fn own_bundle_id() -> String {
        objc2_foundation::NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    fn follow_running_app(&mut self, app: &NSRunningApplication) {
        let bundle = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        self.trace_event(&format!("foreground-{bundle}"));
        let own = Self::own_bundle_id();
        if !own.is_empty() && bundle == own {
            return;
        }
        let pid = app.processIdentifier();
        let identity = format!("{bundle}:{pid}");
        if identity == self.state.visibility.last_external {
            return;
        }
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let (client, supported) = if let Some(tool) = agent_client(&bundle, &name) {
            (Some(tool.to_owned()), true)
        } else {
            (None, terminal_host(&bundle))
        };
        self.target_revision += 1;
        self.supported_foreground = supported;
        self.state.target_client = client.clone();
        self.target_pid = supported.then_some(pid);
        self.visible_hint = if supported {
            self.scan_frontmost_session(app, client.as_deref())
        } else {
            FrontmostSession::default()
        };
        self.state.selection.clear();
        self.state.orca_session.clear();
        self.dispatch_web(
            "context-lens-active",
            &json!({ "session": "", "reason": "正在定位当前对话" }),
        );
        self.apply_readings(&SurfaceReadings::waiting("等待对话", "自动跟随活跃对话"));
        self.close_orbit(true, "foreground", false);
        self.state.visibility.activate(&identity, supported, false);
        self.apply_visibility();
        if supported {
            self.request_active_poll(false);
        }
    }

    fn recognize_foreground(&mut self) {
        if !is_process_trusted() {
            self.open_accessibility_settings();
            return;
        }
        let own = Self::own_bundle_id();
        let current = NSWorkspace::sharedWorkspace().frontmostApplication();
        let is_own = current
            .as_ref()
            .and_then(|a| a.bundleIdentifier())
            .is_some_and(|b| !own.is_empty() && b.to_string() == own);
        let app = if is_own {
            self.target_pid
                .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        } else {
            current
        };
        let Some(app) = app else {
            self.dispatch_web("context-lens-detection", &json!({ "state": "waiting" }));
            return;
        };
        let bundle = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let client = agent_client(&bundle, &name).map(ToOwned::to_owned);
        let supported = client.is_some() || terminal_host(&bundle);
        if !supported {
            self.dispatch_web("context-lens-detection", &json!({ "state": "waiting" }));
            return;
        }
        self.supported_foreground = true;
        self.state.target_client = client.clone();
        self.target_pid = Some(app.processIdentifier());
        if !is_own {
            self.visible_hint = self.scan_frontmost_session(&app, client.as_deref());
        }
        self.target_revision += 1;
        self.detection_requested = true;
        self.trace_event("manual-foreground-scan");
        self.dispatch_web("context-lens-detection", &json!({ "state": "loading" }));
        self.request_active_poll(true);
    }

    fn apply_readings(&mut self, readings: &SurfaceReadings) {
        self.last_readings = readings.clone();
        self.ball_render.percent = readings.percent;
        self.ball_render.used_tokens = readings.used_tokens;
        self.ball_render.window_estimated = readings.window_estimated;
        self.ball_render.thresholds = readings.usage_thresholds;
        self.ball_render.protected_branch = readings.protected_branch;
        self.orbit_render.values = readings.islands.clone();
        if let Some(ref bv) = self.ball_view {
            let tip = format!("{}\n{}", readings.client_label, readings.help);
            bv.setToolTip(Some(&NSString::from_str(&tip)));
            bv.setNeedsDisplay(true);
        }
        if let Some(ref ov) = self.orbit_view {
            ov.setNeedsDisplay(true);
        }
        self.sync_status_bar_title();
        if readings
            .percent
            .is_some_and(|p| p >= readings.usage_thresholds.warning)
        {
            self.start_ball_pulse();
        } else {
            self.stop_ball_pulse();
        }
    }

    fn request_active_poll(&mut self, manual: bool) {
        if self.active_in_flight {
            return;
        }
        // Re-scan frontmost window hint if the target app is still frontmost
        let own = Self::own_bundle_id();
        if let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() {
            let bundle = app
                .bundleIdentifier()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if (own.is_empty() || bundle != own)
                && self.supported_foreground
                && self.target_pid == Some(app.processIdentifier())
            {
                let client = self.state.target_client.clone();
                let hint = self.scan_frontmost_session(&app, client.as_deref());
                if hint != self.visible_hint {
                    let id_changed = hint.id != self.visible_hint.id
                        || (hint.id.is_empty() && hint.title != self.visible_hint.title)
                        || (self.state.target_client.is_none()
                            && (hint.tty != self.visible_hint.tty
                                || hint.cwd != self.visible_hint.cwd));
                    self.visible_hint = hint;
                    self.target_revision += 1;
                    if id_changed && !self.state.selection.is_empty() {
                        self.state.selection.clear();
                        self.dispatch_web(
                            "context-lens-active",
                            &json!({ "session": "", "reason": "正在定位当前对话" }),
                        );
                        self.apply_readings(&SurfaceReadings::waiting(
                            "正在读取",
                            "自动跟随活跃对话",
                        ));
                    }
                }
            }
        }

        if self
            .state
            .should_clear_unidentified_desktop(&self.visible_hint.id, &self.visible_hint.title)
        {
            self.state.selection.clear();
            self.dispatch_web(
                "context-lens-active",
                &json!({ "session": "", "reason": "当前可见对话无法唯一对应" }),
            );
            self.apply_readings(&SurfaceReadings::waiting("等待对话", "自动跟随活跃对话"));
            if manual {
                self.dispatch_web("context-lens-detection", &json!({ "state": "waiting" }));
            }
            return;
        }

        if self.supported_foreground || self.state.visibility.ball {
            self.active_in_flight = true;
            let _ = self.poll_tx.send(PollCommand::FetchActive {
                revision: self.target_revision,
                client: self.state.target_client.clone(),
                pid: self.target_pid,
                hint: self.visible_hint.clone(),
                manual,
            });
        }
    }

    fn request_snapshot_poll(&mut self) {
        if self.snapshot_in_flight || !valid_session(&self.state.selection) {
            return;
        }
        self.snapshot_in_flight = true;
        let _ = self.poll_tx.send(PollCommand::FetchSnapshot {
            revision: self.target_revision,
            session: self.state.selection.clone(),
            view: self.prefs.view.clone(),
            orca_session: self.state.orca_session.clone(),
        });
    }

    fn on_tick(&mut self) {
        let now = Instant::now();

        // 1. Advance 60fps edge-snap animation if active
        if self.state.positioning && self.state.position_snap.is_some() {
            let screen = self
                .ball
                .as_ref()
                .map(|b| screen_visible_for_window(self.mtm, b))
                .unwrap_or_else(|| main_screen_visible(self.mtm));
            let rev = self.state.position_revision;
            let done = self.state.advance_ball_position(
                rev,
                self.started_at.elapsed().as_secs_f64(),
                screen,
            );
            if let Some(ref b) = self.ball {
                b.setFrameOrigin(NSPoint::new(
                    self.state.ball_origin.x,
                    self.state.ball_origin.y,
                ));
            }
            if done && let Some(saved) = self.state.saved_position {
                self.prefs.set_position(saved);
                let _ = self.prefs.save_to(&self.prefs_path);
            }
        }

        // 2. Track orbit hover / leave collapse
        if !self.state.positioning && !self.ball_menu_open && self.state.orbit_open {
            let mouse_ns = NSEvent::mouseLocation();
            let mouse = Point::new(mouse_ns.x, mouse_ns.y);
            let orbit_rect = self
                .orbit
                .as_ref()
                .map(|o| rect_from_ns(o.frame()))
                .unwrap_or_else(|| self.state.orbit_frame());
            let local = Point::new(mouse.x - orbit_rect.min_x(), mouse.y - orbit_rect.min_y());
            let island = LensIsland::at(local, self.state.ui_style.island());
            if island != self.hover_island {
                self.hover_island = island;
                self.hover_since = now;
            }
            if let Some(isl) = island
                && now.duration_since(self.hover_since) >= Duration::from_millis(160)
                && (!self.state.visibility.panel || self.state.active_island != isl)
            {
                self.show_island(isl, false);
            }
            let ball_rect = self
                .ball
                .as_ref()
                .map(|b| rect_from_ns(b.frame()))
                .unwrap_or_else(|| self.state.ball_frame());
            let panel_rect = self
                .panel
                .as_ref()
                .map(|p| rect_from_ns(p.frame()))
                .unwrap_or(self.state.panel_frame);
            let inside = island.is_some()
                || ball_rect.inset(-8.0, -8.0).contains_point(mouse)
                || (self.state.visibility.panel
                    && panel_rect.inset(-14.0, -14.0).contains_point(mouse));
            if inside || self.state.pinned {
                self.left_since = None;
            } else if let Some(since) = self.left_since {
                if now.duration_since(since) > Duration::from_millis(400) {
                    self.close_orbit(true, "pointer-leave", false);
                }
            } else {
                self.left_since = Some(now);
            }
        }

        // 3. Drain background poll replies
        let replies: Vec<PollReply> = self.poll_rx.try_iter().collect();
        for reply in replies {
            match reply {
                PollReply::Active {
                    revision,
                    result,
                    manual,
                } => {
                    self.active_in_flight = false;
                    if self.reported_accessibility != Some(is_process_trusted()) {
                        self.send_environment();
                    }
                    if revision != self.target_revision {
                        continue;
                    }
                    match result {
                        Ok(active) => {
                            let next = active
                                .selected
                                .filter(|s| valid_session(s))
                                .unwrap_or_default();
                            let host = active.orca_session.unwrap_or_default();
                            if next != self.state.selection || host != self.state.orca_session {
                                self.target_revision += 1;
                                self.state.selection = next;
                                self.state.orca_session = host;
                                self.apply_readings(&SurfaceReadings::waiting(
                                    "正在读取",
                                    "自动跟随活跃对话",
                                ));
                            }
                            self.dispatch_web(
                                "context-lens-active",
                                &json!({
                                    "session": self.state.selection,
                                    "reason": active.reason,
                                    "orcaSession": self.state.orca_session,
                                }),
                            );
                            if valid_session(&self.state.selection) {
                                self.request_snapshot_poll();
                            } else {
                                self.apply_readings(&SurfaceReadings::waiting(
                                    "等待对话",
                                    "自动跟随活跃对话",
                                ));
                            }
                            if manual || self.detection_requested {
                                self.detection_requested = false;
                                let st = if valid_session(&self.state.selection) {
                                    "recognized"
                                } else {
                                    "waiting"
                                };
                                self.dispatch_web(
                                    "context-lens-detection",
                                    &json!({ "state": st }),
                                );
                            }
                        }
                        Err(_) => {
                            if manual || self.detection_requested {
                                self.detection_requested = false;
                                self.dispatch_web(
                                    "context-lens-detection",
                                    &json!({ "state": "failed" }),
                                );
                            }
                        }
                    }
                    self.record_ui_audit();
                }
                PollReply::Snapshot {
                    revision,
                    session,
                    view,
                    result,
                } => {
                    self.snapshot_in_flight = false;
                    if revision != self.target_revision
                        || session != self.state.selection
                        || view != self.prefs.view
                    {
                        continue;
                    }
                    if let Ok(snap) = result {
                        let key = format!("{}:{}", snap.session.client, snap.session.id);
                        if key == session {
                            let readings = SurfaceReadings::from_snapshot(&snap, &view);
                            self.apply_readings(&readings);
                            self.record_ui_audit();
                        }
                    }
                }
            }
        }

        // 4. Event-driven refresh from embedded server watcher + periodic fallback poll
        let mut triggered_by_event = false;
        if let Some(ref seq_atom) = self.backend_change_seq {
            let cur_seq = seq_atom.load(Ordering::Relaxed);
            if cur_seq != self.last_seen_seq
                && now.duration_since(self.last_seq_refresh_at) >= Duration::from_millis(250)
            {
                self.last_seen_seq = cur_seq;
                self.last_seq_refresh_at = now;
                self.last_poll_at = now;
                triggered_by_event = true;
                self.request_active_poll(false);
                if valid_session(&self.state.selection) {
                    self.request_snapshot_poll();
                }
            }
        }
        let fallback_interval = if self.backend_change_seq.is_some() {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(2)
        };
        if !triggered_by_event && now.duration_since(self.last_poll_at) >= fallback_interval {
            self.last_poll_at = now;
            self.request_active_poll(false);
        }
    }

    fn handle_web_message(&mut self, body: &Map<String, Value>) {
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("state");
        match action {
            "motion-preference" => {
                if let Some(val) = body.get("reduceMotion").and_then(Value::as_str)
                    && matches!(val, "true" | "false")
                {
                    self.prefs.reduce_motion = val == "true";
                    let _ = self.prefs.save_to(&self.prefs_path);
                    self.accessibility_changed();
                }
            }
            "ui-style" => {
                if self.state.ui_style.apply(body) {
                    self.prefs.ui_theme = self.state.ui_style.theme.as_str().to_owned();
                    let _ = self.prefs.save_to(&self.prefs_path);
                    self.apply_ui_style();
                }
            }
            "collapse" => {
                self.trace_event("web-collapse");
                self.close_orbit(true, "web-collapse", false);
            }
            "hide" => {
                self.close_orbit(true, "web-hide", false);
                self.state.visibility.hide();
                self.apply_visibility();
            }
            "refresh" => {
                self.request_active_poll(false);
            }
            "island" => {
                if !self.state.settings_presented
                    && let Some(isl) = body
                        .get("island")
                        .and_then(Value::as_str)
                        .and_then(LensIsland::parse)
                {
                    self.show_island(isl, true);
                }
            }
            "accessibility" => self.open_accessibility_settings(),
            "recognize" => self.recognize_foreground(),
            "settings-open" => {
                if !self.state.positioning && !self.state.settings_presented {
                    self.state.pinned = true;
                    self.state.settings_presented = true;
                    let w = self.state.ui_style.theme.settings_width();
                    self.fit_detail(SETTINGS_HEIGHT, Some(w));
                }
            }
            "settings-close" => {
                self.state.settings_presented = false;
                let h = self
                    .island_heights
                    .get(&self.state.active_island)
                    .copied()
                    .unwrap_or_else(|| self.state.active_island.height());
                let w = self
                    .state
                    .ui_style
                    .theme
                    .width_for(self.state.active_island);
                self.fit_detail(h, Some(w));
            }
            "layout" => {
                if self.state.settings_presented || self.state.detail_sizing {
                    return;
                }
                let Some(isl) = body
                    .get("island")
                    .and_then(Value::as_str)
                    .and_then(LensIsland::parse)
                else {
                    return;
                };
                if isl != self.state.active_island {
                    return;
                }
                let web_w = self
                    .web
                    .as_ref()
                    .map(|w| w.frame().size.width)
                    .unwrap_or(0.0);
                let Some(rep_w) = body
                    .get("width")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && (v - web_w).abs() < 1.0)
                else {
                    return;
                };
                let _ = rep_w;
                let Some(h) = body
                    .get("height")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0 && *v <= 10_000.0)
                else {
                    return;
                };
                self.island_heights.insert(isl, h);
                if self.state.visibility.panel {
                    self.fit_detail(h, None);
                }
            }
            "open-github" => {
                if let Some(raw) = body.get("url").and_then(Value::as_str)
                    && can_open_github(raw)
                    && let Some(u) = NSURL::URLWithString(&NSString::from_str(raw))
                {
                    NSWorkspace::sharedWorkspace().openURL(&u);
                }
            }
            "ready" | "state" => {
                if let Some(mode) = body
                    .get("view")
                    .and_then(Value::as_str)
                    .filter(|m| matches!(*m, "budget" | "model"))
                {
                    self.prefs.view = mode.to_owned();
                }
                if let Some(theme) = body
                    .get("theme")
                    .and_then(Value::as_str)
                    .filter(|t| matches!(*t, "auto" | "light" | "dark"))
                {
                    self.prefs.theme = theme.to_owned();
                }
                let _ = self.prefs.save_to(&self.prefs_path);
                self.apply_theme();
                if action == "ready" {
                    self.web_ready = true;
                    self.send_environment();
                    self.apply_ui_style();
                    self.deliver_settings();
                    self.dispatch_web(
                        "context-lens-active",
                        &json!({
                            "session": self.state.selection,
                            "reason": "自动跟随活跃对话",
                            "orcaSession": self.state.orca_session,
                        }),
                    );
                    self.dispatch_web(
                        "context-lens-island",
                        &json!(self.state.active_island.as_str()),
                    );
                }
                self.request_active_poll(false);
            }
            _ => {}
        }
    }

    fn will_terminate(&mut self) {
        self.hotkey = None;
        if let Some(ref delegate) = self.delegate {
            unregister_activate_observer(delegate.as_ref());
        }
        if let Some(ref t) = self.tick_timer {
            t.invalidate();
        }
        let _ = self.poll_tx.send(PollCommand::Shutdown);
    }
}

fn spawn_poll_worker(
    backend: Arc<DesktopBackend>,
    cmd_rx: mpsc::Receiver<PollCommand>,
    reply_tx: mpsc::Sender<PollReply>,
) {
    std::thread::spawn(move || {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                PollCommand::Shutdown => break,
                PollCommand::FetchActive {
                    revision,
                    client,
                    pid,
                    hint,
                    manual,
                } => {
                    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                    if let Some(ref c) = client {
                        serializer.append_pair("client", c);
                    }
                    if let Some(p) = pid {
                        serializer.append_pair("pid", &p.to_string());
                    }
                    for (k, v) in hint.query_pairs() {
                        serializer.append_pair(k, v);
                    }
                    let path = format!("/api/active?{}", serializer.finish());
                    let res = backend
                        .fetch_json(&path, Duration::from_secs(4))
                        .and_then(|v| Ok(serde_json::from_value::<ActiveResult>(v)?))
                        .map_err(|e| e.to_string());
                    let _ = reply_tx.send(PollReply::Active {
                        revision,
                        result: res,
                        manual,
                    });
                }
                PollCommand::FetchSnapshot {
                    revision,
                    session,
                    view,
                    orca_session,
                } => {
                    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                    serializer.append_pair("session", &session);
                    serializer.append_pair("view", &view);
                    serializer.append_pair("git", "0");
                    if !orca_session.is_empty() {
                        serializer.append_pair("orcaSession", &orca_session);
                    }
                    let path = format!("/api/snapshot?{}", serializer.finish());
                    let res = backend
                        .fetch_json(&path, Duration::from_secs(60))
                        .and_then(|v| Ok(Box::new(serde_json::from_value::<HudSnapshot>(v)?)))
                        .map_err(|e| e.to_string());
                    let _ = reply_tx.send(PollReply::Snapshot {
                        revision,
                        session,
                        view,
                        result: res,
                    });
                }
            }
        }
    });
}

pub fn run_macos_app(launch: LaunchConfig, args: &[String]) -> Result<()> {
    let Some(mtm) = MainThreadMarker::new() else {
        bail!("ContextLens desktop must run on the main thread");
    };

    let audit_path = args
        .iter()
        .position(|a| a == "--ui-audit")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    let lock_home = launch
        .home
        .clone()
        .unwrap_or_else(lens_core::settings::lens_home);
    let lock_path = lock_home.join("desktop.lock");
    let Some(_instance_lock) = SingleInstanceLock::try_acquire(&lock_path)? else {
        post_activate_notification();
        return Ok(());
    };

    let backend = Arc::new(DesktopBackend::start(
        launch.port,
        launch.home.clone(),
        None,
    )?);
    let backend_change_seq = backend.change_seq();
    let initial_seq = backend_change_seq
        .as_ref()
        .map(|a| a.load(Ordering::Relaxed))
        .unwrap_or(0);
    let (poll_tx, poll_cmd_rx) = mpsc::channel();
    let (poll_reply_tx, poll_rx) = mpsc::channel();
    spawn_poll_worker(Arc::clone(&backend), poll_cmd_rx, poll_reply_tx);

    let prefs_path = launch
        .home
        .as_ref()
        .map(|h| h.join("desktop.json"))
        .unwrap_or_else(DesktopPrefs::default_path);
    let prefs = DesktopPrefs::load_from(&prefs_path);
    let state = DesktopState {
        ui_style: LensUIStyle::new(prefs.ui_theme_enum()),
        is_position_locked: prefs.position_locked,
        ..DesktopState::default()
    };

    let delegate: Retained<LensAppDelegate> =
        unsafe { msg_send![LensAppDelegate::alloc(mtm), init] };

    let mut default_values = std::collections::BTreeMap::new();
    for island in LensIsland::ALL {
        default_values.insert(island, "—".to_owned());
    }

    let ctrl = AppController {
        mtm,
        prefs_path,
        prefs,
        ball_render: BallRenderData {
            percent: None,
            used_tokens: None,
            window_estimated: false,
            thresholds: UsageThresholds::default_bands(),
            protected_branch: false,
            style: state.ui_style,
            pressed_highlight: false,
        },
        orbit_render: OrbitRenderData {
            selected: None,
            values: default_values,
            style: state.ui_style,
        },
        last_readings: SurfaceReadings::default(),
        backend_change_seq,
        last_seen_seq: initial_seq,
        last_seq_refresh_at: Instant::now(),
        hotkey: None,
        state,
        backend_port: backend.port,
        origin: backend.origin.clone(),
        poll_tx,
        poll_rx,
        ball: None,
        ball_view: None,
        orbit: None,
        orbit_view: None,
        panel: None,
        web: None,
        status: None,
        ball_menu: None,
        delegate: Some(delegate.clone()),
        tick_timer: None,
        island_heights: HashMap::new(),
        hover_island: None,
        hover_since: Instant::now(),
        left_since: None,
        last_poll_at: Instant::now(),
        mouse_start: Point::ZERO,
        window_start: Point::ZERO,
        dragged: false,
        control_click: false,
        ball_menu_open: false,
        suppress_ball_hover: false,
        target_pid: None,
        visible_hint: FrontmostSession::default(),
        agy_ax_gate: AntigravityAXGate::default(),
        supported_foreground: false,
        target_revision: 0,
        active_in_flight: false,
        snapshot_in_flight: false,
        detection_requested: false,
        reported_accessibility: None,
        pending_settings: false,
        web_ready: false,
        started_at: Instant::now(),
        audit_path,
        audit_events: Vec::new(),
    };

    CTRL.with(|cell| {
        *cell.borrow_mut() = Some(ctrl);
    });

    // Silence unused imports warnings for CATransaction / CALayer
    let _ = (CATransaction::disableActions, CALayer::class);

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    unsafe {
        let _: () = msg_send![&app, setDelegate: &*delegate];
    }
    app.run();

    // Cleanup on clean exit
    CTRL.with(|cell| {
        *cell.borrow_mut() = None;
    });
    if let Ok(owned) = Arc::try_unwrap(backend) {
        owned.shutdown();
    }
    Ok(())
}

pub fn self_test_macos_menu() -> Result<()> {
    let check_sel = |cls: &AnyClass, selector: Sel, label: &str| -> Result<()> {
        let responds: bool = unsafe { msg_send![cls, instancesRespondToSelector: selector] };
        if !responds {
            bail!("Objective-C selector check failed: {label}");
        }
        Ok(())
    };

    let ball_cls = LensBallView::class();
    check_sel(
        ball_cls,
        sel!(rightMouseDown:),
        "LensBallView.rightMouseDown:",
    )?;
    check_sel(ball_cls, sel!(mouseDown:), "LensBallView.mouseDown:")?;
    check_sel(
        ball_cls,
        sel!(accessibilityPerformPress),
        "LensBallView.accessibilityPerformPress",
    )?;
    check_sel(
        ball_cls,
        sel!(accessibilityPerformShowMenu),
        "LensBallView.accessibilityPerformShowMenu",
    )?;

    let orbit_cls = LensOrbitView::class();
    check_sel(
        orbit_cls,
        sel!(rightMouseDown:),
        "LensOrbitView.rightMouseDown:",
    )?;
    check_sel(orbit_cls, sel!(mouseDown:), "LensOrbitView.mouseDown:")?;

    let del_cls = LensAppDelegate::class();
    for (selector, name) in [
        (sel!(menuWillOpen:), "LensAppDelegate.menuWillOpen:"),
        (sel!(showPanel:), "LensAppDelegate.showPanel:"),
        (sel!(collapsePanel:), "LensAppDelegate.collapsePanel:"),
        (sel!(toggleBall:), "LensAppDelegate.toggleBall:"),
        (
            sel!(togglePositionLock:),
            "LensAppDelegate.togglePositionLock:",
        ),
        (sel!(chooseUITheme:), "LensAppDelegate.chooseUITheme:"),
        (
            sel!(chooseMenuBarMetric:),
            "LensAppDelegate.chooseMenuBarMetric:",
        ),
        (
            sel!(toggleGlobalHotkey:),
            "LensAppDelegate.toggleGlobalHotkey:",
        ),
        (
            sel!(activateFromExternal:),
            "LensAppDelegate.activateFromExternal:",
        ),
        (sel!(showSettings:), "LensAppDelegate.showSettings:"),
        (sel!(quitApp:), "LensAppDelegate.quitApp:"),
    ] {
        check_sel(del_cls, selector, name)?;
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return Ok(());
    };

    let prefs_path = std::env::temp_dir().join(format!(
        "context-lens-menu-selftest-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&prefs_path);

    struct TestCtrlCleanup(PathBuf);
    impl Drop for TestCtrlCleanup {
        fn drop(&mut self) {
            CTRL.with(|cell| {
                *cell.borrow_mut() = None;
            });
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = TestCtrlCleanup(prefs_path.clone());

    let (poll_tx, _poll_cmd_rx) = mpsc::channel();
    let (_poll_reply_tx, poll_rx) = mpsc::channel();
    let delegate: Retained<LensAppDelegate> =
        unsafe { msg_send![LensAppDelegate::alloc(mtm), init] };

    let mut state = DesktopState::default();
    state.visibility.restore();

    let mut default_values = std::collections::BTreeMap::new();
    for island in LensIsland::ALL {
        default_values.insert(island, "—".to_owned());
    }

    let mut ctrl = AppController {
        mtm,
        prefs_path,
        prefs: DesktopPrefs::default(),
        ball_render: BallRenderData {
            percent: None,
            used_tokens: None,
            window_estimated: false,
            thresholds: UsageThresholds::default_bands(),
            protected_branch: false,
            style: state.ui_style,
            pressed_highlight: false,
        },
        orbit_render: OrbitRenderData {
            selected: None,
            values: default_values,
            style: state.ui_style,
        },
        last_readings: SurfaceReadings::default(),
        backend_change_seq: None,
        last_seen_seq: 0,
        last_seq_refresh_at: Instant::now(),
        hotkey: None,
        state,
        backend_port: 0,
        origin: String::new(),
        poll_tx,
        poll_rx,
        ball: None,
        ball_view: None,
        orbit: None,
        orbit_view: None,
        panel: None,
        web: None,
        status: None,
        ball_menu: None,
        delegate: Some(delegate.clone()),
        tick_timer: None,
        island_heights: HashMap::new(),
        hover_island: None,
        hover_since: Instant::now(),
        left_since: None,
        last_poll_at: Instant::now(),
        mouse_start: Point::ZERO,
        window_start: Point::ZERO,
        dragged: false,
        control_click: true,
        ball_menu_open: false,
        suppress_ball_hover: false,
        target_pid: None,
        visible_hint: FrontmostSession::default(),
        agy_ax_gate: AntigravityAXGate::default(),
        supported_foreground: false,
        target_revision: 0,
        active_in_flight: false,
        snapshot_in_flight: false,
        detection_requested: false,
        reported_accessibility: None,
        pending_settings: false,
        web_ready: false,
        started_at: Instant::now(),
        audit_path: None,
        audit_events: Vec::new(),
    };
    let ball_menu = ctrl.make_menu();
    ctrl.ball_menu = Some(ball_menu);

    CTRL.with(|cell| {
        *cell.borrow_mut() = Some(ctrl);
    });

    let Some((menu, anchor)) =
        with_ctrl(|c| c.prepare_ball_menu(Point::new(1516.0, 319.0))).flatten()
    else {
        bail!("prepare_ball_menu returned None");
    };
    if !anchor.x.is_finite() || !anchor.y.is_finite() {
        bail!("prepare_ball_menu produced non-finite anchor");
    }

    {
        let _guard = BallMenuGuard;
        if with_ctrl_ref(|c| c.ball_menu_open) != Some(true) {
            bail!("CTRL must be borrowable with ball_menu_open=true during menu tracking");
        }

        // Simulate AppKit menuWillOpen: for both root menu and submenu while tracking.
        unsafe {
            let _: () = msg_send![&delegate, menuWillOpen: &*menu];
        }
        let items = menu.itemArray();
        if items.count() != 11 {
            bail!("expected 11 top-level menu items, got {}", items.count());
        }
        let themes_menu = items
            .objectAtIndex(4)
            .submenu()
            .ok_or_else(|| anyhow::anyhow!("theme submenu missing"))?;
        let metric_menu = items
            .objectAtIndex(5)
            .submenu()
            .ok_or_else(|| anyhow::anyhow!("menu bar metric submenu missing"))?;
        unsafe {
            let _: () = msg_send![&delegate, menuWillOpen: &*themes_menu];
            let _: () = msg_send![&delegate, menuWillOpen: &*metric_menu];
        }
        let theme_items = themes_menu.itemArray();
        if theme_items.count() != LensUITheme::ALL.len() {
            bail!(
                "expected {} theme submenu items, got {}",
                LensUITheme::ALL.len(),
                theme_items.count()
            );
        }
        if theme_items.objectAtIndex(0).state() != 1 {
            bail!("active theme item must be checked after menuWillOpen:");
        }
        if metric_menu.itemArray().count() != 4 {
            bail!("expected 4 menu bar metric items");
        }
        if metric_menu.itemArray().objectAtIndex(1).state() != 1 {
            bail!("default context menu bar metric item must be checked");
        }
        if items.objectAtIndex(6).state() != 1 {
            bail!("default global hotkey item must be checked");
        }

        // Dispatch real Objective-C menu item actions while menu is open.
        menu.performActionForItemAtIndex(3); // togglePositionLock:
        if with_ctrl_ref(|c| c.state.is_position_locked) != Some(true) {
            bail!("togglePositionLock: failed to re-enter CTRL during menu tracking");
        }

        themes_menu.performActionForItemAtIndex(1); // chooseUITheme:
        let expected_theme = LensUITheme::ALL[1];
        if with_ctrl_ref(|c| c.state.ui_style.theme) != Some(expected_theme) {
            bail!("chooseUITheme: failed to switch theme during menu tracking");
        }

        metric_menu.performActionForItemAtIndex(3); // chooseMenuBarMetric: both
        if with_ctrl_ref(|c| c.prefs.menu_bar_metric.clone()).as_deref() != Some("both") {
            bail!("chooseMenuBarMetric: failed to switch metric during menu tracking");
        }

        menu.performActionForItemAtIndex(6); // toggleGlobalHotkey:
        if with_ctrl_ref(|c| c.prefs.global_hotkey_enabled) != Some(false) {
            bail!("toggleGlobalHotkey: failed to disable hotkey during menu tracking");
        }

        menu.performActionForItemAtIndex(0); // showPanel:
        if with_ctrl_ref(|c| c.state.visibility.panel && c.state.orbit_open) != Some(true) {
            bail!("showPanel: failed to open panel during menu tracking");
        }

        unsafe {
            let _: () = msg_send![&delegate, menuWillOpen: &*menu];
        }
        if !items.objectAtIndex(1).isEnabled() {
            bail!("collapsePanel: item must be enabled while panel is visible");
        }
        if items.objectAtIndex(3).title().to_string() != "解锁位置" {
            bail!("togglePositionLock: title did not sync to 解锁位置");
        }

        menu.performActionForItemAtIndex(1); // collapsePanel:
        if with_ctrl_ref(|c| c.state.visibility.panel) != Some(false) {
            bail!("collapsePanel: failed to collapse panel during menu tracking");
        }

        menu.performActionForItemAtIndex(2); // toggleBall:
        if with_ctrl_ref(|c| c.state.visibility.ball) != Some(false) {
            bail!("toggleBall: failed to hide ball during menu tracking");
        }
    }

    if with_ctrl_ref(|c| !c.ball_menu_open && !c.control_click) != Some(true) {
        bail!("BallMenuGuard failed to reset ball_menu_open and control_click");
    }
    Ok(())
}
