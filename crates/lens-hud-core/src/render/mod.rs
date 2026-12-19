pub mod activity;
pub mod colors;
pub mod compact;
pub mod context;
pub mod expanded;
pub mod lines;
pub mod parts;
pub mod time;
pub mod usage;
pub mod vcs;

use crate::config::LineLayoutType;
use crate::i18n::{Language, is_cjk_language};
use crate::types::RenderContext;
use lens_types::ansi::{RESET, wrap_to_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Expanded,
    Compact,
}

pub struct Frame<'a> {
    pub ctx: &'a RenderContext,
    pub now_ms: i64,
    pub width: Option<usize>,
    pub bar_width: usize,
    pub ambiguous_wide: bool,
}

impl<'a> Frame<'a> {
    pub fn new(ctx: &'a RenderContext, columns: Option<usize>, now_ms: i64) -> Self {
        let max_width = ctx.config.max_width;
        let width = if ctx.config.force_max_width && max_width.is_some() {
            max_width
        } else {
            columns.or(max_width)
        };
        let bar_width = match columns {
            None => 10,
            Some(c) if c >= 100 => 10,
            Some(c) if c >= 60 => 6,
            Some(_) => 4,
        };
        let ambiguous_wide = is_cjk_language(ctx.config.language);
        Self {
            ctx,
            now_ms,
            width,
            bar_width,
            ambiguous_wide,
        }
    }

    pub const fn lang(&self) -> Language {
        self.ctx.config.language
    }
}

/// Pure render entrypoint: samples nothing from the environment or clock.
pub fn render_lines(ctx: &RenderContext, columns: Option<usize>, now_ms: i64) -> Vec<String> {
    let frame = Frame::new(ctx, columns, now_ms);
    let raw_lines = match ctx.config.line_layout {
        LineLayoutType::Expanded => expanded::expanded_lines(&frame),
        LineLayoutType::Compact => compact::compact_lines(&frame),
    };
    let wrap_w = frame.width.unwrap_or(0);
    let mut out = Vec::with_capacity(raw_lines.len());
    for line in raw_lines {
        for sub in line.split('\n') {
            for wrapped in wrap_to_width(sub, wrap_w, frame.ambiguous_wide) {
                out.push(format!("{RESET}{wrapped}"));
            }
        }
    }
    out
}
