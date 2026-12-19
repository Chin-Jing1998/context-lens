use crate::geometry::{Point, Rect, island_text_origins};
use crate::model::{
    LensChineseFont, LensIsland, LensMaterial, LensTypography, LensUIStyle, LensUITheme,
    OrbitGeometry, Rgba, ball_reading_text,
};
use crate::platform::macos::ax::{CFArrayRef, CFIndex, CFTypeRef, cf_string_to_rust};
use anyhow::{Result, bail};
use lens_types::UsageThresholds;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSColor, NSFont, NSFontDescriptorSymbolicTraits, NSMutableParagraphStyle, NSTextAlignment,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSNumber, NSString};
use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::LazyLock;

pub type CGContextRef = *mut c_void;
pub type CGColorSpaceRef = *mut c_void;
pub type CGGradientRef = *mut c_void;
pub type CGPathRef = *const c_void;
pub type CGMutablePathRef = *mut c_void;
pub type CTLineRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CGAffineTransform {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

const IDENTITY_TRANSFORM: CGAffineTransform = CGAffineTransform {
    a: 1.0,
    b: 0.0,
    c: 0.0,
    d: 1.0,
    tx: 0.0,
    ty: 0.0,
};

const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_CG_LINE_CAP_ROUND: i32 = 1;
const K_CG_LINE_JOIN_ROUND: i32 = 1;
const K_CT_LINE_BOUNDS_USE_GLYPH_PATH_BOUNDS: usize = 1 << 3;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextRelease(c: CGContextRef);
    fn CGContextSaveGState(c: CGContextRef);
    fn CGContextRestoreGState(c: CGContextRef);
    fn CGContextSetRGBFillColor(c: CGContextRef, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetRGBStrokeColor(c: CGContextRef, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetLineWidth(c: CGContextRef, width: f64);
    fn CGContextSetLineCap(c: CGContextRef, cap: i32);
    fn CGContextFillEllipseInRect(c: CGContextRef, rect: CGRect);
    fn CGContextStrokeEllipseInRect(c: CGContextRef, rect: CGRect);
    fn CGContextAddEllipseInRect(c: CGContextRef, rect: CGRect);
    fn CGContextClip(c: CGContextRef);
    fn CGContextBeginPath(c: CGContextRef);
    fn CGContextMoveToPoint(c: CGContextRef, x: f64, y: f64);
    fn CGContextAddLineToPoint(c: CGContextRef, x: f64, y: f64);
    fn CGContextAddArc(
        c: CGContextRef,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        clockwise: i32,
    );
    fn CGContextAddPath(c: CGContextRef, path: CGPathRef);
    fn CGContextFillPath(c: CGContextRef);
    fn CGContextStrokePath(c: CGContextRef);
    fn CGContextSetTextMatrix(c: CGContextRef, t: CGAffineTransform);
    fn CGContextSetTextPosition(c: CGContextRef, x: f64, y: f64);
    fn CGGradientCreateWithColorComponents(
        space: CGColorSpaceRef,
        components: *const f64,
        locations: *const f64,
        count: usize,
    ) -> CGGradientRef;
    fn CGGradientRelease(gradient: CGGradientRef);
    fn CGContextDrawLinearGradient(
        c: CGContextRef,
        gradient: CGGradientRef,
        start_point: CGPoint,
        end_point: CGPoint,
        options: u32,
    );
    pub fn CGPathCreateMutable() -> CGMutablePathRef;
    pub fn CGPathRelease(path: CGPathRef);
    fn CGPathMoveToPoint(path: CGMutablePathRef, m: *const CGAffineTransform, x: f64, y: f64);
    fn CGPathAddLineToPoint(path: CGMutablePathRef, m: *const CGAffineTransform, x: f64, y: f64);
    fn CGPathAddArc(
        path: CGMutablePathRef,
        m: *const CGAffineTransform,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        clockwise: bool,
    );
    fn CGPathAddQuadCurveToPoint(
        path: CGMutablePathRef,
        m: *const CGAffineTransform,
        cpx: f64,
        cpy: f64,
        x: f64,
        y: f64,
    );
    fn CGPathAddRoundedRect(
        path: CGMutablePathRef,
        m: *const CGAffineTransform,
        rect: CGRect,
        corner_width: f64,
        corner_height: f64,
    );
    fn CGPathAddPath(path1: CGMutablePathRef, m: *const CGAffineTransform, path2: CGPathRef);
    fn CGPathCloseSubpath(path: CGMutablePathRef);
    fn CGPathCreateWithEllipseInRect(
        rect: CGRect,
        transform: *const CGAffineTransform,
    ) -> CGPathRef;
    fn CGPathCreateCopyByStrokingPath(
        path: CGPathRef,
        transform: *const CGAffineTransform,
        line_width: f64,
        line_cap: i32,
        line_join: i32,
        miter_limit: f64,
    ) -> CGPathRef;
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontManagerCopyAvailablePostScriptNames() -> CFArrayRef;
    fn CTLineCreateWithAttributedString(attr_string: *const c_void) -> CTLineRef;
    fn CTLineGetBoundsWithOptions(line: CTLineRef, options: usize) -> CGRect;
    fn CTLineDraw(line: CTLineRef, context: CGContextRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
}

static AVAILABLE_PS_FONTS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    unsafe {
        let arr = CTFontManagerCopyAvailablePostScriptNames();
        if !arr.is_null() {
            let count = CFArrayGetCount(arr);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(arr, i);
                if let Some(name) = cf_string_to_rust(item) {
                    set.insert(name);
                }
            }
            CFRelease(arr);
        }
    }
    set
});

pub fn chinese_ns_font(font: LensChineseFont, size: f64, bold: bool) -> Retained<NSFont> {
    let base = font
        .postscript_names()
        .iter()
        .filter(|name| AVAILABLE_PS_FONTS.contains(**name))
        .find_map(|name| {
            let ns_name = NSString::from_str(name);
            NSFont::fontWithName_size(&ns_name, size)
        })
        .unwrap_or_else(|| NSFont::systemFontOfSize(size));
    if !bold {
        return base;
    }
    let desc = base.fontDescriptor();
    let traits = desc.symbolicTraits() | NSFontDescriptorSymbolicTraits::TraitBold;
    let bold_desc: Option<Retained<objc2_app_kit::NSFontDescriptor>> =
        unsafe { msg_send![&desc, fontDescriptorWithSymbolicTraits: traits] };
    bold_desc
        .and_then(|d| NSFont::fontWithDescriptor_size(&d, size))
        .unwrap_or(base)
}

pub fn number_ns_font(typo: LensTypography, size: f64) -> Retained<NSFont> {
    let ps = NSString::from_str(typo.number_font_name());
    if let Some(f) = NSFont::fontWithName_size(&ps, size) {
        return f;
    }
    let fallback = NSString::from_str("Times New Roman");
    NSFont::fontWithName_size(&fallback, size).unwrap_or_else(|| NSFont::systemFontOfSize(size))
}

pub fn ns_color(c: Rgba) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.r, c.g, c.b, c.a)
}

fn make_attributed_reading(
    text: &str,
    font: &NSFont,
    color: &NSColor,
    italic: bool,
    bold_stroke: bool,
) -> Retained<NSAttributedString> {
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(NSTextAlignment::Center);

    let k_font = NSString::from_str("NSFont");
    let k_color = NSString::from_str("NSColor");
    let k_para = NSString::from_str("NSParagraphStyle");
    let k_oblique = NSString::from_str("NSObliqueness");
    let k_stroke = NSString::from_str("NSStrokeWidth");

    let mut keys: Vec<&NSString> = vec![&k_font, &k_color, &k_para];
    let v_font: &AnyObject = font.as_ref();
    let v_color: &AnyObject = color.as_ref();
    let v_para: &AnyObject = para.as_ref();
    let mut vals: Vec<&AnyObject> = vec![v_font, v_color, v_para];

    let oblique_num = NSNumber::new_f64(if italic { 0.16 } else { 0.0 });
    let stroke_num = NSNumber::new_f64(if bold_stroke { -1.0 } else { 0.0 });
    if italic {
        keys.push(&k_oblique);
        vals.push(oblique_num.as_ref());
    }
    if bold_stroke {
        keys.push(&k_stroke);
        vals.push(stroke_num.as_ref());
    }

    let dict: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(&keys, &vals);
    let ns_text = NSString::from_str(text);
    unsafe {
        let alloc = NSAttributedString::alloc();
        let ret: Option<Retained<NSAttributedString>> =
            msg_send![alloc, initWithString: &*ns_text, attributes: &*dict];
        ret.unwrap_or_default()
    }
}

pub fn ct_glyph_bounds(attr_str: &NSAttributedString) -> Rect {
    unsafe {
        let line = CTLineCreateWithAttributedString((attr_str as *const NSAttributedString).cast());
        if line.is_null() {
            return Rect::default();
        }
        let b = CTLineGetBoundsWithOptions(line, K_CT_LINE_BOUNDS_USE_GLYPH_PATH_BOUNDS);
        CFRelease(line);
        Rect::new(b.origin.x, b.origin.y, b.size.width, b.size.height)
    }
}

fn draw_ct_line(ctx: CGContextRef, attr_str: &NSAttributedString, pos: Point) {
    unsafe {
        let line = CTLineCreateWithAttributedString((attr_str as *const NSAttributedString).cast());
        if line.is_null() {
            return;
        }
        CGContextSaveGState(ctx);
        CGContextSetTextMatrix(ctx, IDENTITY_TRANSFORM);
        CGContextSetTextPosition(ctx, pos.x, pos.y);
        CTLineDraw(line, ctx);
        CGContextRestoreGState(ctx);
        CFRelease(line);
    }
}

pub fn build_island_cgpath(island: LensIsland, center: Point, material: LensMaterial) -> CGPathRef {
    unsafe {
        let path = CGPathCreateMutable();
        if material == LensMaterial::Spectrum {
            let pt = island.label_point();
            let rect = CGRect {
                origin: CGPoint {
                    x: pt.x - 34.0,
                    y: pt.y - 23.0,
                },
                size: CGSize {
                    width: 68.0,
                    height: 46.0,
                },
            };
            CGPathAddRoundedRect(path, ptr::null(), rect, 13.0, 13.0);
            return path.cast();
        }
        let gap = if material == LensMaterial::Porcelain {
            5.0
        } else {
            2.5
        };
        let start = (island.start_deg() - gap).to_radians();
        let end = (island.start_deg() - island.span_deg() + gap).to_radians();
        let outer = OrbitGeometry::OUTER_RADIUS;
        let inner = OrbitGeometry::INNER_RADIUS;
        let corner = 7.0;
        let outer_inset = corner / outer;
        let inner_inset = corner / inner;
        let pt = |r: f64, a: f64| (center.x + r * a.cos(), center.y + r * a.sin());

        let (x0, y0) = pt(outer, start - outer_inset);
        CGPathMoveToPoint(path, ptr::null(), x0, y0);
        CGPathAddArc(
            path,
            ptr::null(),
            center.x,
            center.y,
            outer,
            start - outer_inset,
            end + outer_inset,
            true,
        );
        let (cx1, cy1) = pt(outer, end);
        let (x1, y1) = pt(outer - corner, end);
        CGPathAddQuadCurveToPoint(path, ptr::null(), cx1, cy1, x1, y1);
        let (x2, y2) = pt(inner + corner, end);
        CGPathAddLineToPoint(path, ptr::null(), x2, y2);
        let (cx2, cy2) = pt(inner, end);
        let (x3, y3) = pt(inner, end + inner_inset);
        CGPathAddQuadCurveToPoint(path, ptr::null(), cx2, cy2, x3, y3);
        CGPathAddArc(
            path,
            ptr::null(),
            center.x,
            center.y,
            inner,
            end + inner_inset,
            start - inner_inset,
            false,
        );
        let (cx3, cy3) = pt(inner, start);
        let (x4, y4) = pt(inner + corner, start);
        CGPathAddQuadCurveToPoint(path, ptr::null(), cx3, cy3, x4, y4);
        let (x5, y5) = pt(outer - corner, start);
        CGPathAddLineToPoint(path, ptr::null(), x5, y5);
        let (cx4, cy4) = pt(outer, start);
        CGPathAddQuadCurveToPoint(path, ptr::null(), cx4, cy4, x0, y0);
        CGPathCloseSubpath(path);
        path.cast()
    }
}

pub fn build_accent_cgpath(island: LensIsland) -> CGPathRef {
    unsafe {
        let path = CGPathCreateMutable();
        let start = (island.start_deg() - 8.0).to_radians();
        let end = (island.start_deg() - island.span_deg() + 8.0).to_radians();
        CGPathAddArc(
            path,
            ptr::null(),
            OrbitGeometry::CENTER.x,
            OrbitGeometry::CENTER.y,
            OrbitGeometry::OUTER_RADIUS - 5.0,
            start,
            end,
            true,
        );
        path.cast()
    }
}

pub fn build_orbit_surface_mask(material: LensMaterial) -> CGPathRef {
    unsafe {
        let mask = CGPathCreateMutable();
        for island in LensIsland::ALL {
            let p = build_island_cgpath(island, OrbitGeometry::CENTER, material);
            CGPathAddPath(mask, ptr::null(), p);
            CGPathRelease(p);
        }
        if material == LensMaterial::Spectrum {
            for island in LensIsland::ALL {
                let acc = build_accent_cgpath(island);
                let stroked = CGPathCreateCopyByStrokingPath(
                    acc,
                    ptr::null(),
                    4.0,
                    K_CG_LINE_CAP_ROUND,
                    K_CG_LINE_JOIN_ROUND,
                    2.0,
                );
                if !stroked.is_null() {
                    CGPathAddPath(mask, ptr::null(), stroked);
                    CGPathRelease(stroked);
                }
                CGPathRelease(acc);
            }
            let rail = CGPathCreateWithEllipseInRect(
                CGRect {
                    origin: CGPoint { x: 7.0, y: 7.0 },
                    size: CGSize {
                        width: OrbitGeometry::DIAMETER - 14.0,
                        height: OrbitGeometry::DIAMETER - 14.0,
                    },
                },
                ptr::null(),
            );
            let stroked = CGPathCreateCopyByStrokingPath(
                rail,
                ptr::null(),
                2.0,
                K_CG_LINE_CAP_ROUND,
                K_CG_LINE_JOIN_ROUND,
                2.0,
            );
            if !stroked.is_null() {
                CGPathAddPath(mask, ptr::null(), stroked);
                CGPathRelease(stroked);
            }
            CGPathRelease(rail);
        }
        mask.cast()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_ball_in_context(
    ctx: CGContextRef,
    bounds: Rect,
    percent: Option<f64>,
    used_tokens: Option<f64>,
    window_estimated: bool,
    thresholds: UsageThresholds,
    protected_branch: bool,
    style: LensUIStyle,
    dark: bool,
    pressed_highlight: bool,
) {
    let material = style.ball();
    let cg_bounds = CGRect {
        origin: CGPoint {
            x: bounds.origin.x,
            y: bounds.origin.y,
        },
        size: CGSize {
            width: bounds.size.width,
            height: bounds.size.height,
        },
    };
    let surface = material.surface_rgba(dark, false);
    let ink = material.ink_rgba(dark);
    let accent = material.accent_rgba();

    unsafe {
        CGContextSaveGState(ctx);
        CGContextSetRGBFillColor(ctx, surface.r, surface.g, surface.b, surface.a);
        CGContextFillEllipseInRect(ctx, cg_bounds);

        if let Some(start) = material.gradient_start_rgba() {
            CGContextSaveGState(ctx);
            CGContextAddEllipseInRect(ctx, cg_bounds);
            CGContextClip(ctx);
            let space = CGColorSpaceCreateDeviceRGB();
            let comps = [
                start.r, start.g, start.b, start.a, surface.r, surface.g, surface.b, surface.a,
            ];
            let locs = [0.0, 1.0];
            let grad = CGGradientCreateWithColorComponents(space, comps.as_ptr(), locs.as_ptr(), 2);
            if !grad.is_null() {
                CGContextDrawLinearGradient(
                    ctx,
                    grad,
                    CGPoint {
                        x: bounds.origin.x,
                        y: bounds.max_y(),
                    },
                    CGPoint {
                        x: bounds.max_x(),
                        y: bounds.origin.y,
                    },
                    0,
                );
                CGGradientRelease(grad);
            }
            CGColorSpaceRelease(space);
            CGContextRestoreGState(ctx);
        }

        if pressed_highlight {
            CGContextSetRGBFillColor(ctx, accent.r, accent.g, accent.b, 0.12);
            CGContextFillEllipseInRect(ctx, cg_bounds);
        }

        if material == LensMaterial::Glass {
            let rim = bounds.inset(1.5, 1.5);
            CGContextSetLineWidth(ctx, 0.7);
            CGContextSetRGBStrokeColor(ctx, 1.0, 1.0, 1.0, 0.85);
            CGContextStrokeEllipseInRect(
                ctx,
                CGRect {
                    origin: CGPoint {
                        x: rim.origin.x,
                        y: rim.origin.y,
                    },
                    size: CGSize {
                        width: rim.size.width,
                        height: rim.size.height,
                    },
                },
            );
        }

        if material == LensMaterial::Ink {
            let rim = bounds.inset(1.0, 1.0);
            CGContextSetLineWidth(ctx, 0.8);
            CGContextSetRGBStrokeColor(ctx, ink.r, ink.g, ink.b, ink.a);
            CGContextStrokeEllipseInRect(
                ctx,
                CGRect {
                    origin: CGPoint {
                        x: rim.origin.x,
                        y: rim.origin.y,
                    },
                    size: CGSize {
                        width: rim.size.width,
                        height: rim.size.height,
                    },
                },
            );
        }

        if matches!(material, LensMaterial::Graphite | LensMaterial::Cobalt) {
            CGContextSetLineWidth(ctx, 0.6);
            CGContextSetRGBStrokeColor(ctx, ink.r, ink.g, ink.b, 0.5);
            CGContextBeginPath(ctx);
            for i in 0..32 {
                let a = (i as f64) * std::f64::consts::PI / 16.0;
                CGContextMoveToPoint(ctx, 28.0 + 25.0 * a.cos(), 28.0 + 25.0 * a.sin());
                CGContextAddLineToPoint(ctx, 28.0 + 24.0 * a.cos(), 28.0 + 24.0 * a.sin());
            }
            CGContextStrokePath(ctx);
        }

        // Progress track ring
        let track = bounds.inset(5.0, 5.0);
        CGContextSetLineWidth(ctx, 2.0);
        CGContextSetRGBStrokeColor(ctx, ink.r, ink.g, ink.b, 0.14);
        CGContextStrokeEllipseInRect(
            ctx,
            CGRect {
                origin: CGPoint {
                    x: track.origin.x,
                    y: track.origin.y,
                },
                size: CGSize {
                    width: track.size.width,
                    height: track.size.height,
                },
            },
        );

        // Progress arc (4-band usage thresholds)
        if let Some(p) = percent.filter(|v| v.is_finite() && *v >= 0.0) {
            let clamped = p.clamp(0.0, 100.0);
            let ring_color = match thresholds.band(p) {
                "critical" => Rgba::hex(0xFF3B30, 1.0),
                "warning" => Rgba::hex(0xFF9500, 1.0),
                "caution" => {
                    if dark {
                        Rgba::hex(0xFFD60A, 1.0)
                    } else {
                        Rgba::hex(0xC79100, 1.0)
                    }
                }
                _ => accent,
            };
            CGContextSetLineWidth(ctx, 2.0);
            CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
            CGContextSetRGBStrokeColor(ctx, ring_color.r, ring_color.g, ring_color.b, ring_color.a);
            CGContextBeginPath(ctx);
            CGContextAddArc(
                ctx,
                bounds.mid_x(),
                bounds.mid_y(),
                bounds.size.width / 2.0 - 5.0,
                90.0_f64.to_radians(),
                (90.0 - clamped * 3.6).to_radians(),
                1,
            );
            CGContextStrokePath(ctx);
        }

        // Protected-branch alert rim when working on main/master/protected branches
        if protected_branch {
            let alert_rim = bounds.inset(1.5, 1.5);
            let alert_c = Rgba::hex(0xFF3B30, 0.92);
            CGContextSetLineWidth(ctx, 1.6);
            CGContextSetRGBStrokeColor(ctx, alert_c.r, alert_c.g, alert_c.b, alert_c.a);
            CGContextStrokeEllipseInRect(
                ctx,
                CGRect {
                    origin: CGPoint {
                        x: alert_rim.origin.x,
                        y: alert_rim.origin.y,
                    },
                    size: CGSize {
                        width: alert_rim.size.width,
                        height: alert_rim.size.height,
                    },
                },
            );
        }

        // CoreText reading centered on visual glyph ink bounds
        let value = ball_reading_text(percent, used_tokens, window_estimated);
        let font_size = if value.chars().count() > 4 {
            12.0
        } else {
            16.0
        };
        let font = number_ns_font(style.typography(), font_size);
        let color = ns_color(ink);
        let attr = make_attributed_reading(&value, &font, &color, false, false);
        let glyph = ct_glyph_bounds(&attr);
        draw_ct_line(
            ctx,
            &attr,
            Point::new(
                bounds.mid_x() - glyph.mid_x(),
                bounds.mid_y() - glyph.mid_y(),
            ),
        );

        CGContextRestoreGState(ctx);
    }
}

pub(crate) fn draw_orbit_in_context(
    ctx: CGContextRef,
    selected: Option<LensIsland>,
    values: &BTreeMap<LensIsland, String>,
    style: LensUIStyle,
    dark: bool,
) {
    let material = style.island();
    let ink = material.ink_rgba(dark);
    let accent = material.accent_rgba();

    unsafe {
        CGContextSaveGState(ctx);
        for island in LensIsland::ALL {
            let active = selected == Some(island);
            let shape = build_island_cgpath(island, OrbitGeometry::CENTER, material);
            let fill = material.surface_rgba(dark, active);
            let stroke = if active {
                accent
            } else {
                ink.with_alpha(if material == LensMaterial::Native {
                    0.09
                } else {
                    0.2
                })
            };
            let lw = if material == LensMaterial::Ink {
                1.1
            } else if active {
                1.0
            } else {
                0.7
            };

            CGContextBeginPath(ctx);
            CGContextAddPath(ctx, shape);
            CGContextSetRGBFillColor(ctx, fill.r, fill.g, fill.b, fill.a);
            CGContextFillPath(ctx);

            CGContextBeginPath(ctx);
            CGContextAddPath(ctx, shape);
            CGContextSetRGBStrokeColor(ctx, stroke.r, stroke.g, stroke.b, stroke.a);
            CGContextSetLineWidth(ctx, lw);
            CGContextStrokePath(ctx);
            CGPathRelease(shape);

            if !matches!(material, LensMaterial::Native | LensMaterial::Ink) {
                let acc_path = build_accent_cgpath(island);
                let acc_color = if material == LensMaterial::Spectrum && island == LensIsland::Usage
                {
                    Rgba::hex(0x57D6BB, 0.8)
                } else if material == LensMaterial::Spectrum && island == LensIsland::Cost {
                    Rgba::hex(0xA2B7FF, 0.8)
                } else {
                    accent.with_alpha(0.8)
                };
                let acc_w = if material == LensMaterial::Porcelain {
                    2.7
                } else if material == LensMaterial::Graphite {
                    2.3
                } else {
                    1.5
                };
                CGContextBeginPath(ctx);
                CGContextAddPath(ctx, acc_path);
                CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
                CGContextSetLineWidth(ctx, acc_w);
                CGContextSetRGBStrokeColor(ctx, acc_color.r, acc_color.g, acc_color.b, acc_color.a);
                CGContextStrokePath(ctx);
                CGPathRelease(acc_path);
            }
        }

        if matches!(material, LensMaterial::Graphite | LensMaterial::Cobalt) {
            let tick_c = Rgba::hex(0xC7D6EC, 0.4);
            CGContextSetRGBStrokeColor(ctx, tick_c.r, tick_c.g, tick_c.b, tick_c.a);
            CGContextSetLineWidth(ctx, 0.6);
            CGContextBeginPath(ctx);
            for i in 0..72 {
                let a = (i as f64) * std::f64::consts::PI / 36.0;
                CGContextMoveToPoint(
                    ctx,
                    OrbitGeometry::CENTER.x + (OrbitGeometry::OUTER_RADIUS - 2.0) * a.cos(),
                    OrbitGeometry::CENTER.y + (OrbitGeometry::OUTER_RADIUS - 2.0) * a.sin(),
                );
                CGContextAddLineToPoint(
                    ctx,
                    OrbitGeometry::CENTER.x + (OrbitGeometry::OUTER_RADIUS - 4.0) * a.cos(),
                    OrbitGeometry::CENTER.y + (OrbitGeometry::OUTER_RADIUS - 4.0) * a.sin(),
                );
            }
            CGContextStrokePath(ctx);
        }

        if material == LensMaterial::Spectrum {
            let rail_c = Rgba::hex(0x858BBA, 0.4);
            CGContextSetRGBStrokeColor(ctx, rail_c.r, rail_c.g, rail_c.b, rail_c.a);
            CGContextSetLineWidth(ctx, 0.65);
            CGContextStrokeEllipseInRect(
                ctx,
                CGRect {
                    origin: CGPoint { x: 7.0, y: 7.0 },
                    size: CGSize {
                        width: OrbitGeometry::DIAMETER - 14.0,
                        height: OrbitGeometry::DIAMETER - 14.0,
                    },
                },
            );
        }

        // Draw all 7 island dual-line labels with CoreText glyph centering
        let typo = style.typography();
        let title_color = ns_color(ink.with_alpha(0.82));
        let value_color = ns_color(ink);
        for island in LensIsland::ALL {
            let pt = island.label_point();
            let cell = Rect::new(pt.x - 32.0, pt.y - 20.0, 64.0, 40.0);
            let title_text = island.title();
            let title_font = if title_text == "MCP" {
                number_ns_font(typo, 11.0)
            } else {
                chinese_ns_font(typo.chinese, 11.0, typo.bold)
            };
            let title_attr = make_attributed_reading(
                title_text,
                &title_font,
                &title_color,
                typo.italic,
                typo.bold,
            );

            let val_text = values.get(&island).map(String::as_str).unwrap_or("—");
            let val_size = if val_text.chars().count() > 8 {
                10.0
            } else if val_text.chars().count() > 6 {
                12.0
            } else {
                14.0
            };
            let val_font = number_ns_font(typo, val_size);
            let val_attr = make_attributed_reading(val_text, &val_font, &value_color, false, false);

            let title_bounds = ct_glyph_bounds(&title_attr);
            let val_bounds = ct_glyph_bounds(&val_attr);
            let (title_pos, val_pos) = island_text_origins(title_bounds, val_bounds, cell);
            draw_ct_line(ctx, &title_attr, title_pos);
            draw_ct_line(ctx, &val_attr, val_pos);
        }

        CGContextRestoreGState(ctx);
    }
}

pub fn render_ball_rgba(
    percent: Option<f64>,
    tokens: Option<f64>,
    style: LensUIStyle,
) -> Result<Vec<u8>> {
    render_ball_rgba_with_state(
        percent,
        tokens,
        style,
        UsageThresholds::default_bands(),
        false,
    )
}

pub fn render_ball_rgba_with_state(
    percent: Option<f64>,
    tokens: Option<f64>,
    style: LensUIStyle,
    thresholds: UsageThresholds,
    protected_branch: bool,
) -> Result<Vec<u8>> {
    let w = 56usize;
    let h = 56usize;
    let bpr = w * 4;
    let mut pixels = vec![0u8; bpr * h];
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        let ctx = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            w,
            h,
            8,
            bpr,
            space,
            K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
        );
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            bail!("Failed to create CGBitmapContext");
        }
        draw_ball_in_context(
            ctx,
            Rect::new(0.0, 0.0, 56.0, 56.0),
            percent,
            tokens,
            false,
            thresholds,
            protected_branch,
            style,
            false,
            false,
        );
        CGContextRelease(ctx);
    }
    Ok(pixels)
}

pub fn self_test_native_rendering() -> Result<()> {
    let default_style = LensUIStyle::default();
    let unknown = render_ball_rgba(None, None, default_style)?;
    let with_tokens = render_ball_rgba(None, Some(170_461.0), default_style)?;
    let with_pct_and_tok = render_ball_rgba(Some(16.26), Some(170_461.0), default_style)?;
    let with_pct_only = render_ball_rgba(Some(16.26), None, default_style)?;
    let cleared = render_ball_rgba(None, None, default_style)?;

    if with_tokens == unknown {
        bail!("Actual ball draw must show the known token count");
    }
    if with_pct_and_tok != with_pct_only {
        bail!("Percent must keep priority and its original precision");
    }
    if cleared != unknown {
        bail!("Unknown sessions must clear previous token reading");
    }
    let normal_band = render_ball_rgba_with_state(
        Some(75.0),
        None,
        default_style,
        UsageThresholds {
            caution: 80.0,
            warning: 90.0,
            critical: 95.0,
        },
        false,
    )?;
    let caution_band = render_ball_rgba_with_state(
        Some(75.0),
        None,
        default_style,
        UsageThresholds {
            caution: 70.0,
            warning: 85.0,
            critical: 95.0,
        },
        false,
    )?;
    if normal_band == caution_band {
        bail!("4-band caution threshold must visually change progress arc color");
    }
    let protected_pixels = render_ball_rgba_with_state(
        Some(30.0),
        None,
        default_style,
        UsageThresholds::default_bands(),
        true,
    )?;
    let normal_30 = render_ball_rgba(Some(30.0), None, default_style)?;
    if protected_pixels == normal_30 {
        bail!("Protected branch state must render alert rim on floating ball");
    }

    // Verify all 9 themes render cleanly and resolve actual CoreText fonts & 5pt glyph gap
    let mut tnr_faces = HashSet::new();
    for preset in LensUITheme::ALL {
        let style = LensUIStyle::new(preset);
        let typo = style.typography();
        let num_font = number_ns_font(typo, 16.0);
        let face_name = num_font.fontName().to_string();
        if !face_name.starts_with("TimesNewRoman") {
            bail!("Expected TimesNewRoman font face, got {face_name}");
        }
        tnr_faces.insert(face_name);
        let _cn = chinese_ns_font(typo.chinese, 11.0, typo.bold);
        let _ball_bytes = render_ball_rgba(Some(52.0), None, style)?;

        let color = ns_color(style.island().ink_rgba(false));
        let title_font = chinese_ns_font(typo.chinese, 11.0, typo.bold);
        let title_attr =
            make_attributed_reading("上下文", &title_font, &color, typo.italic, typo.bold);
        let title_bounds = ct_glyph_bounds(&title_attr);

        for val in ["52%", "128.4k", "1.20M", "$1.28", "¥2.00", "—"] {
            let val_font = number_ns_font(typo, 14.0);
            let val_attr = make_attributed_reading(val, &val_font, &color, false, false);
            let val_bounds = ct_glyph_bounds(&val_attr);
            let (tp, vp) =
                island_text_origins(title_bounds, val_bounds, Rect::new(0.0, 0.0, 64.0, 40.0));
            let gap = (tp.y + title_bounds.min_y()) - (vp.y + val_bounds.max_y());
            if (gap - 5.0).abs() >= 0.001 {
                bail!("Island text vertical gap mismatch for {val}: {gap}");
            }
            if vp.y + val_bounds.min_y() < -0.01 || tp.y + title_bounds.max_y() > 40.01 {
                bail!("Island text out of 64x40 cell bounds for {val}");
            }
        }
    }
    if tnr_faces.len() != 4 {
        bail!(
            "Expected 4 distinct Times New Roman faces, found {}",
            tnr_faces.len()
        );
    }
    Ok(())
}
