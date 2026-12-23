//! Text diff (LCS with a linear fallback), unified diff output, patch apply,
//! and structural JSON diff.

use hocos_core::json::{obj, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffOp {
    Equal(String),
    Delete(String),
    Insert(String),
}

impl DiffOp {
    pub fn tag(&self) -> &'static str {
        match self {
            DiffOp::Equal(_) => " ",
            DiffOp::Delete(_) => "-",
            DiffOp::Insert(_) => "+",
        }
    }
    pub fn text(&self) -> &str {
        match self {
            DiffOp::Equal(s) | DiffOp::Delete(s) | DiffOp::Insert(s) => s,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TextDiff {
    pub ops: Vec<DiffOp>,
    pub additions: usize,
    pub deletions: usize,
    pub unchanged: usize,
    pub similarity: f64,
    pub unified: String,
}

fn lcs_ops(a: &[&str], b: &[&str]) -> Vec<DiffOp> {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return b.iter().map(|l| DiffOp::Insert(l.to_string())).collect();
    }
    if m == 0 {
        return a.iter().map(|l| DiffOp::Delete(l.to_string())).collect();
    }
    if n.saturating_mul(m) > 4_000_000 {
        // Linear fallback: common prefix/suffix, replace the middle.
        let mut prefix = 0usize;
        while prefix < n && prefix < m && a[prefix] == b[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < n - prefix && suffix < m - prefix && a[n - 1 - suffix] == b[m - 1 - suffix] {
            suffix += 1;
        }
        let mut ops = Vec::new();
        for l in &a[..prefix] {
            ops.push(DiffOp::Equal(l.to_string()));
        }
        for l in &a[prefix..n - suffix] {
            ops.push(DiffOp::Delete(l.to_string()));
        }
        for l in &b[prefix..m - suffix] {
            ops.push(DiffOp::Insert(l.to_string()));
        }
        for l in &a[n - suffix..] {
            ops.push(DiffOp::Equal(l.to_string()));
        }
        return ops;
    }
    let width = m + 1;
    let mut dp = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * width + j] = if a[i] == b[j] {
                dp[(i + 1) * width + j + 1] + 1
            } else {
                dp[(i + 1) * width + j].max(dp[i * width + j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(DiffOp::Equal(a[i].to_string()));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * width + j] >= dp[i * width + j + 1] {
            ops.push(DiffOp::Delete(a[i].to_string()));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(b[j].to_string()));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Delete(a[i].to_string()));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Insert(b[j].to_string()));
        j += 1;
    }
    ops
}

/// Compare two texts line by line.
pub fn diff_text(old: &str, new: &str, context: usize) -> TextDiff {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let ops = lcs_ops(&a, &b);
    let additions = ops.iter().filter(|o| matches!(o, DiffOp::Insert(_))).count();
    let deletions = ops.iter().filter(|o| matches!(o, DiffOp::Delete(_))).count();
    let unchanged = ops.iter().filter(|o| matches!(o, DiffOp::Equal(_))).count();
    let total = additions + deletions + unchanged;
    let similarity = if total == 0 { 1.0 } else { unchanged as f64 / total as f64 };
    let unified = format_unified(&ops, context, "a", "b");
    TextDiff { ops, additions, deletions, unchanged, similarity, unified }
}

/// Format diff ops as a unified diff (without timestamps).
pub fn format_unified(ops: &[DiffOp], context: usize, old_name: &str, new_name: &str) -> String {
    let change_positions: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| !matches!(o, DiffOp::Equal(_)))
        .map(|(i, _)| i)
        .collect();
    if change_positions.is_empty() {
        return String::new();
    }
    // Build merged hunk ranges.
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for &pos in &change_positions {
        let start = pos.saturating_sub(context);
        let end = (pos + context + 1).min(ops.len());
        if let Some(last) = hunks.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        hunks.push((start, end));
    }
    let mut out = String::new();
    out.push_str(&format!("--- {}\n+++ {}\n", old_name, new_name));
    for (start, end) in hunks {
        let old_before = ops[..start].iter().filter(|o| !matches!(o, DiffOp::Insert(_))).count();
        let new_before = ops[..start].iter().filter(|o| !matches!(o, DiffOp::Delete(_))).count();
        let slice = &ops[start..end];
        let old_count = slice.iter().filter(|o| !matches!(o, DiffOp::Insert(_))).count();
        let new_count = slice.iter().filter(|o| !matches!(o, DiffOp::Delete(_))).count();
        let old_start = if old_count == 0 { old_before } else { old_before + 1 };
        let new_start = if new_count == 0 { new_before } else { new_before + 1 };
        out.push_str(&format!("@@ -{},{} +{},{} @@\n", old_start, old_count, new_start, new_count));
        for op in slice {
            out.push_str(op.tag());
            out.push_str(op.text());
            out.push('\n');
        }
    }
    out
}

/// Apply a unified diff to `original`. Context and removed lines must match.
pub fn apply_patch(original: &str, patch: &str) -> Result<String, String> {
    #[derive(Debug)]
    struct Hunk {
        old_start: usize,
        lines: Vec<(char, String)>,
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut current: Option<Hunk> = None;
    for (ln, raw) in patch.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("@@") {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            // @@ -a,b +c,d @@
            let inner = line.trim_start_matches('@').trim_end_matches('@').trim();
            let old_part = inner
                .split_whitespace()
                .find(|t| t.starts_with('-'))
                .ok_or_else(|| format!("patch line {}: invalid hunk header '{}'", ln + 1, line))?;
            let old_start = old_part[1..]
                .split(',')
                .next()
                .unwrap_or("1")
                .parse::<usize>()
                .map_err(|_| format!("patch line {}: invalid hunk start", ln + 1))?;
            current = Some(Hunk { old_start, lines: Vec::new() });
            continue;
        }
        if current.is_none() {
            continue; // file headers (---, +++, diff, index)
        }
        if line.starts_with("--- ") || line.starts_with("+++ ") {
            continue;
        }
        if line.starts_with('\\') {
            continue; // "\ No newline at end of file"
        }
        let (tag, text) = if let Some(rest) = line.strip_prefix(' ') {
            (' ', rest.to_string())
        } else if let Some(rest) = line.strip_prefix('-') {
            ('-', rest.to_string())
        } else if let Some(rest) = line.strip_prefix('+') {
            ('+', rest.to_string())
        } else if line.is_empty() {
            (' ', String::new())
        } else {
            return Err(format!("patch line {}: unexpected line '{}'", ln + 1, line));
        };
        current.as_mut().unwrap().lines.push((tag, text));
    }
    if let Some(h) = current.take() {
        hunks.push(h);
    }
    if hunks.is_empty() {
        return Err("patch contains no hunks".into());
    }
    let orig: Vec<&str> = original.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    let mut delta: i64 = 0;
    for (hi, h) in hunks.iter().enumerate() {
        let base = (h.old_start as i64 - 1 + delta).max(0) as usize;
        if base < cursor || base > orig.len() {
            return Err(format!("hunk {} starts at line {} which is out of order or out of range", hi + 1, h.old_start));
        }
        while cursor < base {
            out.push(orig[cursor].to_string());
            cursor += 1;
        }
        for (tag, text) in &h.lines {
            match tag {
                ' ' => {
                    if cursor >= orig.len() || orig[cursor] != text {
                        return Err(format!(
                            "hunk {}: context mismatch at original line {}: expected '{}', found '{}'",
                            hi + 1,
                            cursor + 1,
                            text,
                            orig.get(cursor).copied().unwrap_or("<end of file>")
                        ));
                    }
                    out.push(text.clone());
                    cursor += 1;
                }
                '-' => {
                    if cursor >= orig.len() || orig[cursor] != text {
                        return Err(format!(
                            "hunk {}: removal mismatch at original line {}: expected '{}', found '{}'",
                            hi + 1,
                            cursor + 1,
                            text,
                            orig.get(cursor).copied().unwrap_or("<end of file>")
                        ));
                    }
                    cursor += 1;
                }
                '+' => out.push(text.clone()),
                _ => {}
            }
        }
        let old_lines_in_hunk = h.lines.iter().filter(|(t, _)| *t != '+').count() as i64;
        let new_lines_in_hunk = h.lines.iter().filter(|(t, _)| *t != '-').count() as i64;
        delta += new_lines_in_hunk - old_lines_in_hunk;
    }
    while cursor < orig.len() {
        out.push(orig[cursor].to_string());
        cursor += 1;
    }
    Ok(out.join("\n"))
}

/// Structural diff of two JSON values. Returns a list of
/// `{path, kind: added|removed|changed, old?, new?}` entries.
pub fn diff_values(a: &Value, b: &Value, max_entries: usize) -> Vec<Value> {
    let mut out = Vec::new();
    fn walk(a: &Value, b: &Value, path: &str, out: &mut Vec<Value>, max: usize) {
        if out.len() >= max {
            return;
        }
        if a == b {
            return;
        }
        match (a, b) {
            (Value::Obj(oa), Value::Obj(ob)) => {
                for (k, va) in oa {
                    let p = format!("{}.{}", path, k);
                    match ob.iter().find(|(k2, _)| k2 == k) {
                        Some((_, vb)) => walk(va, vb, &p, out, max),
                        None => out.push(obj(vec![
                            ("path", Value::from(p)),
                            ("kind", Value::from("removed")),
                            ("old", va.clone()),
                        ])),
                    }
                    if out.len() >= max {
                        return;
                    }
                }
                for (k, vb) in ob {
                    if oa.iter().any(|(k2, _)| k2 == k) {
                        continue;
                    }
                    out.push(obj(vec![
                        ("path", Value::from(format!("{}.{}", path, k))),
                        ("kind", Value::from("added")),
                        ("new", vb.clone()),
                    ]));
                    if out.len() >= max {
                        return;
                    }
                }
            }
            (Value::Arr(aa), Value::Arr(ab)) => {
                let common = aa.len().min(ab.len());
                for i in 0..common {
                    walk(&aa[i], &ab[i], &format!("{}[{}]", path, i), out, max);
                    if out.len() >= max {
                        return;
                    }
                }
                for i in common..aa.len() {
                    out.push(obj(vec![
                        ("path", Value::from(format!("{}[{}]", path, i))),
                        ("kind", Value::from("removed")),
                        ("old", aa[i].clone()),
                    ]));
                }
                for i in common..ab.len() {
                    out.push(obj(vec![
                        ("path", Value::from(format!("{}[{}]", path, i))),
                        ("kind", Value::from("added")),
                        ("new", ab[i].clone()),
                    ]));
                }
            }
            _ => {
                out.push(obj(vec![
                    ("path", Value::from(path)),
                    ("kind", Value::from("changed")),
                    ("old", a.clone()),
                    ("new", b.clone()),
                ]));
            }
        }
    }
    walk(a, b, "$", &mut out, max_entries.max(1));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    #[test]
    fn line_diff_and_unified() {
        let a = "alpha\nbeta\ngamma\ndelta\n";
        let b = "alpha\nbeta changed\ngamma\ndelta\nepsilon\n";
        let d = diff_text(a, b, 1);
        assert_eq!(d.additions, 2);
        assert_eq!(d.deletions, 1);
        assert!(d.similarity > 0.5);
        assert!(d.unified.starts_with("--- a\n+++ b\n@@"));
        assert!(d.unified.contains("-beta\n+beta changed\n"));
        assert!(d.unified.contains("+epsilon"));
        let ops: Vec<&DiffOp> = d.ops.iter().collect();
        assert!(ops.contains(&&DiffOp::Equal("alpha".into())));
        let same = diff_text("same\ntext", "same\ntext", 3);
        assert!(same.unified.is_empty());
        assert_eq!(same.similarity, 1.0);
    }

    #[test]
    fn patch_roundtrip() {
        let a = "line1\nline2\nline3\nline4\nline5\n";
        let b = "line1\nLINE2\nline3\nline4\nline5\nline6\n";
        let patch = diff_text(a, b, 2).unified;
        let applied = apply_patch(a, &patch).unwrap();
        assert_eq!(applied, b);
        // applying to wrong text fails
        let err = apply_patch("different\ncontent\n", &patch).unwrap_err();
        assert!(err.contains("mismatch") || err.contains("range"));
        assert!(apply_patch(a, "not a patch").is_err());
        // multi-hunk patch
        let c: String = (1..=30).map(|i| format!("line {}\n", i)).collect();
        let d = c.replace("line 2\n", "line two\n").replace("line 25\n", "line twenty-five\n");
        let p2 = diff_text(&c, &d, 2).unified;
        assert_eq!(apply_patch(&c, &p2).unwrap(), d);
        assert!(p2.matches("@@").count() >= 2);
    }

    #[test]
    fn json_diff() {
        let a = jparse(r#"{"a":1,"b":[1,2,3],"c":{"x":true},"gone":"bye"}"#).unwrap();
        let b = jparse(r#"{"a":1,"b":[1,5,3,4],"c":{"x":false},"new":"hi"}"#).unwrap();
        let d = diff_values(&a, &b, 100);
        let kinds: Vec<(String, String)> = d
            .iter()
            .map(|e| (e.get_str("path").unwrap().to_string(), e.get_str("kind").unwrap().to_string()))
            .collect();
        assert!(kinds.contains(&("$.b[1]".into(), "changed".into())));
        assert!(kinds.contains(&("$.b[3]".into(), "added".into())));
        assert!(kinds.contains(&("$.c.x".into(), "changed".into())));
        assert!(kinds.contains(&("$.gone".into(), "removed".into())));
        assert!(kinds.contains(&("$.new".into(), "added".into())));
        assert!(diff_values(&a, &a, 10).is_empty());
    }

    #[test]
    fn large_input_fallback() {
        let a: String = (0..3000).map(|i| format!("row {}\n", i)).collect();
        let b: String = (0..3000).map(|i| if i == 1500 { "CHANGED\n".to_string() } else { format!("row {}\n", i) }).collect();
        let d = diff_text(&a, &b, 1);
        assert_eq!(d.deletions, 1);
        assert_eq!(d.additions, 1);
        assert_eq!(apply_patch(&a, &d.unified).unwrap(), b);
    }
}
