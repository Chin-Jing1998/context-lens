use crate::render::colors::{
    critical, dim, git as git_color, git_branch, green, red, warning, yellow,
};
use crate::render::parts::pure_file_href;
use crate::render::{Frame, Layout};
use lens_types::{TrackedFileType, VcsKind, safe_hyperlink, sanitize_display_text};

fn ahead_count(f: &Frame<'_>, ahead: u64) -> String {
    let git = &f.ctx.config.git_status;
    let colors = &f.ctx.config.colors;
    let value = format!("↑{ahead}");
    if git.push_critical_threshold > 0 && ahead >= git.push_critical_threshold {
        critical(&value, colors)
    } else if git.push_warning_threshold > 0 && ahead >= git.push_warning_threshold {
        warning(&value, colors)
    } else {
        git_branch(&value, colors)
    }
}

pub fn vcs_part(f: &Frame<'_>, layout: Layout) -> Option<String> {
    let status = f.ctx.git_status.as_ref()?;
    let git = &f.ctx.config.git_status;
    let jj = &f.ctx.config.jj_status;
    let is_jj = status.vcs == Some(VcsKind::Jj);
    if !(if is_jj { jj.enabled } else { git.enabled }) {
        return None;
    }

    let colors = &f.ctx.config.colors;
    let dirty = (if is_jj { jj.show_dirty } else { git.show_dirty }) && status.is_dirty;
    let branch_label = format!(
        "{}{}",
        sanitize_display_text(&status.branch),
        if dirty { "*" } else { "" }
    );
    let flagged = !is_jj && git.protected_branches.iter().any(|b| b == &status.branch);
    let branch_text = if flagged {
        critical(&format!("🚨{branch_label}🚨"), colors)
    } else {
        git_branch(&branch_label, colors)
    };
    let branch = safe_hyperlink(
        if is_jj {
            None
        } else {
            status.branch_url.as_deref()
        },
        &branch_text,
    );
    let mut inner = vec![branch];

    if !is_jj && git.show_ahead_behind {
        if status.ahead > 0 {
            inner.push(ahead_count(f, status.ahead));
        }
        if status.behind > 0 {
            inner.push(git_branch(&format!("↓{}", status.behind), colors));
        }
    }

    if !is_jj && git.show_file_stats {
        if layout == Layout::Expanded
            && let Some(ref diff) = status.line_diff
        {
            let mut parts = Vec::new();
            if diff.added > 0 {
                parts.push(green(&format!("+{}", diff.added)));
            }
            if diff.deleted > 0 {
                parts.push(red(&format!("-{}", diff.deleted)));
            }
            if !parts.is_empty() {
                inner.push(format!("[{}]", parts.join(" ")));
            }
        }
        if layout == Layout::Compact
            && let Some(ref stats) = status.file_stats
        {
            let mut counts = Vec::new();
            if stats.modified > 0 {
                counts.push(format!("!{}", stats.modified));
            }
            if stats.added > 0 {
                counts.push(format!("+{}", stats.added));
            }
            if stats.deleted > 0 {
                counts.push(format!("✘{}", stats.deleted));
            }
            if stats.untracked > 0 {
                counts.push(format!("?{}", stats.untracked));
            }
            if !counts.is_empty() {
                inner.push(git_branch(&counts.join(" "), colors));
            }
        }
    }

    if is_jj && jj.show_conflicts && status.conflict == Some(true) {
        inner.push(critical("!conflict", colors));
    }

    let worktree_raw = if !is_jj && git.show_worktree {
        f.ctx
            .stdin
            .workspace
            .as_ref()
            .and_then(|w| w.git_worktree.as_deref())
            .map(|s| sanitize_display_text(s).trim().to_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let worktree = if !worktree_raw.is_empty() {
        format!(" {}", git_color(&format!("⎇ {worktree_raw}"), colors))
    } else {
        String::new()
    };

    Some(format!(
        "{}{}{}{worktree}",
        git_color(if is_jj { "jj:(" } else { "git:(" }, colors),
        inner.join(" "),
        git_color(")", colors)
    ))
}

fn normalize_lexical(base: &str, candidate: &str) -> Option<String> {
    let sep = if base.contains('\\') && !base.contains('/') {
        '\\'
    } else {
        '/'
    };
    let is_abs_candidate = candidate.starts_with('/')
        || candidate.starts_with('\\')
        || (candidate.len() >= 3
            && candidate.as_bytes()[0].is_ascii_alphabetic()
            && candidate.as_bytes()[1] == b':');
    if is_abs_candidate {
        return None;
    }
    let mut stack: Vec<&str> = Vec::new();
    for seg in candidate.split(['/', '\\']) {
        match seg {
            "" | "." => continue,
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other),
        }
    }
    let trimmed = base.trim_end_matches(['/', '\\']);
    if stack.is_empty() {
        Some(base.to_owned())
    } else {
        Some(format!("{trimmed}{sep}{}", stack.join(&sep.to_string())))
    }
}

const MAX_FILES: usize = 6;

pub fn git_files_line(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.git_status.show_file_stats {
        return None;
    }
    let stats = f.ctx.git_status.as_ref()?.file_stats.as_ref()?;
    if stats.tracked_files.is_empty() && stats.untracked == 0 {
        return None;
    }
    if f.width.is_some_and(|w| w < 60) {
        return None;
    }

    let cwd = f.ctx.stdin.cwd.as_deref();
    let files = &stats.tracked_files;
    let mut entries = Vec::new();
    for file in files.iter().take(MAX_FILES) {
        let (color_fn, prefix): (fn(&str) -> String, &str) = match file.kind {
            TrackedFileType::Added => (green, "+"),
            TrackedFileType::Deleted => (red, "-"),
            TrackedFileType::Modified => (yellow, "~"),
        };
        let resolved = cwd.and_then(|c| normalize_lexical(c, &file.full_path));
        let name = color_fn(&sanitize_display_text(&file.basename));
        let linked = match resolved.and_then(|p| pure_file_href(&p)) {
            Some(href) => safe_hyperlink(Some(&href), &name),
            None => name,
        };
        let mut entry = format!("{}{linked}", color_fn(prefix));
        if let Some(ref diff) = file.line_diff {
            let mut dp = Vec::new();
            if diff.added > 0 {
                dp.push(green(&format!("+{}", diff.added)));
            }
            if diff.deleted > 0 {
                dp.push(red(&format!("-{}", diff.deleted)));
            }
            if !dp.is_empty() {
                entry.push_str(&dim(&format!("({})", dp.join(" "))));
            }
        }
        entries.push(entry);
    }

    if files.len() > MAX_FILES {
        entries.push(dim(&format!("+{} more", files.len() - MAX_FILES)));
    }
    if stats.untracked > 0 {
        entries.push(dim(&format!("?{}", stats.untracked)));
    }
    Some(entries.join("  "))
}
