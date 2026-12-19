use lens_types::{Accuracy, Category, Measurement};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub type EstimateFn<'a> = &'a dyn Fn(&str, &str, &str) -> Option<Measurement>;

#[derive(Debug, Clone)]
struct SavedAttachment {
    data: Map<String, Value>,
    at: String,
}

fn string_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub struct ClaudeContext {
    inline_tools: BTreeMap<String, String>,
    deferred_tools: BTreeMap<String, String>,
    instructions: BTreeMap<String, String>,
    signatures: HashMap<Category, String>,
    history: Vec<(String, SavedAttachment)>,
    history_ids: HashSet<String>,
}

impl Default for ClaudeContext {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeContext {
    pub fn new() -> Self {
        Self {
            inline_tools: BTreeMap::new(),
            deferred_tools: BTreeMap::new(),
            instructions: BTreeMap::new(),
            signatures: HashMap::new(),
            history: Vec::new(),
            history_ids: HashSet::new(),
        }
    }

    pub fn reset(
        &mut self,
        categories: &mut BTreeMap<Category, Measurement>,
        preserved: &[String],
        estimate: EstimateFn<'_>,
    ) {
        let keep: HashSet<&str> = preserved.iter().map(String::as_str).collect();
        let records: Vec<(String, SavedAttachment)> = self
            .history
            .iter()
            .filter(|(id, _)| keep.contains(id.as_str()))
            .cloned()
            .collect();
        self.inline_tools.clear();
        self.deferred_tools.clear();
        self.instructions.clear();
        self.signatures.clear();
        self.history.clear();
        self.history_ids.clear();
        categories.clear();
        for (id, saved) in records {
            self.apply(&saved.data, &saved.at, categories, Some(&id), estimate);
        }
    }

    fn publish(
        &mut self,
        id: Category,
        text: String,
        source: &str,
        at: &str,
        categories: &mut BTreeMap<Category, Measurement>,
        estimate: EstimateFn<'_>,
    ) {
        if self.signatures.get(&id).map(String::as_str) == Some(text.as_str()) {
            return;
        }
        self.signatures.insert(id, text.clone());
        let val = if text.is_empty() {
            Some(Measurement {
                tokens: Some(0),
                accuracy: Accuracy::Estimated,
                source: source.to_owned(),
                at: Some(at.to_owned()),
            })
        } else {
            estimate(&text, source, at)
        };
        if let Some(m) = val {
            categories.insert(id, m);
        } else {
            categories.remove(&id);
        }
    }

    fn tool_map(tools: &[Value]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for item in tools {
            let Some(t) = item.as_object() else {
                continue;
            };
            let wire = t.get("schema").and_then(Value::as_object);
            let wrapped = wire.is_some_and(|w| w.contains_key("input_schema"));
            let schema = t.get("input_schema").or_else(|| {
                if wrapped {
                    wire.and_then(|w| w.get("input_schema"))
                } else {
                    t.get("schema")
                }
            });
            let Some(name) = t
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(schema_val) = schema.filter(|v| v.is_object()) else {
                continue;
            };
            if wrapped
                && let Some(wn) = wire.and_then(|w| w.get("name")).and_then(Value::as_str)
                && wn != name
            {
                continue;
            }
            let description = if wrapped {
                wire.and_then(|w| w.get("description"))
                    .and_then(Value::as_str)
                    .or_else(|| t.get("description").and_then(Value::as_str))
                    .unwrap_or("")
            } else {
                t.get("description").and_then(Value::as_str).unwrap_or("")
            };
            let body = serde_json::to_string(&json!({
                "name": name,
                "description": description,
                "input_schema": schema_val,
            }))
            .unwrap_or_default();
            out.insert(name.to_owned(), body);
        }
        out
    }

    fn publish_tools(
        &mut self,
        at: &str,
        categories: &mut BTreeMap<Category, Measurement>,
        estimate: EstimateFn<'_>,
    ) {
        let mut combined: BTreeMap<String, String> = self.deferred_tools.clone();
        for (k, v) in &self.inline_tools {
            combined.insert(k.clone(), v.clone());
        }
        for (cat, is_mcp) in [(Category::McpTools, true), (Category::SystemTools, false)] {
            let text = combined
                .iter()
                .filter(|(name, _)| name.starts_with("mcp__") == is_mcp)
                .map(|(_, body)| body.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            self.publish(
                cat,
                text,
                "Claude prompt_snapshot.tools / deferred_tools_record (observed definitions)",
                at,
                categories,
                estimate,
            );
        }
    }

    pub fn apply(
        &mut self,
        data: &Map<String, Value>,
        at: &str,
        categories: &mut BTreeMap<Category, Measurement>,
        id: Option<&str>,
        estimate: EstimateFn<'_>,
    ) {
        if let Some(eid) = id
            && self.history_ids.contains(eid)
        {
            return;
        }
        let Some(kind) = data.get("type").and_then(Value::as_str) else {
            return;
        };
        match kind {
            "prompt_snapshot" => {
                if let Some(arr) = data.get("systemPrompt").and_then(Value::as_array)
                    && arr.iter().all(Value::is_string)
                {
                    let mut parts: Vec<&str> = Vec::new();
                    if let Some(prefix) = data
                        .get("cliPrefix")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        parts.push(prefix);
                    }
                    parts.extend(arr.iter().filter_map(Value::as_str));
                    self.publish(
                        Category::SystemPrompt,
                        parts.join("\n"),
                        "Claude prompt_snapshot.systemPrompt / cliPrefix",
                        at,
                        categories,
                        estimate,
                    );
                }
                if let Some(tools) = data.get("tools").and_then(Value::as_array) {
                    self.inline_tools = Self::tool_map(tools);
                    self.publish_tools(at, categories, estimate);
                }
            }
            "deferred_tools_record" => {
                if let Some(entries) = data.get("entries").and_then(Value::as_array) {
                    for (k, v) in Self::tool_map(entries) {
                        self.deferred_tools.insert(k, v);
                    }
                    self.publish_tools(at, categories, estimate);
                }
            }
            "deferred_tools_delta" => {
                let mut changed = false;
                for name in string_list(data.get("removedNames"))
                    .into_iter()
                    .chain(string_list(data.get("wireHiddenNames")))
                {
                    changed = self.inline_tools.remove(&name).is_some() || changed;
                    changed = self.deferred_tools.remove(&name).is_some() || changed;
                }
                if changed {
                    self.publish_tools(at, categories, estimate);
                }
            }
            "instructions" => {
                if let Some(files_arr) = data.get("files").and_then(Value::as_array) {
                    let mut files = BTreeMap::new();
                    for item in files_arr {
                        if let Some(obj) = item.as_object()
                            && let (Some(p), Some(c)) = (
                                obj.get("path").and_then(Value::as_str),
                                obj.get("content").and_then(Value::as_str),
                            )
                        {
                            files.insert(p.to_owned(), c.to_owned());
                        }
                    }
                    let text = files
                        .values()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.publish(
                        Category::MemoryFiles,
                        text,
                        "Claude instructions.files (loaded)",
                        at,
                        categories,
                        estimate,
                    );
                }
            }
            "skill_listing" => {
                if let Some(content) = data.get("content").and_then(Value::as_str) {
                    self.publish(
                        Category::Skills,
                        content.to_owned(),
                        "Claude skill_listing.content (injected listing)",
                        at,
                        categories,
                        estimate,
                    );
                }
            }
            "mcp_instructions_delta" => {
                for name in string_list(data.get("removedNames")) {
                    self.instructions.remove(&name);
                }
                if let (Some(added), Some(blocks)) = (
                    data.get("addedNames").and_then(Value::as_array),
                    data.get("addedBlocks").and_then(Value::as_array),
                ) {
                    for (name_v, block_v) in added.iter().zip(blocks.iter()) {
                        if let (Some(name), Some(block)) = (name_v.as_str(), block_v.as_str()) {
                            self.instructions.insert(name.to_owned(), block.to_owned());
                        }
                    }
                }
                let text = self
                    .instructions
                    .values()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                self.publish(
                    Category::McpInstructions,
                    text,
                    "Claude mcp_instructions_delta (loaded)",
                    at,
                    categories,
                    estimate,
                );
            }
            _ => return,
        }

        if let Some(eid) = id {
            self.history_ids.insert(eid.to_owned());
            self.history.push((
                eid.to_owned(),
                SavedAttachment {
                    data: data.clone(),
                    at: at.to_owned(),
                },
            ));
        }
    }
}
