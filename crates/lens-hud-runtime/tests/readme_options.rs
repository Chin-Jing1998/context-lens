use lens_hud_core::config_keys;
use regex::Regex;
use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn documented_keys(markdown: &str) -> Vec<String> {
    let re = Regex::new(r"(?m)^\| `([A-Za-z][\w.]+)` \|").unwrap_or_else(|_| unreachable!());
    let mut keys: Vec<String> = re
        .captures_iter(markdown)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_owned()))
        .collect();
    keys.sort();
    keys
}

#[test]
fn both_readmes_document_exactly_the_111_config_keys() {
    let root = repo_root();
    let mut expected: Vec<String> = config_keys().into_iter().map(|k| k.key).collect();
    expected.sort();

    let en = fs::read_to_string(root.join("README.md")).expect("read README.md");
    let zh = fs::read_to_string(root.join("README.zh.md")).expect("read README.zh.md");

    assert_eq!(documented_keys(&en), expected, "README.md keys mismatch");
    assert_eq!(documented_keys(&zh), expected, "README.zh.md keys mismatch");
}
