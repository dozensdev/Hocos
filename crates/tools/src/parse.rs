//! Parsers: structured data, web documents, URLs, headers, cookies, feeds,
//! SQL, Markdown, regex, dates, semver and IP addresses.

use crate::common::*;
use hocos_codecs::xml::{self, Element};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

fn depth_of(v: &Value) -> usize {
    match v {
        Value::Arr(a) => 1 + a.iter().map(depth_of).max().unwrap_or(0),
        Value::Obj(o) => 1 + o.iter().map(|(_, x)| depth_of(x)).max().unwrap_or(0),
        _ => 0,
    }
}

fn t_json(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let v = hocos_core::json::parse(&text).map_err(|e| ToolError::parse(format!("invalid JSON: {}", e)))?;
    let (size, keys) = match &v {
        Value::Arr(a) => (a.len(), None),
        Value::Obj(o) => (o.len(), Some(o.len())),
        _ => (0, None),
    };
    let d = depth_of(&v);
    let mut pairs = vec![
        ("valid", Value::Bool(true)),
        ("type", Value::from(v.type_name())),
        ("value", v),
        ("bytes", Value::from(text.len())),
        ("max_depth", Value::from(d)),
    ];
    if let Some(k) = keys {
        pairs.push(("keys", Value::from(k)));
    } else {
        pairs.push(("items", Value::from(size)));
    }
    Ok(obj(pairs))
}

fn t_json5(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let v = hocos_codecs::json5::parse(&text).map_err(|e| ToolError::parse(format!("invalid JSON5: {}", e)))?;
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("type", Value::from(v.type_name())),
        ("value", v),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_jsonl(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let values = hocos_core::json::parse_jsonl(&text).map_err(|(line, e)| ToolError::parse(format!("invalid JSONL at line {}: {}", line, e)))?;
    let count = values.len();
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("count", Value::from(count)),
        ("values", Value::Arr(values)),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_yaml(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let docs = hocos_codecs::yaml::parse_all(&text).map_err(|e| ToolError::parse(format!("invalid YAML: {}", e)))?;
    let count = docs.len();
    let first = docs.first().cloned().unwrap_or(Value::Null);
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("count", Value::from(count)),
        ("value", first),
        ("documents", Value::Arr(docs)),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_toml(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let v = hocos_codecs::toml::parse(&text).map_err(|e| ToolError::parse(format!("invalid TOML: {}", e)))?;
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("type", Value::from(v.type_name())),
        ("value", v),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_xml(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let doc = hocos_codecs::xml::parse(&text).map_err(|e| ToolError::parse(format!("invalid XML: {}", e)))?;
    let mut count = 0usize;
    fn count_el(e: &Element, n: &mut usize) {
        *n += 1;
        for c in e.child_elements() {
            count_el(c, n);
        }
    }
    count_el(&doc.root, &mut count);
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("root", Value::from(doc.root.name.as_str())),
        ("value", hocos_codecs::xml::element_to_value(&doc.root)),
        ("elements", Value::from(count)),
        ("has_prolog", Value::Bool(doc.prolog.is_some())),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_csv(ctx: &mut Ctx, args: &Value, tsv: bool) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let delim = if tsv {
        '\t'
    } else {
        opt_str(args, "delimiter").and_then(|d| d.chars().next()).unwrap_or(',')
    };
    if delim as u32 > 127 {
        return Err(ToolError::invalid_param("delimiter", "delimiter must be a single ASCII character"));
    }
    let rows = hocos_codecs::csv_ini::parse_rows(&text, delim as u8).map_err(|e| ToolError::parse(format!("invalid CSV: {}", e)))?;
    let header = opt_bool(args, "header", true);
    let infer = opt_bool(args, "infer_types", true);
    let columns: Vec<Value> = if header {
        rows.first().map(|r| r.iter().enumerate().map(|(i, c)| Value::from(if c.trim().is_empty() { format!("column_{}", i + 1) } else { c.trim().to_string() })).collect()).unwrap_or_default()
    } else {
        Vec::new()
    };
    let value = hocos_codecs::csv_ini::rows_to_value(&rows, header, infer);
    let row_count = rows.len().saturating_sub(if header { 1 } else { 0 });
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("delimiter", Value::from(delim.to_string())),
        ("row_count", Value::from(row_count)),
        ("columns", Value::Arr(columns)),
        ("rows", value),
    ]))
}

fn t_ini(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let v = hocos_codecs::csv_ini::ini_parse(&text).map_err(|e| ToolError::parse(format!("invalid INI: {}", e)))?;
    Ok(obj(vec![("valid", Value::Bool(true)), ("value", v), ("bytes", Value::from(text.len()))]))
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn child<'a>(el: &'a Element, name: &str) -> Option<&'a Element> {
    el.child_elements().find(|c| local(&c.name) == name)
}

fn children<'a>(el: &'a Element, name: &'a str) -> Vec<&'a Element> {
    el.child_elements().filter(|c| local(&c.name) == name).collect()
}

fn child_text(el: &Element, name: &str) -> Option<String> {
    child(el, name).map(|c| c.text_content().trim().to_string()).filter(|s| !s.is_empty())
}

fn t_html(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let root = hocos_codecs::html::parse(&text);
    let meta = hocos_codecs::html::extract_meta(&root);
    let links = hocos_codecs::html::extract_links(&root);
    let mut headings = Vec::new();
    fn walk(el: &Element, out: &mut Vec<Value>) {
        if el.name.len() == 2 && el.name.starts_with('h') && matches!(el.name.as_bytes()[1], b'1'..=b'6') {
            let text = el.text_content().split_whitespace().collect::<Vec<_>>().join(" ");
            out.push(obj(vec![
                ("level", Value::from(el.name.as_bytes()[1] - b'0')),
                ("text", Value::from(text)),
            ]));
        }
        for c in el.child_elements() {
            walk(c, out);
        }
    }
    walk(&root, &mut headings);
    let plain = hocos_codecs::html::to_plain_text(&root);
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("meta", meta),
        ("links", Value::Arr(links)),
        ("headings", Value::Arr(headings)),
        ("text", Value::from(plain)),
        ("bytes", Value::from(text.len())),
    ]))
}

fn t_url(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "input")?.trim();
    let u = hocos_codecs::url::Url::parse(input).map_err(|e| ToolError::parse(format!("invalid URL: {}", e)).with_param("input"))?;
    Ok(u.to_value())
}

fn t_query(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let pairs = hocos_codecs::url::parse_query(input);
    let params: Vec<Value> = pairs
        .iter()
        .map(|(k, v)| obj(vec![("key", Value::from(k.as_str())), ("value", Value::from(v.as_str()))]))
        .collect();
    Ok(obj(vec![("count", Value::from(params.len())), ("params", Value::Arr(params))]))
}

fn t_headers(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let headers = hocos_codecs::url::parse_headers(&text).map_err(|e| ToolError::parse(format!("invalid headers: {}", e)))?;
    let list: Vec<Value> = headers
        .iter()
        .map(|(k, v)| obj(vec![("name", Value::from(k.as_str())), ("value", Value::from(v.as_str()))]))
        .collect();
    let map: Vec<(String, Value)> = {
        let mut m: Vec<(String, Value)> = Vec::new();
        for (k, v) in &headers {
            let key = k.to_ascii_lowercase();
            if !m.iter().any(|(ek, _)| *ek == key) {
                m.push((key, Value::from(v.as_str())));
            }
        }
        m
    };
    Ok(obj(vec![
        ("count", Value::from(list.len())),
        ("headers", Value::Arr(list)),
        ("map", Value::Obj(map)),
    ]))
}

fn t_cookies(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let cookies = hocos_codecs::url::parse_cookies(input);
    let list: Vec<Value> = cookies
        .iter()
        .map(|(k, v)| obj(vec![("name", Value::from(k.as_str())), ("value", Value::from(v.as_str()))]))
        .collect();
    Ok(obj(vec![("count", Value::from(list.len())), ("cookies", Value::Arr(list))]))
}

fn t_set_cookie(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    Ok(hocos_codecs::url::parse_set_cookie(input))
}

fn t_sitemap(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    parse_sitemap_text(&text)
}

pub(crate) fn parse_sitemap_text(text: &str) -> Result<Value, ToolError> {
    let doc = xml::parse(text).map_err(|e| ToolError::parse(format!("invalid sitemap XML: {}", e)))?;
    let root_local = local(&doc.root.name).to_string();
    let mut urls = Vec::new();
    let mut sitemaps = Vec::new();
    for u in children(&doc.root, "url") {
        let mut pairs = Vec::new();
        if let Some(loc) = child_text(u, "loc") {
            pairs.push(("loc", Value::from(loc)));
        }
        if let Some(v) = child_text(u, "lastmod") {
            pairs.push(("lastmod", Value::from(v)));
        }
        if let Some(v) = child_text(u, "changefreq") {
            pairs.push(("changefreq", Value::from(v)));
        }
        if let Some(v) = child_text(u, "priority") {
            pairs.push(("priority", Value::from(v)));
        }
        urls.push(Value::obj_owned(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
    }
    for s in children(&doc.root, "sitemap") {
        if let Some(loc) = child_text(s, "loc") {
            sitemaps.push(obj(vec![("loc", Value::from(loc)), ("lastmod", Value::from(child_text(s, "lastmod").unwrap_or_default()))]));
        }
    }
    let kind = if root_local == "sitemapindex" { "sitemapindex" } else { "urlset" };
    Ok(obj(vec![
        ("type", Value::from(kind)),
        ("count", Value::from(urls.len())),
        ("urls", Value::Arr(urls)),
        ("sitemaps", Value::Arr(sitemaps)),
    ]))
}

fn atom_link(entry: &Element) -> Option<String> {
    let links = children(entry, "link");
    for l in &links {
        let rel = l.attrs.iter().find(|(k, _)| local(k) == "rel").map(|(_, v)| v.as_str()).unwrap_or("alternate");
        if rel == "alternate" {
            if let Some(href) = l.attrs.iter().find(|(k, _)| local(k) == "href").map(|(_, v)| v.clone()) {
                return Some(href);
            }
        }
    }
    links.first().and_then(|l| l.attrs.iter().find(|(k, _)| local(k) == "href").map(|(_, v)| v.clone()))
}

fn t_rss(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let doc = xml::parse(&text).map_err(|e| ToolError::parse(format!("invalid feed XML: {}", e)))?;
    let root_local = local(&doc.root.name).to_string();
    if root_local == "rss" {
        let channel = child(&doc.root, "channel").ok_or_else(|| ToolError::parse("RSS feed has no <channel>"))?;
        let mut items = Vec::new();
        for it in children(channel, "item") {
            let mut pairs = Vec::new();
            if let Some(v) = child_text(it, "title") {
                pairs.push(("title", Value::from(v)));
            }
            if let Some(v) = child_text(it, "link") {
                pairs.push(("link", Value::from(v)));
            }
            if let Some(v) = child_text(it, "description") {
                pairs.push(("description", Value::from(v)));
            }
            let date = child_text(it, "pubDate").or_else(|| child_text(it, "date"));
            if let Some(v) = date {
                pairs.push(("pub_date", Value::from(v)));
            }
            if let Some(v) = child_text(it, "guid").or_else(|| child_text(it, "id")) {
                pairs.push(("guid", Value::from(v)));
            }
            if let Some(v) = child_text(it, "author").or_else(|| child_text(it, "creator")) {
                pairs.push(("author", Value::from(v)));
            }
            let cats: Vec<Value> = children(it, "category").iter().map(|c| Value::from(c.text_content().trim())).filter(|v| !v.as_str().unwrap_or("").is_empty()).collect();
            if !cats.is_empty() {
                pairs.push(("categories", Value::Arr(cats)));
            }
            items.push(Value::obj_owned(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
        }
        let count = items.len();
        return Ok(obj(vec![
            ("type", Value::from("rss")),
            ("title", Value::from(child_text(channel, "title").unwrap_or_default())),
            ("link", Value::from(child_text(channel, "link").unwrap_or_default())),
            ("description", Value::from(child_text(channel, "description").unwrap_or_default())),
            ("count", Value::from(count)),
            ("items", Value::Arr(items)),
        ]));
    }
    if root_local == "feed" {
        let mut items = Vec::new();
        for e in children(&doc.root, "entry") {
            let mut pairs = Vec::new();
            if let Some(v) = child_text(e, "title") {
                pairs.push(("title", Value::from(v)));
            }
            if let Some(v) = atom_link(e) {
                pairs.push(("link", Value::from(v)));
            }
            let summary = child_text(e, "summary").or_else(|| child_text(e, "content"));
            if let Some(v) = summary {
                pairs.push(("summary", Value::from(v)));
            }
            if let Some(v) = child_text(e, "published").or_else(|| child_text(e, "updated")) {
                pairs.push(("pub_date", Value::from(v)));
            }
            if let Some(v) = child_text(e, "id") {
                pairs.push(("guid", Value::from(v)));
            }
            if let Some(a) = child(e, "author").and_then(|a| child_text(a, "name")) {
                pairs.push(("author", Value::from(a)));
            }
            items.push(Value::obj_owned(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
        }
        let count = items.len();
        let link = children(&doc.root, "link").first().and_then(|l| l.attrs.iter().find(|(k, _)| local(k) == "href").map(|(_, v)| v.clone())).unwrap_or_default();
        return Ok(obj(vec![
            ("type", Value::from("atom")),
            ("title", Value::from(child_text(&doc.root, "title").unwrap_or_default())),
            ("link", Value::from(link)),
            ("description", Value::from(child_text(&doc.root, "subtitle").unwrap_or_default())),
            ("count", Value::from(count)),
            ("items", Value::Arr(items)),
        ]));
    }
    Err(ToolError::parse(format!("unrecognized feed root element <{}> (expected <rss> or <feed>)", doc.root.name)))
}

fn t_sql(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let mut v = hocos_codecs::sql::parse_summary(&text).map_err(|e| ToolError::parse(e))?;
    v.set("valid", Value::Bool(true));
    Ok(v)
}

fn t_markdown(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("ast", hocos_codecs::markdown::ast_value(&text)),
        ("html", Value::from(hocos_codecs::markdown::to_html(&text))),
        ("text", Value::from(hocos_codecs::markdown::to_plain(&text))),
    ]))
}

fn t_regex(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let pattern = req_str(args, "pattern")?;
    let flags = opt_str(args, "flags").unwrap_or("");
    let re = hocos_codecs::regex::Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::parse(format!("invalid regex: {}", e)).with_param("pattern"))?;
    let named: Vec<Value> = re.named_groups().into_iter().map(|(n, i)| obj(vec![("name", Value::from(n)), ("index", Value::from(i))])).collect();
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("pattern", Value::from(pattern)),
        ("flags", Value::from(flags)),
        ("groups", Value::from(re.group_count())),
        ("named_groups", Value::Arr(named)),
    ]))
}

fn t_datetime(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let dt = hocos_codecs::date::parse_date(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    let dt = match opt_str(args, "timezone") {
        Some(tz) if !tz.is_empty() && !tz.eq_ignore_ascii_case("keep") => {
            let off = hocos_codecs::date::parse_offset(tz).map_err(|e| ToolError::invalid_param("timezone", e))?;
            hocos_codecs::date::DateTime::from_timestamp_ms(dt.timestamp_ms(), off)
        }
        _ => dt,
    };
    let mut v = dt.to_value();
    v.set("input", Value::from(input));
    Ok(v)
}

fn t_semver(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    let v = hocos_codecs::semver::SemVer::parse(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    Ok(obj(vec![
        ("valid", Value::Bool(true)),
        ("version", Value::from(v.to_string())),
        ("major", Value::from(v.major)),
        ("minor", Value::from(v.minor)),
        ("patch", Value::from(v.patch)),
        ("prerelease", Value::from(v.prerelease.clone())),
        ("build", Value::from(v.build.clone())),
        ("is_prerelease", Value::Bool(!v.prerelease.is_empty())),
    ]))
}

fn t_ip(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?.trim();
    if let Some((ip_part, _prefix)) = input.split_once('/') {
        let (net, prefix) = hocos_codecs::url::parse_cidr(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
        let info = hocos_codecs::url::ip_info(ip_part).map_err(|e| ToolError::parse(e).with_param("input"))?;
        let mut cidr_pairs = vec![("prefix", Value::from(prefix)), ("address_family", Value::from(if net.is_ipv4() { "ipv4" } else { "ipv6" }))];
        if net.is_ipv4() {
            let (network, broadcast, hosts) = hocos_codecs::url::ipv4_cidr_range(input).map_err(|e| ToolError::parse(e))?;
            cidr_pairs.push(("network", Value::from(network.to_string())));
            cidr_pairs.push(("broadcast", Value::from(broadcast.to_string())));
            cidr_pairs.push(("hosts", Value::from(hosts)));
        }
        return Ok(obj(vec![
            ("input", Value::from(input)),
            ("ip", info),
            ("cidr", obj(cidr_pairs)),
            ("covers", Value::Bool(true)),
        ]));
    }
    let info = hocos_codecs::url::ip_info(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    Ok(obj(vec![("input", Value::from(input)), ("ip", info), ("cidr", Value::Null)]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("parse.json", "parse", "Parse and validate JSON, returning the value and statistics")
            .param(Param::any("input", "JSON text").optional())
            .param(Param::string("input_path", "read JSON from a file").optional())
            .permission(Permission::Read)
            .keywords(&["json", "parse json", "validate json", "pretty json"])
            .returns("{valid, type, value, items|keys, max_depth, bytes}")
            .handler(t_json),
        Tool::new("parse.json5", "parse", "Parse JSON5 (comments, trailing commas, unquoted keys)")
            .param(Param::any("input", "JSON5 text").optional())
            .param(Param::string("input_path", "read from a file").optional())
            .permission(Permission::Read)
            .keywords(&["json5", "parse json5"])
            .returns("{valid, type, value, bytes}")
            .handler(t_json5),
        Tool::new("parse.jsonl", "parse", "Parse JSON Lines / NDJSON into an array")
            .param(Param::any("input", "JSONL text").optional())
            .param(Param::string("input_path", "read JSONL from a file").optional())
            .permission(Permission::Read)
            .keywords(&["jsonl", "ndjson", "json lines", "parse lines"])
            .returns("{valid, count, values, bytes}")
            .handler(t_jsonl),
        Tool::new("parse.yaml", "parse", "Parse YAML into JSON values")
            .param(Param::any("input", "YAML text").optional())
            .param(Param::string("input_path", "read YAML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["yaml", "yml", "parse yaml"])
            .returns("{valid, count, value, documents, bytes}")
            .handler(t_yaml),
        Tool::new("parse.toml", "parse", "Parse TOML into a JSON value")
            .param(Param::any("input", "TOML text").optional())
            .param(Param::string("input_path", "read TOML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["toml", "parse toml"])
            .returns("{valid, type, value, bytes}")
            .handler(t_toml),
        Tool::new("parse.xml", "parse", "Parse XML into a JSON-friendly tree with attributes and text")
            .description("Attributes map to @name keys, text to #text, repeated child names to arrays. Text-only elements become strings.")
            .param(Param::any("input", "XML text").optional())
            .param(Param::string("input_path", "read XML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["xml", "parse xml", "dom"])
            .returns("{valid, root, value, elements, has_prolog, bytes}")
            .handler(t_xml),
        Tool::new("parse.csv", "parse", "Parse CSV into rows (objects with header, or arrays)")
            .param(Param::any("input", "CSV text").optional())
            .param(Param::string("input_path", "read CSV from a file").optional())
            .param(Param::string("delimiter", "field delimiter (default ',')").optional())
            .param(Param::boolean("header", "first row contains column names").default(true))
            .param(Param::boolean("infer_types", "convert numbers/booleans to JSON types").default(true))
            .permission(Permission::Read)
            .keywords(&["csv", "parse csv", "rows", "table"])
            .returns("{valid, delimiter, row_count, columns, rows}")
            .handler(|c, a| t_csv(c, a, false)),
        Tool::new("parse.tsv", "parse", "Parse tab-separated values into rows")
            .param(Param::any("input", "TSV text").optional())
            .param(Param::string("input_path", "read TSV from a file").optional())
            .param(Param::boolean("header", "first row contains column names").default(true))
            .param(Param::boolean("infer_types", "convert numbers/booleans to JSON types").default(true))
            .permission(Permission::Read)
            .keywords(&["tsv", "tab separated", "parse tsv"])
            .returns("{valid, delimiter, row_count, columns, rows}")
            .handler(|c, a| t_csv(c, a, true)),
        Tool::new("parse.ini", "parse", "Parse INI/CFG files into a JSON object")
            .param(Param::any("input", "INI text").optional())
            .param(Param::string("input_path", "read INI from a file").optional())
            .permission(Permission::Read)
            .keywords(&["ini", "cfg", "conf", "parse ini"])
            .returns("{valid, value, bytes}")
            .handler(t_ini),
        Tool::new("parse.html", "parse", "Parse HTML into metadata, links, headings and plain text")
            .param(Param::any("input", "HTML text").optional())
            .param(Param::string("input_path", "read HTML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["html", "parse html", "scrape", "links", "meta", "headings"])
            .returns("{valid, meta, links, headings, text, bytes}")
            .handler(t_html),
        Tool::new("parse.url", "parse", "Parse a URL into scheme, host, port, path, query and fragment")
            .param(Param::string("input", "URL, e.g. https://example.com:8080/path?x=1#frag"))
            .permission(Permission::Read)
            .keywords(&["url", "uri", "parse url", "query string"])
            .returns("{scheme, host, port, path, query, fragment, query_params, normalized}")
            .handler(t_url),
        Tool::new("parse.query", "parse", "Parse a query string into key/value pairs")
            .param(Param::string("input", "query string, e.g. a=1&b=hello+world"))
            .permission(Permission::Read)
            .keywords(&["query string", "querystring", "params", "urlencode"])
            .returns("{count, params:[{key, value}]}")
            .handler(t_query),
        Tool::new("parse.headers", "parse", "Parse HTTP headers into a list and a lowercase map")
            .param(Param::any("input", "header text").optional())
            .param(Param::string("input_path", "read headers from a file").optional())
            .permission(Permission::Read)
            .keywords(&["headers", "http headers", "parse headers"])
            .returns("{count, headers:[{name, value}], map}")
            .handler(t_headers),
        Tool::new("parse.cookies", "parse", "Parse a Cookie header into name/value pairs")
            .param(Param::string("input", "Cookie header value, e.g. a=1; b=2"))
            .permission(Permission::Read)
            .keywords(&["cookies", "cookie", "parse cookies"])
            .returns("{count, cookies:[{name, value}]}")
            .handler(t_cookies),
        Tool::new("parse.set_cookie", "parse", "Parse a Set-Cookie header into name, value and attributes")
            .param(Param::string("input", "Set-Cookie header value"))
            .permission(Permission::Read)
            .keywords(&["set-cookie", "cookie attributes", "http"])
            .returns("{name, value, attributes}")
            .handler(t_set_cookie),
        Tool::new("parse.sitemap", "parse", "Parse a sitemap.xml or sitemap index")
            .param(Param::any("input", "sitemap XML").optional())
            .param(Param::string("input_path", "read sitemap XML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sitemap", "seo", "xml", "sitemapindex"])
            .returns("{type, count, urls:[{loc, lastmod, changefreq, priority}], sitemaps}")
            .handler(t_sitemap),
        Tool::new("parse.rss", "parse", "Parse RSS 2.0 or Atom feeds")
            .param(Param::any("input", "feed XML").optional())
            .param(Param::string("input_path", "read feed XML from a file").optional())
            .permission(Permission::Read)
            .keywords(&["rss", "atom", "feed", "news", "podcast"])
            .returns("{type, title, link, description, count, items:[...]}")
            .handler(t_rss),
        Tool::new("parse.sql", "parse", "Parse a SQL SELECT statement into a structural summary")
            .param(Param::any("input", "SQL text").optional())
            .param(Param::string("input_path", "read SQL from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sql", "parse sql", "validate sql", "select"])
            .returns("{valid, type, table, columns, group_by, order_by, limit}")
            .handler(t_sql),
        Tool::new("parse.markdown", "parse", "Parse Markdown into an AST, HTML and plain text")
            .param(Param::any("input", "Markdown text").optional())
            .param(Param::string("input_path", "read Markdown from a file").optional())
            .permission(Permission::Read)
            .keywords(&["markdown", "md", "ast", "parse markdown"])
            .returns("{valid, ast, html, text}")
            .handler(t_markdown),
        Tool::new("parse.regex", "parse", "Validate a regular expression and describe its groups")
            .param(Param::string("pattern", "regular expression"))
            .param(Param::string("flags", "flags: i, m, s, x").default(""))
            .permission(Permission::Read)
            .keywords(&["regex", "regexp", "parse regex", "validate regex"])
            .returns("{valid, pattern, flags, groups, named_groups}")
            .handler(t_regex),
        Tool::new("parse.datetime", "parse", "Parse a date/time string (ISO-8601, RFC 2822, Unix timestamp) into structured fields")
            .param(Param::string("input", "date/time string"))
            .param(Param::string("timezone", "display the result in this timezone, e.g. UTC, +05:30, EST").optional())
            .permission(Permission::Read)
            .keywords(&["date", "time", "datetime", "parse date", "timestamp", "rfc2822"])
            .returns("{iso, rfc2822, year, month, day, hour, minute, second, offset_minutes, weekday, timestamp, timestamp_ms}")
            .handler(t_datetime),
        Tool::new("parse.semver", "parse", "Parse a semantic version (SemVer 2.0.0)")
            .param(Param::string("input", "version string, e.g. 1.2.3-beta.1+build"))
            .permission(Permission::Read)
            .keywords(&["semver", "version", "parse version"])
            .returns("{valid, version, major, minor, patch, prerelease, build}")
            .handler(t_semver),
        Tool::new("parse.ip", "parse", "Parse an IP address or CIDR block")
            .param(Param::string("input", "IPv4/IPv6 address or CIDR, e.g. 192.168.1.0/24"))
            .permission(Permission::Read)
            .keywords(&["ip", "ipv4", "ipv6", "cidr", "subnet", "parse ip"])
            .returns("{input, ip:{...}, cidr:{prefix, network, broadcast, hosts}}")
            .handler(t_ip),
    ]
}
