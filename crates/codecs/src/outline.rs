//! Lightweight code outline / signature extractor for Rust, JS/TS, Python, Go.
//!
//! Strips function and method bodies while preserving imports, types, classes,
//! structs, enums, traits, interfaces, and signatures with optional line numbers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    JsTs,
    Python,
    Go,
}

impl Lang {
    pub fn parse(s: &str, path_hint: Option<&str>, content: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => return Self::Rust,
            "js" | "ts" | "jsx" | "tsx" | "javascript" | "typescript" => return Self::JsTs,
            "py" | "python" => return Self::Python,
            "go" | "golang" => return Self::Go,
            _ => {}
        }
        if let Some(p) = path_hint {
            let lower = p.to_ascii_lowercase();
            if lower.ends_with(".rs") {
                return Self::Rust;
            }
            if lower.ends_with(".py") {
                return Self::Python;
            }
            if lower.ends_with(".go") {
                return Self::Go;
            }
            if lower.ends_with(".ts")
                || lower.ends_with(".tsx")
                || lower.ends_with(".js")
                || lower.ends_with(".jsx")
                || lower.ends_with(".mjs")
                || lower.ends_with(".cjs")
            {
                return Self::JsTs;
            }
        }
        if content.contains("fn ") && (content.contains("pub ") || content.contains("impl ") || content.contains("let mut ")) {
            Self::Rust
        } else if content.contains("package ") && content.contains("func ") {
            Self::Go
        } else if content.contains("def ") && content.contains(':') && !content.contains("function ") {
            Self::Python
        } else {
            Self::JsTs
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::JsTs => "js/ts",
            Self::Python => "python",
            Self::Go => "go",
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutlineResult {
    pub text: String,
    pub lang: &'static str,
    pub total_lines: usize,
    pub outline_lines: usize,
    pub raw_bytes: usize,
    pub emitted_bytes: usize,
    pub saved_pct: f64,
}

/// Update brace depth outside of string/char/line-comment tokens.
fn scan_braces(line: &str, depth: &mut i32, in_block_comment: &mut bool) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        if *in_block_comment {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                break;
            }
            if bytes[i + 1] == b'*' {
                *in_block_comment = true;
                i += 2;
                continue;
            }
        }
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            quote = Some(bytes[i]);
            i += 1;
            continue;
        }
        match bytes[i] {
            b'{' => *depth += 1,
            b'}' => *depth = (*depth - 1).max(0),
            _ => {}
        }
        i += 1;
    }
}

fn push_line(out: &mut Vec<String>, lineno: usize, line: &str, line_numbers: bool) {
    if line_numbers {
        out.push(format!("{}: {}", lineno, line));
    } else {
        out.push(line.to_string());
    }
}

fn is_rust_item(t: &str, include_imports: bool) -> bool {
    if include_imports && (t.starts_with("use ") || t.starts_with("pub use ") || t.starts_with("pub(crate) use ")) {
        return true;
    }
    let prefixes = [
        "mod ", "pub mod ", "pub(crate) mod ",
        "fn ", "pub fn ", "pub(crate) fn ", "async fn ", "pub async fn ", "pub(crate) async fn ",
        "unsafe fn ", "pub unsafe fn ", "const fn ", "pub const fn ",
        "struct ", "pub struct ", "pub(crate) struct ",
        "enum ", "pub enum ", "pub(crate) enum ",
        "trait ", "pub trait ", "pub(crate) trait ",
        "impl ", "impl<",
        "type ", "pub type ", "pub(crate) type ",
        "const ", "pub const ", "static ", "pub static ",
    ];
    prefixes.iter().any(|p| t.starts_with(p))
}

fn is_rust_fn(t: &str) -> bool {
    t.contains("fn ") && !t.starts_with("//")
}

fn outline_rust(src: &str, line_numbers: bool, include_imports: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_comment = false;
    let mut skip_fn_depth: Option<i32> = None;

    for (idx, line) in src.lines().enumerate() {
        let lineno = idx + 1;
        let t = line.trim();
        let before = depth;
        scan_braces(line, &mut depth, &mut in_comment);

        if let Some(sd) = skip_fn_depth {
            if depth <= sd {
                skip_fn_depth = None;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        // Top-level or impl/trait/mod item headers
        if before <= 1 && is_rust_item(t, include_imports) {
            let mut sig = line.trim_end().to_string();
            if is_rust_fn(t) && sig.contains('{') && !sig.ends_with('}') {
                if let Some(p) = sig.rfind('{') {
                    sig = format!("{} {{ ... }}", sig[..p].trim_end());
                }
                if depth > before {
                    skip_fn_depth = Some(before);
                }
            }
            push_line(&mut out, lineno, &sig, line_numbers);
        }
    }
    out
}

fn is_jsts_item(t: &str, include_imports: bool) -> bool {
    if include_imports && (t.starts_with("import ") || t.starts_with("export {") || t.starts_with("export * ")) {
        return true;
    }
    let prefixes = [
        "export default ", "export async function ", "export function ",
        "export class ", "export abstract class ", "export interface ",
        "export type ", "export enum ", "export const ",
        "async function ", "function ", "class ", "abstract class ",
        "interface ", "type ", "enum ",
        "public ", "private ", "protected ", "static ",
    ];
    prefixes.iter().any(|p| t.starts_with(p))
}

fn outline_jsts(src: &str, line_numbers: bool, include_imports: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_comment = false;
    let mut skip_fn_depth: Option<i32> = None;

    for (idx, line) in src.lines().enumerate() {
        let lineno = idx + 1;
        let t = line.trim();
        let before = depth;
        scan_braces(line, &mut depth, &mut in_comment);

        if let Some(sd) = skip_fn_depth {
            if depth <= sd {
                skip_fn_depth = None;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        let is_class_method = before == 1
            && t.contains('(')
            && t.contains('{')
            && !t.starts_with("if ")
            && !t.starts_with("for ")
            && !t.starts_with("while ")
            && !t.starts_with("switch ")
            && !t.starts_with("catch ");
        if (before == 0 && is_jsts_item(t, include_imports)) || is_class_method || (before == 1 && is_jsts_item(t, false)) {
            let mut sig = line.trim_end().to_string();
            let looks_fn = t.contains("function ") || t.contains("=>") || is_class_method;
            if looks_fn && sig.contains('{') && !sig.ends_with('}') {
                if let Some(p) = sig.rfind('{') {
                    sig = format!("{} {{ ... }}", sig[..p].trim_end());
                }
                if depth > before {
                    skip_fn_depth = Some(before);
                }
            }
            push_line(&mut out, lineno, &sig, line_numbers);
        }
    }
    out
}

fn outline_python(src: &str, line_numbers: bool, include_imports: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_def_sig = false;

    for (idx, line) in src.lines().enumerate() {
        let lineno = idx + 1;
        let t = line.trim();
        let indent = line.len() - line.trim_start().len();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if in_def_sig {
            push_line(&mut out, lineno, line.trim_end(), line_numbers);
            if t.ends_with(':') {
                in_def_sig = false;
            }
            continue;
        }
        if include_imports && indent == 0 && (t.starts_with("import ") || t.starts_with("from ")) {
            push_line(&mut out, lineno, line.trim_end(), line_numbers);
            continue;
        }
        if t.starts_with('@') || t.starts_with("class ") || t.starts_with("def ") || t.starts_with("async def ") {
            if indent <= 4 {
                push_line(&mut out, lineno, line.trim_end(), line_numbers);
                if (t.starts_with("def ") || t.starts_with("async def ") || t.starts_with("class ")) && !t.ends_with(':') {
                    in_def_sig = true;
                }
            }
        }
    }
    out
}

fn outline_go(src: &str, line_numbers: bool, include_imports: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_comment = false;
    let mut in_import = false;
    let mut skip_fn_depth: Option<i32> = None;

    for (idx, line) in src.lines().enumerate() {
        let lineno = idx + 1;
        let t = line.trim();
        let before = depth;
        scan_braces(line, &mut depth, &mut in_comment);

        if let Some(sd) = skip_fn_depth {
            if depth <= sd {
                skip_fn_depth = None;
            }
            continue;
        }
        if in_import {
            if include_imports {
                push_line(&mut out, lineno, line.trim_end(), line_numbers);
            }
            if t == ")" {
                in_import = false;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if before == 0 {
            if t.starts_with("package ") {
                push_line(&mut out, lineno, line.trim_end(), line_numbers);
            } else if t.starts_with("import (") {
                if include_imports {
                    push_line(&mut out, lineno, line.trim_end(), line_numbers);
                }
                in_import = true;
            } else if include_imports && t.starts_with("import ") {
                push_line(&mut out, lineno, line.trim_end(), line_numbers);
            } else if t.starts_with("type ") || t.starts_with("const ") || t.starts_with("var ") {
                push_line(&mut out, lineno, line.trim_end(), line_numbers);
            } else if t.starts_with("func ") {
                let mut sig = line.trim_end().to_string();
                if sig.contains('{') && !sig.ends_with('}') {
                    if let Some(p) = sig.rfind('{') {
                        sig = format!("{} {{ ... }}", sig[..p].trim_end());
                    }
                    if depth > before {
                        skip_fn_depth = Some(before);
                    }
                }
                push_line(&mut out, lineno, &sig, line_numbers);
            }
        }
    }
    out
}

pub fn extract_outline(
    src: &str,
    lang_arg: &str,
    path_hint: Option<&str>,
    line_numbers: bool,
    include_imports: bool,
) -> OutlineResult {
    let lang = Lang::parse(lang_arg, path_hint, src);
    let lines = match lang {
        Lang::Rust => outline_rust(src, line_numbers, include_imports),
        Lang::JsTs => outline_jsts(src, line_numbers, include_imports),
        Lang::Python => outline_python(src, line_numbers, include_imports),
        Lang::Go => outline_go(src, line_numbers, include_imports),
    };
    let text = lines.join("\n");
    let raw_bytes = src.len();
    let emitted_bytes = text.len();
    let saved_pct = if raw_bytes > 0 && emitted_bytes <= raw_bytes {
        ((raw_bytes - emitted_bytes) as f64 / raw_bytes as f64) * 100.0
    } else {
        0.0
    };
    OutlineResult {
        outline_lines: lines.len(),
        text,
        lang: lang.as_str(),
        total_lines: src.lines().count(),
        raw_bytes,
        emitted_bytes,
        saved_pct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_rust_stripping_bodies() {
        let src = "\
use std::io;

pub struct Server {
    port: u16,
}

impl Server {
    pub fn start(&self) -> io::Result<()> {
        let x = 1;
        let y = 2;
        println!(\"{}\", x + y);
        Ok(())
    }
}
";
        let res = extract_outline(src, "auto", Some("server.rs"), true, true);
        assert_eq!(res.lang, "rust");
        assert!(res.text.contains("use std::io;"));
        assert!(res.text.contains("pub struct Server"));
        assert!(res.text.contains("pub fn start(&self) -> io::Result<()> { ... }"));
        assert!(!res.text.contains("println!"));
    }

    #[test]
    fn outlines_python_stripping_bodies() {
        let src = "\
import os

class Worker:
    def run(self, n: int) -> int:
        total = 0
        for i in range(n):
            total += i
        return total
";
        let res = extract_outline(src, "auto", Some("w.py"), false, true);
        assert_eq!(res.lang, "python");
        assert!(res.text.contains("import os"));
        assert!(res.text.contains("class Worker:"));
        assert!(res.text.contains("def run(self, n: int) -> int:"));
        assert!(!res.text.contains("total += i"));
    }

    #[test]
    fn outlines_go_and_ts() {
        let go = "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tfmt.Println(\"hi\")\n}\n";
        let rg = extract_outline(go, "auto", Some("main.go"), false, true);
        assert_eq!(rg.lang, "go");
        assert!(rg.text.contains("func main() { ... }"));
        assert!(!rg.text.contains("Println"));

        let ts = "import { x } from 'm';\nexport interface User { id: number }\nexport function greet(u: User): string {\n  return 'hi';\n}\n";
        let rt = extract_outline(ts, "auto", Some("a.ts"), false, true);
        assert_eq!(rt.lang, "js/ts");
        assert!(rt.text.contains("export function greet(u: User): string { ... }"));
        assert!(!rt.text.contains("return 'hi'"));
    }
}
