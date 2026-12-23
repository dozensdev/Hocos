//! Domain-specific stdout condensers (cargo, clippy, pytest, jest, go test,
//! tsc, git status, git diff) and normalizing log deduplication.
//!
//! Pure Rust, operates on text/stdin only (no shell execution).

use std::collections::HashMap;

pub fn looks_like_cargo_clippy(s: &str) -> bool {
    s.contains("warning: ") && (s.contains("clippy::") || s.contains("cargo-clippy"))
}

pub fn looks_like_cargo(s: &str) -> bool {
    s.contains("test result: ")
        || (s.contains("running ") && s.contains(" test") && (s.contains("... ok") || s.contains("... FAILED")))
        || (s.contains("error[E") && s.contains("--> "))
        || (s.contains("error: could not compile") && s.contains("warning:"))
}

pub fn looks_like_pytest(s: &str) -> bool {
    s.contains("test session starts")
        || s.contains("=== FAILURES ===")
        || s.contains("short test summary info")
        || (s.contains(" passed in ") && s.contains("==="))
}

pub fn looks_like_jest(s: &str) -> bool {
    s.contains("Test Suites:") || (s.contains("Tests:") && s.contains("Snapshots:"))
}

pub fn looks_like_go_test(s: &str) -> bool {
    s.contains("=== RUN   ") || s.contains("--- PASS:") || s.contains("--- FAIL:")
}

pub fn looks_like_tsc(s: &str) -> bool {
    s.lines().any(|l| l.contains("): error TS") || l.contains(": error TS"))
}

pub fn looks_like_git_diff(s: &str) -> bool {
    s.starts_with("diff --git ") || s.contains("\ndiff --git ")
}

pub fn looks_like_git_status(s: &str) -> bool {
    s.contains("On branch ")
        && (s.contains("Changes not staged")
            || s.contains("Changes to be committed")
            || s.contains("Untracked files:")
            || s.contains("nothing to commit"))
}

/// Condense `cargo test` / `cargo build` / `cargo check` output.
pub fn condense_cargo(input: &str) -> String {
    let mut out = Vec::new();
    let mut passed_tests = 0usize;
    let mut in_failures = false;
    let mut in_diag = false;
    let mut summary_lines = Vec::new();

    for line in input.lines() {
        let t = line.trim();
        if t == "failures:" {
            in_failures = true;
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("test result:") {
            in_failures = false;
            summary_lines.push(t.to_string());
            continue;
        }
        if in_failures {
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("test ") && t.ends_with("... ok") {
            passed_tests += 1;
            continue;
        }
        if t.starts_with("test ") && t.ends_with("... FAILED") {
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("error[")
            || t.starts_with("error:")
            || t.starts_with("warning:")
            || t.starts_with("warning[")
        {
            in_diag = true;
            out.push(line.to_string());
            continue;
        }
        if in_diag {
            if t.starts_with("--> ") || t.starts_with("help:") || t.starts_with("note:") || t.contains(" | ") && t.contains('^') {
                out.push(line.to_string());
            } else if t.is_empty() {
                in_diag = false;
            }
        }
    }
    if passed_tests > 0 {
        out.push(format!("({} passing tests omitted)", passed_tests));
    }
    out.extend(summary_lines);
    if out.is_empty() {
        input.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Condense `cargo clippy` output grouped by file.
pub fn condense_clippy(input: &str) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut by_file: HashMap<String, Vec<String>> = HashMap::new();
    let mut pending_msg: Option<String> = None;
    let mut total = 0usize;

    for line in input.lines() {
        let t = line.trim();
        if t.starts_with("warning:") || t.starts_with("error:") || t.starts_with("error[") {
            if t.contains("generated ") && t.contains(" warning") {
                continue;
            }
            if t.starts_with("warning: `") && t.contains("generated ") {
                continue;
            }
            pending_msg = Some(t.to_string());
        } else if let Some(loc) = t.strip_prefix("--> ") {
            if let Some(msg) = pending_msg.take() {
                let file = loc.split(':').next().unwrap_or(loc).to_string();
                let line_col = loc.strip_prefix(&file).unwrap_or("").trim_start_matches(':');
                if !by_file.contains_key(&file) {
                    order.push(file.clone());
                }
                by_file
                    .entry(file)
                    .or_default()
                    .push(format!("  {}: {}", line_col, msg));
                total += 1;
            }
        }
    }
    if let Some(msg) = pending_msg {
        if !by_file.contains_key("<general>") {
            order.push("<general>".to_string());
        }
        by_file.entry("<general>".to_string()).or_default().push(format!("  {}", msg));
        total += 1;
    }
    if total == 0 {
        return condense_cargo(input);
    }
    let mut out = format!("{} diagnostics in {} files:\n", total, order.len());
    for file in order {
        let items = &by_file[&file];
        out.push_str(&format!("[file] {} ({}):\n", file, items.len()));
        for it in items {
            out.push_str(it);
            out.push('\n');
        }
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Condense `pytest` output keeping failures/errors and summary line.
pub fn condense_pytest(input: &str) -> String {
    let mut out = Vec::new();
    let mut in_fail = false;
    let mut summary = Vec::new();
    for line in input.lines() {
        let t = line.trim();
        if t.contains("=== FAILURES ===") || t.contains("=== ERRORS ===") {
            in_fail = true;
            out.push(t.to_string());
            continue;
        }
        if t.contains("short test summary info") {
            in_fail = false;
            out.push(t.to_string());
            continue;
        }
        if t.starts_with("===") && (t.contains(" passed") || t.contains(" failed") || t.contains(" error")) {
            in_fail = false;
            summary.push(t.to_string());
            continue;
        }
        if in_fail || t.starts_with("FAILED ") || t.starts_with("ERROR ") || t.starts_with("E   ") {
            out.push(line.to_string());
        }
    }
    out.extend(summary);
    if out.is_empty() {
        input.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Condense `jest` / `vitest` output keeping failures and summary.
pub fn condense_jest(input: &str) -> String {
    let mut out = Vec::new();
    let mut in_fail = false;
    let mut summary = Vec::new();
    for line in input.lines() {
        let t = line.trim();
        if t.starts_with("PASS ") {
            in_fail = false;
            continue;
        }
        if t.starts_with("FAIL ") {
            in_fail = true;
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("Test Suites:")
            || t.starts_with("Tests:")
            || t.starts_with("Snapshots:")
            || t.starts_with("Time:")
            || t.starts_with("Ran all test suites")
        {
            in_fail = false;
            summary.push(t.to_string());
            continue;
        }
        if in_fail || t.starts_with("● ") {
            out.push(line.to_string());
        }
    }
    out.extend(summary);
    if out.is_empty() {
        input.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Condense `go test -v` output keeping failures and package summaries.
pub fn condense_go_test(input: &str) -> String {
    let mut out = Vec::new();
    let mut passed = 0usize;
    let mut in_fail = false;
    for line in input.lines() {
        let t = line.trim();
        if t.starts_with("=== RUN") || t.starts_with("=== PAUSE") || t.starts_with("=== CONT") {
            continue;
        }
        if t.starts_with("--- PASS:") {
            passed += 1;
            in_fail = false;
            continue;
        }
        if t.starts_with("--- FAIL:") {
            in_fail = true;
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("PASS") || t.starts_with("FAIL") || t.starts_with("ok\t") || t.starts_with("ok ") {
            in_fail = false;
            out.push(line.to_string());
            continue;
        }
        if in_fail {
            out.push(line.to_string());
        }
    }
    if passed > 0 {
        out.insert(0, format!("({} passing tests omitted)", passed));
    }
    if out.is_empty() {
        input.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Condense TypeScript compiler (`tsc`) errors grouped by file.
pub fn condense_tsc(input: &str) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut by_file: HashMap<String, Vec<String>> = HashMap::new();
    let mut total = 0usize;
    for line in input.lines() {
        let t = line.trim();
        if let Some(pos) = t.find(": error TS") {
            let loc = &t[..pos];
            let msg = &t[pos + 2..];
            let (file, coords) = if let Some(p) = loc.find('(') {
                (&loc[..p], loc[p..].to_string())
            } else if let Some(c) = loc.find(':') {
                (&loc[..c], format!("({})", &loc[c + 1..]))
            } else {
                (loc, String::new())
            };
            if !by_file.contains_key(file) {
                order.push(file.to_string());
            }
            by_file
                .entry(file.to_string())
                .or_default()
                .push(format!("  {} {}", coords, msg));
            total += 1;
        }
    }
    if total == 0 {
        return input.trim().to_string();
    }
    let mut out = format!("{} TS errors in {} files:\n", total, order.len());
    for file in order {
        let items = &by_file[&file];
        out.push_str(&format!("[file] {} ({}):\n", file, items.len()));
        for it in items {
            out.push_str(it);
            out.push('\n');
        }
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Condense `git status` removing instructional hints.
pub fn condense_git_status(input: &str) -> String {
    let mut out = Vec::new();
    for line in input.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("(use \"git ")
            || t.starts_with("no changes added to commit")
            || t.starts_with("Your branch is up to date")
        {
            continue;
        }
        out.push(t.to_string());
    }
    out.join("\n")
}

/// Condense `git diff` keeping file headers, hunks, and changed lines only.
pub fn condense_git_diff(input: &str) -> String {
    let mut out = Vec::new();
    for line in input.lines() {
        if line.starts_with("diff --git ")
            || line.starts_with("@@ ")
            || line.starts_with("+++ ")
            || line.starts_with("--- ")
            || line.starts_with('+')
            || line.starts_with('-')
            || line.starts_with("new file")
            || line.starts_with("deleted file")
            || line.starts_with("rename ")
        {
            if line.starts_with("index ") {
                continue;
            }
            out.push(line.to_string());
        }
    }
    if out.is_empty() {
        input.trim().to_string()
    } else {
        out.join("\n")
    }
}

/// Normalize dynamic tokens in a log line (timestamps, UUIDs, IPs, hex, numbers).
pub fn normalize_log_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        // ISO timestamp: YYYY-MM-DD[T ]HH:MM:SS[...Z]
        if i + 19 <= chars.len()
            && chars[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && chars[i + 4] == '-'
            && chars[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
            && chars[i + 7] == '-'
            && chars[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
            && (chars[i + 10] == 'T' || chars[i + 10] == ' ')
            && chars[i + 11..i + 13].iter().all(|c| c.is_ascii_digit())
            && chars[i + 13] == ':'
            && chars[i + 14..i + 16].iter().all(|c| c.is_ascii_digit())
            && chars[i + 16] == ':'
            && chars[i + 17..i + 19].iter().all(|c| c.is_ascii_digit())
        {
            i += 19;
            if i < chars.len() && (chars[i] == '.' || chars[i] == ',') {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < chars.len() && chars[i] == 'Z' {
                i += 1;
            } else if i + 6 <= chars.len()
                && (chars[i] == '+' || chars[i] == '-')
                && chars[i + 1..i + 3].iter().all(|c| c.is_ascii_digit())
                && chars[i + 3] == ':'
                && chars[i + 4..i + 6].iter().all(|c| c.is_ascii_digit())
            {
                i += 6;
            }
            out.push_str("<TS>");
            continue;
        }
        // UUID: 8-4-4-4-12 hex
        if i + 36 <= chars.len()
            && chars[i + 8] == '-'
            && chars[i + 13] == '-'
            && chars[i + 18] == '-'
            && chars[i + 23] == '-'
            && chars[i..i + 36].iter().enumerate().all(|(k, c)| {
                matches!(k, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit()
            })
        {
            out.push_str("<UUID>");
            i += 36;
            continue;
        }
        // Hex prefix 0x...
        if i + 3 <= chars.len() && chars[i] == '0' && (chars[i + 1] == 'x' || chars[i + 1] == 'X') && chars[i + 2].is_ascii_hexdigit() {
            i += 2;
            while i < chars.len() && chars[i].is_ascii_hexdigit() {
                i += 1;
            }
            out.push_str("<HEX>");
            continue;
        }
        // IPv4 or numbers/durations
        if chars[i].is_ascii_digit() {
            let start = i;
            let mut dots = 0usize;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                if chars[i] == '.' {
                    dots += 1;
                }
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            if dots == 3 && tok.split('.').all(|p| !p.is_empty() && p.parse::<u8>().is_ok()) {
                out.push_str("<IP>");
                continue;
            }
            // Check duration suffix (ms, us, ns, s)
            if i < chars.len() {
                if i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic() {
                    let u: String = chars[i..i + 2].iter().collect();
                    let next_ok = i + 2 >= chars.len() || !chars[i + 2].is_ascii_alphanumeric();
                    if next_ok && matches!(u.as_str(), "ms" | "us" | "ns") {
                        out.push_str("<DUR>");
                        i += 2;
                        continue;
                    }
                }
                let next_ok = i + 1 >= chars.len() || !chars[i + 1].is_ascii_alphanumeric();
                if next_ok && chars[i] == 's' && !tok.is_empty() {
                    out.push_str("<DUR>");
                    i += 1;
                    continue;
                }
            }
            out.push_str("<N>");
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[derive(Clone, Debug)]
pub struct LogGroup {
    pub count: usize,
    pub pattern: String,
    pub sample: String,
}

#[derive(Clone, Debug)]
pub struct LogCondenseResult {
    pub text: String,
    pub total_lines: usize,
    pub unique_groups: usize,
    pub groups: Vec<LogGroup>,
}

/// Deduplicate and group log lines, optionally normalizing dynamic tokens.
pub fn condense_logs(input: &str, normalize: bool, sort_by_count: bool, top: Option<usize>, include_samples: bool) -> LogCondenseResult {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, (usize, String)> = HashMap::new();
    let mut total_lines = 0usize;

    for line in input.lines() {
        let trim = line.trim();
        if trim.is_empty() {
            continue;
        }
        total_lines += 1;
        let key = if normalize { normalize_log_line(trim) } else { trim.to_string() };
        if let Some(entry) = map.get_mut(&key) {
            entry.0 += 1;
        } else {
            order.push(key.clone());
            map.insert(key, (1, trim.to_string()));
        }
    }

    let mut groups: Vec<LogGroup> = order
        .into_iter()
        .filter_map(|k| map.remove(&k).map(|(count, sample)| LogGroup { count, pattern: k, sample }))
        .collect();
    if sort_by_count {
        groups.sort_by(|a, b| b.count.cmp(&a.count));
    }
    let unique_groups = groups.len();
    if let Some(n) = top {
        groups.truncate(n);
    }

    let mut lines_out = Vec::with_capacity(groups.len() + 1);
    for g in &groups {
        if g.count > 1 {
            lines_out.push(format!("[x{}] {}", g.count, g.pattern));
        } else {
            lines_out.push(g.pattern.clone());
        }
        if include_samples && g.sample != g.pattern {
            lines_out.push(format!("  sample: {}", g.sample));
        }
    }
    if unique_groups > groups.len() {
        lines_out.push(format!("[{} more groups omitted]", unique_groups - groups.len()));
    }
    LogCondenseResult {
        text: lines_out.join("\n"),
        total_lines,
        unique_groups,
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_test_hides_passing_keeps_failure() {
        let src = "\
running 3 tests
test a::one ... ok
test a::two ... ok
test a::three ... FAILED

failures:
---- a::three stdout ----
assertion failed

test result: FAILED. 2 passed; 1 failed; 0 ignored
";
        let out = condense_cargo(src);
        assert!(!out.contains("test a::one ... ok"));
        assert!(out.contains("test a::three ... FAILED"));
        assert!(out.contains("test result: FAILED"));
        assert!(out.contains("2 passing tests omitted"));
    }

    #[test]
    fn tsc_groups_by_file() {
        let src = "src/a.ts(10,3): error TS2322: bad type\nsrc/a.ts(22,1): error TS2304: missing\nsrc/b.ts(4,2): error TS2339: no prop\n";
        let out = condense_tsc(src);
        assert!(out.contains("3 TS errors in 2 files:"));
        assert!(out.contains("[file] src/a.ts (2):"));
    }

    #[test]
    fn git_status_strips_hints() {
        let src = "On branch main\nYour branch is up to date with 'origin/main'.\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update)\n\tmodified:   src/lib.rs\n";
        let out = condense_git_status(src);
        assert!(out.contains("On branch main"));
        assert!(out.contains("modified:   src/lib.rs"));
        assert!(!out.contains("use \"git add"));
    }

    #[test]
    fn logs_condense_normalizes_and_counts() {
        let src = "\
2026-01-01T10:00:01Z ERROR req=550e8400-e29b-41d4-a716-446655440000 from 10.0.0.1 took 12ms
2026-01-01T10:00:02Z ERROR req=550e8400-e29b-41d4-a716-446655440099 from 10.0.0.2 took 45ms
2026-01-01T10:00:03Z INFO ready addr=0xdeadbeef
";
        let res = condense_logs(src, true, true, None, false);
        assert_eq!(res.total_lines, 3);
        assert_eq!(res.unique_groups, 2);
        assert!(res.text.contains("[x2] <TS> ERROR req=<UUID> from <IP> took <DUR>"));
        assert!(res.text.contains("<TS> INFO ready addr=<HEX>"));
    }
}
