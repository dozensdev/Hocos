//! Automatic tool routing: match a natural-language task to the best tool.
//! Pure keyword/field scoring tuned for speed (no model calls, no allocations
//! beyond token sets).

use crate::json::{obj, Value};
use crate::tool::Tool;
use crate::util::closest;
use std::collections::HashSet;

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "to", "of", "in", "on", "at", "by", "for", "from", "with", "into", "as", "and", "or",
    "is", "are", "be", "do", "does", "i", "me", "my", "we", "you", "your", "it", "this", "that", "can",
    "please", "want", "need", "how", "using", "use", "using", "some", "any", "all", "one", "via", "then",
];

pub fn stem(w: &str) -> String {
    let w = w.to_ascii_lowercase();
    if w.len() > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if w.len() > 5 && w.ends_with("ing") {
        return w[..w.len() - 3].to_string();
    }
    if w.len() > 4 && w.ends_with("ed") {
        return w[..w.len() - 2].to_string();
    }
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        return w[..w.len() - 1].to_string();
    }
    w
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split(|c: char| !c.is_alphanumeric()) {
        if raw.len() < 2 {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if STOPWORDS.contains(&lower.as_str()) {
            continue;
        }
        out.push(stem(&lower));
    }
    out
}

/// Score how well a tool matches the query tokens (higher is better).
pub fn score_tool(tool: &Tool, tokens: &[String], query_lower: &str) -> f64 {
    if tokens.is_empty() {
        return 0.0;
    }
    let name_l = tool.name.to_ascii_lowercase();
    let name_tokens: Vec<String> = name_l
        .split(|c| c == '.' || c == '_')
        .filter(|s| !s.is_empty())
        .map(stem)
        .collect();
    let kw_tokens: HashSet<String> = tool.keywords.iter().flat_map(|k| tokenize(k)).collect();
    let kw_phrases: Vec<String> = tool
        .keywords
        .iter()
        .filter(|k| k.contains(' '))
        .map(|k| k.to_ascii_lowercase())
        .collect();
    let mut doc = String::with_capacity(tool.summary.len() + tool.description.len() + 8);
    doc.push_str(tool.summary);
    doc.push(' ');
    doc.push_str(tool.description);
    let doc_tokens: HashSet<String> = tokenize(&doc).into_iter().collect();
    let param_tokens: HashSet<String> = tool
        .params
        .iter()
        .flat_map(|p| tokenize(p.name))
        .collect();
    let category = stem(tool.category);
    let mut score = 0.0f64;

    for t in tokens {
        let mut best = 0.0f64;
        if name_tokens.contains(t) {
            best = best.max(4.0);
        }
        if kw_tokens.contains(t) {
            best = best.max(3.0);
        }
        if category == *t {
            best = best.max(1.5);
        }
        if doc_tokens.contains(t) {
            best = best.max(1.2);
        }
        if param_tokens.contains(t) {
            best = best.max(0.6);
        }
        if best == 0.0 && t.len() >= 4 {
            if name_tokens.iter().any(|n| n.starts_with(t.as_str()) || t.starts_with(n.as_str())) {
                best = 2.0;
            } else if doc_tokens.iter().any(|n| n.len() >= 4 && n.starts_with(t.as_str())) {
                best = 0.5;
            }
        }
        score += best;
    }
    if tokens.len() > 1 {
        if name_tokens.len() >= 2 {
            let op = &name_tokens[name_tokens.len() - 1];
            if tokens.iter().any(|t| t == op) {
                score += 1.0;
            }
        }
        if query_lower.contains(&name_l) {
            score += 6.0;
        }
    }
    for kp in &kw_phrases {
        if query_lower.contains(kp.as_str()) {
            score += 4.0;
        }
    }
    score
}

/// Extra boosts that map intent words to a tool family.
fn apply_intent_boost(tool: &Tool, q: &str) -> f64 {
    let name = tool.name;
    let cat = tool.category;
    let has = |w: &str| q.contains(w);
    let mut b = 0.0f64;
    if has("convert") && cat == "formats" {
        b += 3.0;
    }
    if has("parse") && cat == "parse" {
        b += 1.5;
    }
    if (has("compress") || has("zip") || has("unzip") || has("tar") || has("gzip") || has("archive")) && cat == "archive" {
        b += 2.0;
    }
    if has("hash") && name.contains("hash") {
        b += 2.0;
    }
    if has("regex") && name.contains("regex") {
        b += 2.0;
    }
    if (has("sql") || has("query")) && (name.contains("sql") || name.ends_with(".query")) {
        b += 2.5;
    }
    if (has("resize") || has("crop") || has("rotate") || has("thumbnail") || has("image")) && cat == "image" {
        b += 2.0;
    }
    if has("pdf") && name.starts_with("pdf.") {
        b += 3.0;
    }
    if (has("docx") || has("word document")) && name.starts_with("docx.") {
        b += 3.0;
    }
    if (has("xlsx") || has("excel") || has("spreadsheet")) && name.starts_with("xlsx.") {
        b += 3.0;
    }
    if (has("pptx") || has("slides") || has("presentation")) && name.starts_with("pptx.") {
        b += 3.0;
    }
    if (has("wav") || has("audio")) && (name.starts_with("audio.") || name.starts_with("wav.")) {
        b += 2.0;
    }
    if has("video") && name.starts_with("video.") {
        b += 2.5;
    }
    if (has("date") || has("time") || has("timezone")) && name.contains("date") {
        b += 2.0;
    }
    if (has("diff") || has("compare")) && name.contains("diff") {
        b += 1.5;
    }
    if (has("base64") || has("encode") || has("decode") || has("hex")) && name.starts_with("encode.") {
        b += 2.0;
    }
    if (has("uuid") || has("random") || has("token") || has("password")) && name.starts_with("crypto.") {
        b += 2.0;
    }
    if (has("http") || has("fetch") || has("download") || has("request")) && cat == "net" {
        b += 1.5;
    }
    if (has("file") || has("directory") || has("folder")) && cat == "files" {
        b += 1.5;
    }
    if (has("json to yaml") || has("yaml to json") || has("to yaml") || has("to toml") || has("to csv") || has("to json")) && name == "formats.convert" {
        b += 4.0;
    }
    b
}

/// Format words we recognize in natural-language tasks.
const FORMAT_WORDS: &[(&str, &str)] = &[
    ("jsonl", "jsonl"),
    ("json5", "json5"),
    ("json", "json"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("toml", "toml"),
    ("xml", "xml"),
    ("csv", "csv"),
    ("tsv", "tsv"),
    ("ini", "ini"),
    ("markdown", "markdown"),
    ("md", "markdown"),
    ("html", "html"),
    ("text", "text"),
    ("txt", "text"),
    ("pdf", "pdf"),
    ("docx", "docx"),
    ("xlsx", "xlsx"),
    ("pptx", "pptx"),
    ("png", "png"),
    ("bmp", "bmp"),
    ("ppm", "ppm"),
    ("wav", "wav"),
];

fn format_mentions(task: &str) -> Vec<(usize, usize, &'static str)> {
    let lower = task.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut found: Vec<(usize, usize, &'static str)> = Vec::new();
    for (word, fmt) in FORMAT_WORDS {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(word) {
            let abs = start + pos;
            let end = abs + word.len();
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                if !found.iter().any(|(s, _, _)| *s == abs) {
                    found.push((abs, end, fmt));
                }
            }
            start = end;
        }
    }
    found.sort_by_key(|(s, _, _)| *s);
    found
}

/// Suggest arguments for the routed tool by extracting formats and quoted text.
pub fn suggested_args(tool: &Tool, task: &str) -> Value {
    let mut pairs: Vec<(String, Value)> = Vec::new();
    let mentions = format_mentions(task);
    if tool.name == "formats.convert" || (tool.find_param("from").is_some() && tool.find_param("to").is_some()) {
        if mentions.len() >= 2 {
            let lower = task.to_ascii_lowercase();
            let split_at = lower
                .rfind(" into ")
                .or_else(|| lower.rfind(" to "))
                .or_else(|| lower.rfind(" as "))
                .map(|p| p + 1)
                .unwrap_or(usize::MAX);
            let (from, to) = if mentions.len() >= 2 {
                let before: Vec<_> = mentions.iter().filter(|(s, _, _)| *s < split_at).collect();
                let after: Vec<_> = mentions.iter().filter(|(s, _, _)| *s >= split_at).collect();
                if split_at != usize::MAX && !before.is_empty() && !after.is_empty() {
                    (before[before.len() - 1].2, after[0].2)
                } else {
                    (mentions[0].2, mentions[1].2)
                }
            } else {
                (mentions[0].2, mentions[0].2)
            };
            if from != to {
                if tool.find_param("from").is_some() {
                    pairs.push(("from".into(), Value::from(from)));
                }
                if tool.find_param("to").is_some() {
                    pairs.push(("to".into(), Value::from(to)));
                }
            }
        }
    }
    // A path-looking token (contains a dot and a known extension) becomes input_path.
    if tool.find_param("input_path").is_some() {
        for raw in task.split_whitespace() {
            let t = raw.trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';' || c == ')' || c == '(');
            if t.contains('.') && !t.contains("..") && !t.starts_with('.') {
                let ext = t.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                if FORMAT_WORDS.iter().any(|(w, _)| *w == ext) {
                    pairs.push(("input_path".into(), Value::from(t)));
                    break;
                }
            }
        }
    }
    Value::obj_owned(pairs)
}

#[derive(Debug)]
pub struct RouteHit<'a> {
    pub tool: &'a Tool,
    pub score: f64,
}

pub fn rank_tools<'a>(tools: &'a [Tool], task: &str) -> Vec<RouteHit<'a>> {
    let tokens = tokenize(task);
    let lower = task.to_ascii_lowercase();
    let mut hits: Vec<RouteHit<'a>> = tools
        .iter()
        .map(|t| {
            let mut s = score_tool(t, &tokens, &lower);
            if s > 0.0 {
                s += apply_intent_boost(t, &lower);
            }
            RouteHit { tool: t, score: s }
        })
        .filter(|h| h.score > 0.0)
        .collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(a.tool.name.cmp(b.tool.name)));
    hits
}

pub fn confidence(score: f64) -> f64 {
    if score <= 0.0 {
        0.0
    } else {
        score / (score + 5.0)
    }
}

pub fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

pub fn route(tools: &[Tool], task: &str, limit: usize) -> Value {
    let hits = rank_tools(tools, task);
    let limit = limit.max(1);
    let best = hits.first();
    let mut alternatives: Vec<Value> = Vec::new();
    for h in hits.iter().take(limit) {
        alternatives.push(obj(vec![
            ("tool", Value::from(h.tool.name)),
            ("score", Value::from(round3(h.score))),
            ("confidence", Value::from(round3(confidence(h.score)))),
            ("summary", Value::from(h.tool.summary)),
        ]));
    }
    match best {
        Some(h) => {
            let suggested = suggested_args(h.tool, task);
            let mut pairs: Vec<(&str, Value)> = vec![
                ("task", Value::from(task)),
                ("tool", Value::from(h.tool.name)),
                ("confidence", Value::from(round3(confidence(h.score)))),
                ("score", Value::from(round3(h.score))),
                ("suggested_args", suggested),
                ("alternatives", Value::Arr(alternatives)),
            ];
            if h.tool.name == "formats.convert" {
                if let Some(Value::Obj(args)) = pairs.iter().find(|(k, _)| *k == "suggested_args").map(|(_, v)| v) {
                    let missing = args.is_empty();
                    if missing {
                        pairs.push((
                            "hint",
                            Value::from("mention the source and target formats, e.g. 'convert JSON to YAML', or pass args explicitly"),
                        ));
                    }
                }
            }
            obj(pairs)
        }
        None => obj(vec![
            ("task", Value::from(task)),
            ("tool", Value::Null),
            ("confidence", Value::from(0.0)),
            ("alternatives", Value::Arr(alternatives)),
            ("hint", Value::from("no tool matched; run tool.list or tool.search to browse available tools")),
        ]),
    }
}

/// Suggest the closest tool name for a not-found error.
pub fn suggest_tool(tools: &[Tool], name: &str) -> Option<String> {
    closest(name, tools.iter().map(|t| t.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Param;

    fn sample() -> Vec<Tool> {
        vec![
            Tool::new("formats.convert", "formats", "Convert data between formats")
                .description("Convert JSON, YAML, TOML, XML, CSV, INI, Markdown, HTML and more")
                .param(Param::string("from", "source format").optional())
                .param(Param::string("to", "target format").optional())
                .keywords(&["convert", "format", "transform", "json to yaml"]),
            Tool::new("files.read", "files", "Read a text file")
                .param(Param::string("path", "file path"))
                .keywords(&["read file", "cat", "open"]),
            Tool::new("data.query", "data", "Run a SQL SELECT query over JSON or CSV rows")
                .param(Param::string("query", "SQL query"))
                .keywords(&["sql", "select", "filter", "query rows"]),
            Tool::new("archive.zip", "archive", "Create or extract ZIP archives")
                .keywords(&["zip", "unzip", "archive", "compress"]),
        ]
    }

    #[test]
    fn routes_natural_language() {
        let tools = sample();
        let r = route(&tools, "convert this json to yaml", 3);
        assert_eq!(r.get_str("tool"), Some("formats.convert"));
        let sa = r.get("suggested_args").unwrap();
        assert_eq!(sa.get_str("from"), Some("json"));
        assert_eq!(sa.get_str("to"), Some("yaml"));
        let r2 = route(&tools, "read the file notes.txt", 3);
        assert_eq!(r2.get_str("tool"), Some("files.read"));
        let r3 = route(&tools, "select rows where age > 3", 3);
        assert_eq!(r3.get_str("tool"), Some("data.query"));
        let r4 = route(&tools, "unzip archive.zip", 3);
        assert_eq!(r4.get_str("tool"), Some("archive.zip"));
    }

    #[test]
    fn format_extraction_prefers_direction() {
        let tools = sample();
        let r = route(&tools, "convert yaml into json", 1);
        let sa = r.get("suggested_args").unwrap();
        assert_eq!(sa.get_str("from"), Some("yaml"));
        assert_eq!(sa.get_str("to"), Some("json"));
    }
}
