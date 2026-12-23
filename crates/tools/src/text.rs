//! Text processing tools: replace, regex, cleanup, case, sorting, stats,
//! diff/compare/merge, slug, entities, markdown cleanup, templates, chunking.

use crate::common::*;
use hocos_codecs::encode::{html_decode, html_encode};
use hocos_codecs::regex::Regex;
use hocos_codecs::textutil as tu;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

fn literal_replace(text: &str, find: &str, replacement: &str, ci: bool, all: bool) -> (String, usize) {
    if find.is_empty() {
        return (text.to_string(), 0);
    }
    if !ci {
        if all {
            let n = text.matches(find).count();
            (text.replace(find, replacement), n)
        } else if let Some(pos) = text.find(find) {
            let mut out = String::with_capacity(text.len());
            out.push_str(&text[..pos]);
            out.push_str(replacement);
            out.push_str(&text[pos + find.len()..]);
            (out, 1)
        } else {
            (text.to_string(), 0)
        }
    } else {
        let lower_text = text.to_lowercase();
        let lower_find = find.to_lowercase();
        if lower_text.len() != text.len() || lower_find.len() != find.len() {
            let pat = escape_regex(find);
            if let Ok(re) = Regex::new_with_flags(&pat, "i") {
                let out = re.replace(text, &replacement.replace('$', "$$"), if all { None } else { Some(1) }).unwrap_or_else(|_| text.to_string());
                let changed = out != text;
                return (out, if changed { 1 } else { 0 });
            }
            return (text.to_string(), 0);
        }
        let mut out = String::with_capacity(text.len());
        let mut count = 0usize;
        let mut i = 0usize;
        let flen = find.len();
        while i < text.len() {
            if i + flen <= text.len() && lower_text.as_bytes()[i..i + flen] == *lower_find.as_bytes() && (all || count == 0) {
                out.push_str(replacement);
                i += flen;
                count += 1;
            } else {
                let Some(ch) = text[i..].chars().next() else { break };
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        (out, count)
    }
}

fn escape_regex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn t_find_replace(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let find = req_str(args, "find")?;
    let replace = req_str(args, "replace")?;
    let all = opt_bool(args, "all", true);
    let ci = opt_bool(args, "case_insensitive", false);
    let use_regex = opt_bool(args, "regex", false);
    let (output, count) = if use_regex {
        let re = Regex::new_with_flags(find, if ci { "i" } else { "" }).map_err(|e| ToolError::invalid_param("find", format!("invalid regex: {}", e)))?;
        let out = re.replace(&input, replace, if all { None } else { Some(1) }).map_err(|e| ToolError::invalid_param("replace", e))?;
        let count = if out == input { 0 } else { re.try_find_all(&input, if all { None } else { Some(1) }).map(|m| m.len()).unwrap_or(1) };
        (out, count)
    } else {
        literal_replace(&input, find, replace, ci, all)
    };
    Ok(obj(vec![
        ("output", Value::from(output)),
        ("replacements", Value::from(count)),
        ("found", Value::Bool(count > 0)),
    ]))
}

fn t_regex(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let pattern = req_str(args, "pattern")?;
    let flags = opt_str(args, "flags").unwrap_or("");
    let mode = opt_str(args, "mode").unwrap_or("extract");
    let re = Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?;
    match mode {
        "replace" => {
            let replacement = req_str(args, "replacement")?;
            let count = args.get_u64("limit").map(|v| v as usize);
            let output = re.replace(&input, replacement, count).map_err(|e| ToolError::invalid_param("replacement", e))?;
            let replacements = re.try_find_all(&input, count).map(|m| m.len()).unwrap_or(0);
            Ok(obj(vec![
                ("mode", Value::from("replace")),
                ("output", Value::from(output)),
                ("replacements", Value::from(replacements)),
            ]))
        }
        "split" => {
            let parts = re.split(&input);
            let count = parts.len();
            Ok(obj(vec![
                ("mode", Value::from("split")),
                ("count", Value::from(count)),
                ("parts", Value::from(parts)),
            ]))
        }
        _ => {
            // match / extract / matches
            let limit = opt_usize(args, "limit", 1000).clamp(1, 10_000);
            let caps = re.try_captures_all(&input, Some(limit)).map_err(|e| ToolError::parse(e))?;
            let named = re.named_groups();
            let mut matches = Vec::new();
            for cap in &caps {
                let (s, e) = cap.groups[0].unwrap_or((0, 0));
                let mut groups = Vec::new();
                for i in 1..cap.len() {
                    if let Some((gs, ge)) = cap.get(i) {
                        let gname = named.iter().find(|(_, idx)| *idx == i).map(|(n, _)| n.clone()).unwrap_or_else(|| i.to_string());
                        groups.push(obj(vec![
                            ("index", Value::from(i)),
                            ("name", Value::from(gname)),
                            ("text", Value::from(&input[gs..ge])),
                            ("start", Value::from(gs)),
                            ("end", Value::from(ge)),
                        ]));
                    }
                }
                matches.push(obj(vec![
                    ("text", Value::from(&input[s..e])),
                    ("start", Value::from(s)),
                    ("end", Value::from(e)),
                    ("groups", Value::Arr(groups)),
                ]));
            }
            let matched = !matches.is_empty();
            let count = matches.len();
            Ok(obj(vec![
                ("mode", Value::from(mode)),
                ("matched", Value::Bool(matched)),
                ("count", Value::from(count)),
                ("matches", Value::Arr(matches)),
            ]))
        }
    }
}

fn t_cleanup(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let normalize_newlines = opt_bool(args, "normalize_newlines", true);
    let collapse_spaces = opt_bool(args, "collapse_spaces", true);
    let trim_lines = opt_bool(args, "trim_lines", true);
    let remove_empty_lines = opt_bool(args, "remove_empty_lines", false);
    let mut text = if normalize_newlines { input.replace("\r\n", "\n").replace('\r', "\n") } else { input.clone() };
    let mut out_lines = Vec::new();
    for line in text.split('\n') {
        let mut l = line.to_string();
        if collapse_spaces && !trim_lines && !l.trim_start().starts_with("    ") {
            // handled below
        }
        let mut cleaned = if collapse_spaces {
            let mut s = String::with_capacity(l.len());
            let mut prev_space = false;
            for c in l.chars() {
                if c == ' ' || c == '\t' {
                    if !prev_space {
                        s.push(' ');
                    }
                    prev_space = true;
                } else {
                    s.push(c);
                    prev_space = false;
                }
            }
            s
        } else {
            l.clone()
        };
        if trim_lines {
            cleaned = cleaned.trim().to_string();
        } else if collapse_spaces {
            cleaned = l.split_whitespace().collect::<Vec<_>>().join(" ");
            l.clear();
        }
        out_lines.push(cleaned);
    }
    if remove_empty_lines {
        out_lines.retain(|l| !l.trim().is_empty());
    }
    text = out_lines.join("\n");
    Ok(obj(vec![
        ("output", Value::from(text)),
        ("bytes_before", Value::from(input.len())),
    ]))
}

fn t_whitespace(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mode = opt_str(args, "mode").unwrap_or("normalize");
    let tab_width = opt_usize(args, "tab_width", 4).clamp(1, 16);
    let out = match mode {
        "normalize" => input.split_whitespace().collect::<Vec<_>>().join(" "),
        "trim_lines" => input.lines().map(|l| l.trim()).collect::<Vec<_>>().join("\n"),
        "tabs_to_spaces" => input.replace('\t', &" ".repeat(tab_width)),
        "remove_all" => input.chars().filter(|c| !c.is_whitespace()).collect(),
        other => return Err(ToolError::invalid_param("mode", format!("unknown mode '{}'", other)).with_hint("use normalize, trim_lines, tabs_to_spaces or remove_all")),
    };
    Ok(obj(vec![("mode", Value::from(mode)), ("output", Value::from(out))]))
}

fn t_normalize(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mode = opt_str(args, "mode").unwrap_or("zero_width");
    let out = tu::normalize_text(&input, mode).map_err(|e| ToolError::invalid_param("mode", e))?;
    Ok(obj(vec![("mode", Value::from(mode)), ("output", Value::from(out))]))
}

fn t_case(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mode = req_str(args, "mode")?;
    let out = tu::apply_case(&input, mode).map_err(|e| ToolError::invalid_param("mode", e))?;
    Ok(obj(vec![("mode", Value::from(mode)), ("output", Value::from(out))]))
}

fn t_sort_lines(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let reverse = opt_bool(args, "reverse", false);
    let unique = opt_bool(args, "unique", false);
    let ci = opt_bool(args, "case_insensitive", false);
    let numeric = opt_bool(args, "numeric", false);
    let trim = opt_bool(args, "trim", false);
    let mut lines: Vec<String> = input.lines().map(|l| if trim { l.trim().to_string() } else { l.to_string() }).collect();
    if numeric {
        lines.sort_by(|a, b| {
            let pa = a.trim().parse::<f64>();
            let pb = b.trim().parse::<f64>();
            match (pa, pb) {
                (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                (Err(_), Err(_)) => a.cmp(b),
            }
        });
    } else if ci {
        lines.sort_by_key(|l| l.to_lowercase());
    } else {
        lines.sort();
    }
    if unique {
        let mut seen = std::collections::HashSet::new();
        lines.retain(|l| seen.insert(if ci { l.to_lowercase() } else { l.clone() }));
    }
    if reverse {
        lines.reverse();
    }
    let count = lines.len();
    let mut out = lines.join("\n");
    if !out.is_empty() && input.ends_with('\n') {
        out.push('\n');
    }
    Ok(obj(vec![("output", Value::from(out)), ("count", Value::from(count))]))
}

fn t_dedupe_lines(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let ci = opt_bool(args, "case_insensitive", false);
    let keep = opt_str(args, "keep").unwrap_or("first");
    let trim = opt_bool(args, "trim", false);
    let lines: Vec<String> = input.lines().map(|l| if trim { l.trim().to_string() } else { l.to_string() }).collect();
    let key = |l: &str| if ci { l.to_lowercase() } else { l.to_string() };
    let out_lines: Vec<String> = if keep == "last" {
        let mut seen = std::collections::HashSet::new();
        let mut rev = Vec::new();
        for l in lines.iter().rev() {
            if seen.insert(key(l)) {
                rev.push(l.clone());
            }
        }
        rev.reverse();
        rev
    } else {
        let mut seen = std::collections::HashSet::new();
        lines.iter().filter(|l| seen.insert(key(l))).cloned().collect()
    };
    let removed = lines.len() - out_lines.len();
    let count = out_lines.len();
    let mut out = out_lines.join("\n");
    if !out.is_empty() && input.ends_with('\n') {
        out.push('\n');
    }
    Ok(obj(vec![
        ("output", Value::from(out)),
        ("count", Value::from(count)),
        ("removed", Value::from(removed)),
    ]))
}

fn t_stats(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    Ok(tu::word_counts(&input))
}

fn t_char_count(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let top = opt_usize(args, "top", 0);
    let chars: Vec<char> = input.chars().collect();
    let without_spaces = chars.iter().filter(|c| !c.is_whitespace()).count();
    let mut pairs = vec![
        ("characters", Value::from(chars.len())),
        ("without_spaces", Value::from(without_spaces)),
        ("bytes", Value::from(input.len())),
        ("lines", Value::from(input.lines().count())),
    ];
    if top > 0 {
        let mut freq: std::collections::HashMap<char, usize> = std::collections::HashMap::new();
        for c in &chars {
            *freq.entry(*c).or_insert(0) += 1;
        }
        let mut v: Vec<(char, usize)> = freq.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let list: Vec<Value> = v.into_iter().take(top).map(|(c, n)| obj(vec![("char", Value::from(c.to_string())), ("count", Value::from(n))])).collect();
        pairs.push(("frequent", Value::Arr(list)));
    }
    Ok(obj(pairs))
}

fn t_word_count(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let words = tu::count_words(&input);
    Ok(obj(vec![
        ("words", Value::from(words)),
        ("unique_words", Value::from({
            let mut set = std::collections::HashSet::new();
            for w in input.split_whitespace() {
                let clean: String = w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
                if !clean.is_empty() {
                    set.insert(clean);
                }
            }
            set.len()
        })),
        ("reading_time_minutes", Value::from(((words as f64 / 200.0) * 10.0).round() / 10.0)),
    ]))
}

fn t_sentences(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let list = tu::sentences(&input);
    let count = list.len();
    Ok(obj(vec![("count", Value::from(count)), ("sentences", Value::from(list))]))
}

fn t_paragraphs(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let list = tu::paragraphs(&input);
    let count = list.len();
    Ok(obj(vec![("count", Value::from(count)), ("paragraphs", Value::from(list))]))
}

fn t_compare(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = text_field(ctx, args, "a")?;
    let b = text_field(ctx, args, "b")?;
    let jac = tu::jaccard(&a, &b);
    let dist = tu::levenshtein(&a, &b);
    let max_len = a.chars().count().max(b.chars().count());
    let sim = if max_len == 0 { 1.0 } else { 1.0 - dist as f64 / max_len as f64 };
    Ok(obj(vec![
        ("equal", Value::Bool(a == b)),
        ("jaccard", Value::from((jac * 10000.0).round() / 10000.0)),
        ("levenshtein", Value::from(dist)),
        ("edit_similarity", Value::from((sim * 10000.0).round() / 10000.0)),
        ("words_a", Value::from(tu::count_words(&a))),
        ("words_b", Value::from(tu::count_words(&b))),
        ("chars_a", Value::from(a.chars().count())),
        ("chars_b", Value::from(b.chars().count())),
    ]))
}

fn t_diff(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = text_field(ctx, args, "a")?;
    let b = text_field(ctx, args, "b")?;
    let context = opt_usize(args, "context", 3);
    let d = hocos_codecs::diff::diff_text(&a, &b, context);
    Ok(obj(vec![
        ("equal", Value::Bool(d.unified.is_empty())),
        ("additions", Value::from(d.additions)),
        ("deletions", Value::from(d.deletions)),
        ("similarity", Value::from((d.similarity * 10000.0).round() / 10000.0)),
        ("unified", Value::from(d.unified)),
        (
            "ops",
            Value::Arr(d.ops.iter().map(|o| obj(vec![("op", Value::from(o.tag())), ("text", Value::from(o.text()))])).collect()),
        ),
    ]))
}

fn t_merge(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = text_field(ctx, args, "a")?;
    let b = text_field(ctx, args, "b")?;
    let strategy = opt_str(args, "strategy").unwrap_or("union");
    let al: Vec<&str> = a.lines().collect();
    let bl: Vec<&str> = b.lines().collect();
    let out: Vec<String> = match strategy {
        "union" => {
            let mut seen = std::collections::HashSet::new();
            let mut v = Vec::new();
            for l in al.iter().chain(bl.iter()) {
                if seen.insert(*l) {
                    v.push(l.to_string());
                }
            }
            v
        }
        "intersection" => {
            let setb: std::collections::HashSet<&str> = bl.iter().copied().collect();
            let mut seen = std::collections::HashSet::new();
            al.iter().filter(|l| setb.contains(*l) && seen.insert(**l)).map(|l| l.to_string()).collect()
        }
        "ours_then_theirs" => al.iter().chain(bl.iter()).map(|l| l.to_string()).collect(),
        other => {
            return Err(ToolError::invalid_param("strategy", format!("unknown strategy '{}'", other)).with_hint("use union, intersection or ours_then_theirs"))
        }
    };
    let count = out.len();
    let mut text = out.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    Ok(obj(vec![
        ("strategy", Value::from(strategy)),
        ("count", Value::from(count)),
        ("output", Value::from(text)),
    ]))
}

fn t_slug(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let sep = opt_str(args, "separator").unwrap_or("-");
    let slug = slugify(input);
    let slug = if sep == "-" { slug } else { slug.replace('-', sep) };
    Ok(obj(vec![("slug", Value::from(slug))]))
}

fn t_html_entities(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let mode = opt_str(args, "mode").unwrap_or("encode");
    let out = match mode {
        "encode" => html_encode(input, opt_bool(args, "all_non_ascii", false)),
        "decode" => html_decode(input),
        other => return Err(ToolError::invalid_param("mode", format!("unknown mode '{}'", other)).with_hint("use encode or decode")),
    };
    Ok(obj(vec![("mode", Value::from(mode)), ("output", Value::from(out))]))
}

fn t_markdown_cleanup(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let out = hocos_codecs::markdown::cleanup(&input);
    Ok(obj(vec![("output", Value::from(out))]))
}

fn t_template(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let template = req_str(args, "template")?;
    let data = match args.get("data") {
        Some(Value::Str(s)) => hocos_core::json::parse(s).map_err(|e| ToolError::invalid_param("data", format!("data is a string but not valid JSON: {}", e)))?,
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let output = tu::render_template(template, &data).map_err(|e| ToolError::invalid_param("template", e))?;
    Ok(obj(vec![("output", Value::from(output))]))
}

fn t_truncate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let max_chars = req_i64(args, "max_chars")?.max(1) as usize;
    let suffix = opt_str(args, "suffix").unwrap_or("...");
    let output = tu::truncate(&input, max_chars, suffix);
    let truncated = output != input;
    Ok(obj(vec![
        ("output", Value::from(output)),
        ("truncated", Value::Bool(truncated)),
        ("original_chars", Value::from(input.chars().count())),
    ]))
}

fn t_chunk(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let size = opt_usize(args, "chunk_size", 1000).clamp(1, 1_000_000);
    let overlap = opt_usize(args, "overlap", 100);
    if overlap >= size {
        return Err(ToolError::invalid_param("overlap", "overlap must be smaller than chunk_size"));
    }
    let chunks = tu::chunk_text(&input, size, overlap);
    let count = chunks.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("chunk_size", Value::from(size)),
        ("overlap", Value::from(overlap)),
        ("chunks", Value::from(chunks)),
    ]))
}

fn t_wrap(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let width = opt_usize(args, "width", 80).clamp(4, 10_000);
    let output = tu::wrap_text(&input, width);
    let lines = output.lines().count();
    Ok(obj(vec![("output", Value::from(output)), ("lines", Value::from(lines)), ("width", Value::from(width))]))
}

fn t_extract(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let kind = opt_str(args, "type").unwrap_or("emails");
    let items: Vec<String> = match kind {
        "emails" | "email" => tu::extract_emails(&input),
        "urls" | "url" | "links" => tu::extract_urls(&input),
        "ips" | "ip" => tu::extract_ips(&input),
        other => {
            return Err(ToolError::invalid_param("type", format!("unknown extraction type '{}'", other)).with_hint("use emails, urls or ips"))
        }
    };
    let count = items.len();
    Ok(obj(vec![("type", Value::from(kind)), ("count", Value::from(count)), ("items", Value::from(items))]))
}

fn t_number_lines(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let start = opt_i64(args, "start", 1);
    let sep = opt_str(args, "separator").unwrap_or(". ");
    let mut out = String::new();
    let mut count = 0usize;
    for (i, line) in input.lines().enumerate() {
        out.push_str(&(start + i as i64).to_string());
        out.push_str(sep);
        out.push_str(line);
        out.push('\n');
        count += 1;
    }
    Ok(obj(vec![("output", Value::from(out)), ("lines", Value::from(count))]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("text.find_replace", "text", "Find and replace text (literal or regex, case-insensitive optional)")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("find", "text or regex to find"))
            .param(Param::string("replace", "replacement text"))
            .param(Param::boolean("all", "replace all occurrences (false = first only)").default(true))
            .param(Param::boolean("case_insensitive", "ignore case").default(false))
            .param(Param::boolean("regex", "treat find as a regular expression").default(false))
            .permission(Permission::Read)
            .keywords(&["replace", "find and replace", "substitute", "sub", "swap"])
            .returns("{output, replacements, found}")
            .handler(t_find_replace),
        Tool::new("text.regex", "text", "Regex match, extract, replace or split")
            .description("Modes: extract/match (returns matches with groups and byte offsets), replace (returns output and replacement count), split (returns parts). Flags: i m s x.")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("pattern", "regular expression"))
            .param(Param::string("flags", "regex flags: i, m, s, x").default(""))
            .param(Param::string("mode", "extract, match, replace or split").values(&["extract", "match", "replace", "split"]).default("extract"))
            .param(Param::string("replacement", "replacement for mode=replace ($1, ${name})").optional())
            .param(Param::integer("limit", "maximum matches (or replacements for replace)").optional().min(1.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["regex", "regexp", "match", "extract", "capture", "split"])
            .returns("mode-dependent: {matched, matches} | {output, replacements} | {parts}")
            .handler(t_regex),
        Tool::new("text.cleanup", "text", "Clean up text: collapse spaces, trim lines, normalize newlines, drop empty lines")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::boolean("normalize_newlines", "convert CRLF/CR to LF").default(true))
            .param(Param::boolean("collapse_spaces", "collapse runs of spaces/tabs").default(true))
            .param(Param::boolean("trim_lines", "trim whitespace around each line").default(true))
            .param(Param::boolean("remove_empty_lines", "drop empty lines").default(false))
            .permission(Permission::Read)
            .keywords(&["cleanup", "clean text", "tidy", "collapse spaces", "trim"])
            .returns("{output, bytes_before}")
            .handler(t_cleanup),
        Tool::new("text.whitespace", "text", "Whitespace operations: normalize, trim lines, tabs to spaces, remove all")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("mode", "normalize, trim_lines, tabs_to_spaces or remove_all").values(&["normalize", "trim_lines", "tabs_to_spaces", "remove_all"]).default("normalize"))
            .param(Param::integer("tab_width", "spaces per tab for tabs_to_spaces").default(4).min(1.0).max(16.0))
            .permission(Permission::Read)
            .keywords(&["whitespace", "spaces", "tabs", "trim", "normalize spaces"])
            .returns("{mode, output}")
            .handler(t_whitespace),
        Tool::new("text.normalize", "text", "Practical text normalization (zero-width cleanup, full-width -> ASCII, accent folding)")
            .description("Modes: zero_width (remove zero-width chars, normalize curly quotes/dashes/NBSP), nfkc (full-width ASCII to ASCII), ascii (fold Latin accents to ASCII), whitespace (collapse), strip_control. Not a full Unicode UAX #15 implementation.")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("mode", "zero_width, nfkc, ascii, whitespace or strip_control").values(&["zero_width", "nfkc", "ascii", "whitespace", "strip_control"]).default("zero_width"))
            .permission(Permission::Read)
            .keywords(&["unicode", "normalize", "nfkc", "accents", "zero width"])
            .returns("{mode, output}")
            .handler(t_normalize),
        Tool::new("text.case", "text", "Convert text case (upper, lower, title, sentence, snake, kebab, camel, pascal, constant, toggle)")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("mode", "case mode").values(&["upper", "lower", "title", "sentence", "snake", "kebab", "camel", "pascal", "constant", "toggle"]))
            .permission(Permission::Read)
            .keywords(&["case", "uppercase", "lowercase", "title case", "camel case", "snake case", "kebab"])
            .returns("{mode, output}")
            .handler(t_case),
        Tool::new("text.sort_lines", "text", "Sort lines (alphabetical or numeric, unique, reverse)")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::boolean("reverse", "reverse order").default(false))
            .param(Param::boolean("unique", "remove duplicate lines").default(false))
            .param(Param::boolean("case_insensitive", "ignore case when sorting").default(false))
            .param(Param::boolean("numeric", "sort numeric values").default(false))
            .param(Param::boolean("trim", "trim each line before sorting").default(false))
            .permission(Permission::Read)
            .keywords(&["sort", "sort lines", "order", "alphabetical", "numeric sort"])
            .returns("{output, count}")
            .handler(t_sort_lines),
        Tool::new("text.dedupe_lines", "text", "Remove duplicate lines (keep first or last)")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::boolean("case_insensitive", "compare lines ignoring case").default(false))
            .param(Param::string("keep", "keep first or last occurrence").values(&["first", "last"]).default("first"))
            .param(Param::boolean("trim", "trim lines before comparing").default(false))
            .permission(Permission::Read)
            .keywords(&["dedupe", "unique lines", "remove duplicates", "uniq"])
            .returns("{output, count, removed}")
            .handler(t_dedupe_lines),
        Tool::new("text.stats", "text", "Text statistics: words, characters, lines, sentences, paragraphs, reading time")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .permission(Permission::Read)
            .keywords(&["stats", "word count", "character count", "statistics", "counts"])
            .returns("{words, characters, characters_no_spaces, lines, sentences, paragraphs, reading_time_minutes}")
            .handler(t_stats),
        Tool::new("text.char_count", "text", "Count characters, optionally with character frequencies")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::integer("top", "return the N most frequent characters").default(0).min(0.0).max(1000.0))
            .permission(Permission::Read)
            .keywords(&["char count", "characters", "frequency", "letters"])
            .returns("{characters, without_spaces, bytes, lines, frequent?}")
            .handler(t_char_count),
        Tool::new("text.word_count", "text", "Count words, unique words and reading time")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .permission(Permission::Read)
            .keywords(&["word count", "words", "reading time"])
            .returns("{words, unique_words, reading_time_minutes}")
            .handler(t_word_count),
        Tool::new("text.sentences", "text", "Split text into sentences")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sentences", "split sentences"])
            .returns("{count, sentences}")
            .handler(t_sentences),
        Tool::new("text.paragraphs", "text", "Split text into paragraphs")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .permission(Permission::Read)
            .keywords(&["paragraphs", "split paragraphs"])
            .returns("{count, paragraphs}")
            .handler(t_paragraphs),
        Tool::new("text.compare", "text", "Compare two texts (similarity, Levenshtein distance)")
            .param(Param::string("a", "first text, or path with a_path").optional())
            .param(Param::string("a_path", "file containing the first text").optional())
            .param(Param::string("b", "second text, or path with b_path").optional())
            .param(Param::string("b_path", "file containing the second text").optional())
            .permission(Permission::Read)
            .keywords(&["compare text", "similarity", "levenshtein", "how similar"])
            .returns("{equal, jaccard, levenshtein, edit_similarity, words_a, words_b}")
            .handler(t_compare),
        Tool::new("text.diff", "text", "Diff two texts (unified diff, statistics)")
            .param(Param::string("a", "first text, or path with a_path").optional())
            .param(Param::string("a_path", "file containing the first text").optional())
            .param(Param::string("b", "second text, or path with b_path").optional())
            .param(Param::string("b_path", "file containing the second text").optional())
            .param(Param::integer("context", "context lines around changes").default(3).min(0.0).max(50.0))
            .permission(Permission::Read)
            .keywords(&["diff", "text diff", "unified diff", "changes"])
            .returns("{equal, additions, deletions, similarity, unified, ops}")
            .handler(t_diff),
        Tool::new("text.merge", "text", "Merge two texts line-wise (union, intersection, concatenation)")
            .param(Param::string("a", "first text, or path with a_path").optional())
            .param(Param::string("a_path", "file containing the first text").optional())
            .param(Param::string("b", "second text, or path with b_path").optional())
            .param(Param::string("b_path", "file containing the second text").optional())
            .param(Param::string("strategy", "union, intersection or ours_then_theirs").values(&["union", "intersection", "ours_then_theirs"]).default("union"))
            .permission(Permission::Read)
            .keywords(&["merge text", "combine lines", "union", "intersection"])
            .returns("{strategy, count, output}")
            .handler(t_merge),
        Tool::new("text.slug", "text", "Generate a URL-friendly slug from text")
            .param(Param::string("input", "text to slugify"))
            .param(Param::string("separator", "word separator").default("-"))
            .permission(Permission::Read)
            .keywords(&["slug", "slugify", "url friendly", "permalink"])
            .returns("{slug}")
            .handler(t_slug),
        Tool::new("text.html_entities", "text", "Encode or decode HTML entities")
            .param(Param::string("input", "input text"))
            .param(Param::string("mode", "encode or decode").values(&["encode", "decode"]).default("encode"))
            .param(Param::boolean("all_non_ascii", "encode non-ASCII characters as numeric entities").default(false))
            .permission(Permission::Read)
            .keywords(&["html entities", "escape html", "unescape", "html encode"])
            .returns("{mode, output}")
            .handler(t_html_entities),
        Tool::new("text.markdown_cleanup", "text", "Tidy Markdown (line endings, trailing whitespace, blank lines)")
            .param(Param::any("input", "Markdown text").optional())
            .param(Param::string("input_path", "read Markdown from a file").optional())
            .permission(Permission::Read)
            .keywords(&["markdown", "cleanup", "format markdown", "tidy"])
            .returns("{output}")
            .handler(t_markdown_cleanup),
        Tool::new("text.template", "text", "Render a template with {{variables}}, {{#if}}, {{#each}} and filters")
            .description("Tags: {{path}}, {{path|upper|lower|trim|json|length}}, {{#if path}}...{{else}}...{{/if}}, {{#each list}}...{{/each}} with {{this}}, {{@index}} and item fields.")
            .param(Param::string("template", "template text"))
            .param(Param::any("data", "JSON object/array (or a JSON string) with values"))
            .permission(Permission::Read)
            .keywords(&["template", "render", "mustache", "interpolate", "fill in"])
            .returns("{output}")
            .handler(t_template),
        Tool::new("text.truncate", "text", "Truncate text to a maximum number of characters (word-aware)")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::integer("max_chars", "maximum characters to keep").min(1.0))
            .param(Param::string("suffix", "suffix appended when truncated").default("..."))
            .permission(Permission::Read)
            .keywords(&["truncate", "shorten", "cut", "limit text"])
            .returns("{output, truncated, original_chars}")
            .handler(t_truncate),
        Tool::new("text.chunk", "text", "Split long text into overlapping chunks for embeddings or summaries")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::integer("chunk_size", "maximum characters per chunk").default(1000).min(1.0).max(1000000.0))
            .param(Param::integer("overlap", "overlap in characters").default(100).min(0.0))
            .permission(Permission::Read)
            .keywords(&["chunk", "split text", "embeddings", "chunks", "rag"])
            .returns("{count, chunk_size, overlap, chunks}")
            .handler(t_chunk),
        Tool::new("text.wrap", "text", "Wrap text to a maximum line width")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::integer("width", "line width in characters").default(80).min(4.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["wrap", "reflow", "line width", "format paragraph"])
            .returns("{output, lines, width}")
            .handler(t_wrap),
        Tool::new("text.extract", "text", "Extract emails, URLs or IP addresses from text")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("type", "emails, urls or ips").values(&["emails", "urls", "ips"]).default("emails"))
            .permission(Permission::Read)
            .keywords(&["extract", "emails", "urls", "links", "ips", "find emails"])
            .returns("{type, count, items}")
            .handler(t_extract),
        Tool::new("text.number_lines", "text", "Prefix each line with a number")
            .param(Param::any("input", "input text").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::integer("start", "first line number").default(1))
            .param(Param::string("separator", "text between number and line").default(". "))
            .permission(Permission::Read)
            .keywords(&["number lines", "add line numbers", "prefix"])
            .returns("{output, lines}")
            .handler(t_number_lines),
    ]
}
