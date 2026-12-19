use chrono::DateTime;
use lens_hud_core::{MessageKey, StdinData, t, terminal_filter};
use lens_hud_runtime::config_io::load_config_files;
use lens_hud_runtime::paths::{logic_paths, prepare_data_dir, resolve_claude_paths};
use lens_hud_runtime::probes::ReplayProbeRunner;
use lens_hud_runtime::stdin_io::read_stdin_from_reader;
use lens_hud_runtime::{RenderSources, problem_line, render_stdin};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

static RE_SGR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;:]*m").unwrap_or_else(|_| unreachable!()));
static RE_OSC8: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\]8;[^;\x07\x1b]*;([^\x07\x1b]*)(?:\x07|\x1b\\)")
        .unwrap_or_else(|_| unreachable!())
});

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn visible(s: &str) -> String {
    let no_sgr = RE_SGR.replace_all(s, "");
    RE_OSC8.replace_all(&no_sgr, "").into_owned()
}

fn is_zero_width_char(ch: char) -> bool {
    let u = ch as u32;
    matches!(
        u,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
            | 0x200B..=0x200D
            | 0xFE00..=0xFE0F
            | 0xE0100..=0xE01EF
    )
}

fn is_wide_char(ch: char) -> bool {
    let u = ch as u32;
    matches!(
        u,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

fn cells(s: &str) -> usize {
    visible(s)
        .chars()
        .map(|ch| {
            if is_zero_width_char(ch) {
                0
            } else if is_wide_char(ch) {
                2
            } else {
                1
            }
        })
        .sum()
}

fn open_link(line: &str) -> bool {
    RE_OSC8
        .captures_iter(line)
        .last()
        .and_then(|c| c.get(1))
        .is_some_and(|m| !m.as_str().is_empty())
}

fn unsafe_escape(text: &str, stdin: Option<&StdinData>) -> Option<String> {
    for line in text.split('\n') {
        let kept = terminal_filter(stdin, line);
        if kept != line {
            return Some(format!("filtered diff:\nraw:  {line:?}\nkept: {kept:?}"));
        }
    }
    None
}

/// Reader that delivers bytes immediately, then optionally stalls open (simulating `stdinOpen: true`).
struct StallingReader {
    data: Vec<u8>,
    pos: usize,
    keep_open: bool,
}

impl Read for StallingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.data.len() {
            let n = (self.data.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        if self.keep_open {
            std::thread::sleep(Duration::from_millis(600));
        }
        Ok(0)
    }
}

#[test]
fn all_corpus_cases_hold_in_pure_rust() {
    let dir = repo_root().join("tests").join("corpus");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("read tests/corpus")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 25,
        "corpus directory must contain at least 25 cases, found {}",
        files.len()
    );

    let mut failures = Vec::new();
    for file in files {
        let name = file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_owned();
        let raw = fs::read_to_string(&file).expect("read corpus file");
        let case: Value = serde_json::from_str(&raw).expect("valid JSON");
        let obj = case.as_object().expect("case object");

        if let Some(platform) = obj.get("platform").and_then(Value::as_str) {
            let current = match std::env::consts::OS {
                "macos" => "darwin",
                "windows" => "win32",
                other => other,
            };
            if platform != current {
                continue;
            }
        }

        let columns = obj.get("columns").and_then(Value::as_u64).expect("columns") as usize;
        let stdin_open = obj
            .get("stdinOpen")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let tz = obj
            .get("tz")
            .and_then(Value::as_str)
            .unwrap_or("UTC")
            .to_owned();
        let now_ms = obj
            .get("now")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(lens_hud_runtime::paths::now_ms);

        let tmp = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(tmp.path()).expect("canonicalize tempdir");
        let home = base.join("home");
        let stdin_val = obj.get("stdin").expect("stdin");
        let raw_cwd = stdin_val.as_object().and_then(|m| {
            m.get("cwd").and_then(Value::as_str).or_else(|| {
                m.get("workspace")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("current_dir"))
                    .and_then(Value::as_str)
            })
        });
        let proj_leaf = raw_cwd
            .and_then(|c| c.split(['/', '\\']).rfind(|s| !s.is_empty()))
            .unwrap_or("project");
        let project = home.join(proj_leaf);
        fs::create_dir_all(&project).expect("create project");

        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.display().to_string());
        env.insert("USERPROFILE".to_owned(), home.display().to_string());
        env.insert("COLUMNS".to_owned(), columns.to_string());
        env.insert("TZ".to_owned(), tz);
        env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());

        let claude_paths = resolve_claude_paths(&env);
        if let Some(cfg) = obj.get("config") {
            fs::create_dir_all(&claude_paths.hud_dir).expect("create hud dir");
            fs::write(
                &claude_paths.config_path,
                serde_json::to_string(cfg).expect("serialize cfg"),
            )
            .expect("write config");
        }

        let input_str = if let Some(s) = stdin_val.as_str() {
            s.to_owned()
        } else if let Some(cwd) = raw_cwd {
            let quoted_cwd = serde_json::to_string(cwd).expect("quote cwd");
            let quoted_proj =
                serde_json::to_string(&project.display().to_string()).expect("quote proj");
            serde_json::to_string(stdin_val)
                .expect("serialize stdin")
                .replace(
                    &quoted_cwd[1..quoted_cwd.len() - 1],
                    &quoted_proj[1..quoted_proj.len() - 1],
                )
        } else {
            let mut m = stdin_val.as_object().cloned().unwrap_or_else(Map::new);
            m.insert(
                "cwd".to_owned(),
                Value::String(project.display().to_string()),
            );
            serde_json::to_string(&Value::Object(m)).expect("serialize stdin")
        };

        let facts_map: HashMap<String, Value> = obj
            .get("facts")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let probes = ReplayProbeRunner::new(facts_map);

        let t0 = Instant::now();
        let reader = StallingReader {
            data: input_str.into_bytes(),
            pos: 0,
            keep_open: stdin_open,
        };
        let parsed_stdin = read_stdin_from_reader(reader, false);

        let data_dir =
            prepare_data_dir(&claude_paths).unwrap_or_else(|_| claude_paths.data_dir.clone());
        let (raw_lines, stdin_data_opt) = match parsed_stdin {
            Some((_, stdin_data)) => {
                let mut lpaths = logic_paths(
                    &claude_paths,
                    stdin_data.cwd.as_deref(),
                    stdin_data.transcript_path.as_deref(),
                );
                lpaths.data = data_dir.clone();
                let loaded = load_config_files(&lpaths);
                let out = render_stdin(
                    &stdin_data,
                    &loaded.config,
                    RenderSources {
                        probes: &probes,
                        files: true,
                        paths: &lpaths,
                        data_dir: &data_dir,
                        now_ms,
                        columns: Some(columns),
                        context_budget: None,
                        env: &env,
                    },
                );
                let mut lines = out.lines;
                lines.extend(problem_line(&loaded.problems, Some(columns)));
                (lines, Some(stdin_data))
            }
            None => {
                let mut lpaths = logic_paths(&claude_paths, None, None);
                lpaths.data = data_dir;
                let loaded = load_config_files(&lpaths);
                let lang = loaded.config.language;
                let mut lines = vec![t(lang, MessageKey::InitInitializing).to_owned()];
                if cfg!(target_os = "macos") {
                    lines.push(t(lang, MessageKey::InitMacosNote).to_owned());
                }
                (lines, None)
            }
        };

        let ms = t0.elapsed().as_millis() as u64;
        let filtered_lines: Vec<String> = raw_lines
            .iter()
            .map(|l| terminal_filter(stdin_data_opt.as_ref(), l))
            .collect();
        let raw_joined = raw_lines.join("\n");
        let out_joined = filtered_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        let out_lines: Vec<&str> = out_joined
            .strip_suffix('\n')
            .unwrap_or(&out_joined)
            .split('\n')
            .collect();

        let expects = obj
            .get("expect")
            .and_then(Value::as_array)
            .expect("expect array");
        for exp_val in expects {
            let word = exp_val.as_str().expect("expect string");
            let err: Option<String> = if word == "exit 0" {
                None
            } else if let Some(rest) = word
                .strip_prefix("finishes within ")
                .and_then(|s| s.strip_suffix("ms"))
            {
                let limit: u64 = rest.parse().expect("ms limit");
                (ms > limit).then(|| format!("took {ms}ms > {limit}ms"))
            } else if let Some(rest) = word
                .strip_prefix("at most ")
                .and_then(|s| s.strip_suffix(" lines"))
            {
                let limit: usize = rest.parse().expect("line limit");
                (out_lines.len() > limit).then(|| format!("{} lines > {limit}", out_lines.len()))
            } else if word == "no line wider than columns" {
                let max_w = out_lines.iter().map(|l| cells(l)).max().unwrap_or(0);
                (max_w > columns).then(|| format!("line is {max_w} cells > {columns}"))
            } else if word == "every line closes its OSC 8 link" {
                out_lines
                    .iter()
                    .any(|l| open_link(l))
                    .then(|| "a line leaves a link open".to_owned())
            } else if word == "only safe escapes" {
                unsafe_escape(&raw_joined, stdin_data_opt.as_ref())
            } else if word == "no lone surrogate" {
                out_joined
                    .contains('\u{FFFD}')
                    .then(|| "replacement char found".to_owned())
            } else if let Some(needle) = word.strip_prefix("contains ") {
                (!visible(&out_joined).contains(needle))
                    .then(|| format!("missing {needle:?} in {:?}", visible(&out_joined)))
            } else if let Some(needle) = word.strip_prefix("lacks ") {
                visible(&out_joined)
                    .contains(needle)
                    .then(|| format!("unexpectedly contained {needle:?}"))
            } else {
                Some(format!("unknown expectation {word:?}"))
            };

            if let Some(reason) = err {
                failures.push(format!("{name} [{word}]: {reason}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Corpus parity failures:\n{}",
        failures.join("\n")
    );
}
