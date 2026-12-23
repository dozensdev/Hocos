//! Glob matching: `*` (within a path segment), `?`, `[abc]`/`[!abc]`,
//! `**` (across segments, with `**/` matching zero or more directories),
//! backslash escapes.

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = text.chars().collect();
    let mut memo = vec![0u8; (p.len() + 1) * (s.len() + 1)];
    fn m(p: &[char], s: &[char], i: usize, j: usize, memo: &mut Vec<u8>) -> bool {
        let idx = i * (s.len() + 1) + j;
        if memo[idx] != 0 {
            return memo[idx] == 2;
        }
        let res = if i == p.len() {
            j == s.len()
        } else {
            match p[i] {
                '*' => {
                    if i + 1 < p.len() && p[i + 1] == '*' {
                        let mut k = i + 2;
                        while k < p.len() && p[k] == '*' {
                            k += 1;
                        }
                        if k < p.len() && p[k] == '/' {
                            // `**/` matches zero or more directories.
                            m(p, s, k + 1, j, memo) || (j < s.len() && m(p, s, i, j + 1, memo))
                        } else {
                            m(p, s, k, j, memo) || (j < s.len() && m(p, s, i, j + 1, memo))
                        }
                    } else {
                        m(p, s, i + 1, j, memo) || (j < s.len() && s[j] != '/' && m(p, s, i, j + 1, memo))
                    }
                }
                '?' => j < s.len() && s[j] != '/' && m(p, s, i + 1, j + 1, memo),
                '[' => {
                    let mut k = i + 1;
                    let negate = k < p.len() && (p[k] == '!' || p[k] == '^');
                    if negate {
                        k += 1;
                    }
                    let class_start = k;
                    let mut matched = false;
                    if j < s.len() {
                        let c = s[j];
                        let mut first = true;
                        while k < p.len() {
                            if p[k] == ']' && !first {
                                break;
                            }
                            first = false;
                            // Range a-z
                            if k + 2 < p.len() && p[k + 1] == '-' && p[k + 2] != ']' {
                                if c >= p[k] && c <= p[k + 2] {
                                    matched = true;
                                }
                                k += 3;
                            } else {
                                if p[k] == '\\' && k + 1 < p.len() {
                                    k += 1;
                                }
                                if p[k] == c {
                                    matched = true;
                                }
                                k += 1;
                            }
                        }
                        if k >= p.len() || k == class_start {
                            // No closing bracket: treat '[' literally.
                            if c == '[' {
                                matched = !negate;
                            }
                        }
                        if negate {
                            matched = !matched;
                        }
                    } else {
                        let mut depth = 0;
                        while k < p.len() {
                            if p[k] == ']' && depth > 0 {
                                break;
                            }
                            depth += 1;
                            k += 1;
                        }
                    }
                    matched && k < p.len() && p[k] == ']' && m(p, s, k + 1, j + 1, memo)
                }
                '\\' if i + 1 < p.len() => j < s.len() && p[i + 1] == s[j] && m(p, s, i + 2, j + 1, memo),
                c => j < s.len() && c == s[j] && m(p, s, i + 1, j + 1, memo),
            }
        };
        memo[idx] = if res { 2 } else { 1 };
        res
    }
    m(&p, &s, 0, 0, &mut memo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("src/*.rs", "src/main.rs"));
        assert!(glob_match("src/**/*.rs", "src/main.rs"));
        assert!(glob_match("src/**/*.rs", "src/a/b/main.rs"));
        assert!(!glob_match("src/**/*.rs", "tests/main.rs"));
        assert!(glob_match("**/*.txt", "a/b/c.txt"));
        assert!(glob_match("**/*.txt", "c.txt"));
        assert!(glob_match("file?.txt", "file1.txt"));
        assert!(!glob_match("file?.txt", "file10.txt"));
        assert!(glob_match("[a-c]x", "bx"));
        assert!(!glob_match("[a-c]x", "dx"));
        assert!(glob_match("[!0-9]x", "ax"));
        assert!(!glob_match("[!0-9]x", "5x"));
        assert!(glob_match("a\\*b", "a*b"));
        assert!(!glob_match("a\\*b", "axb"));
        assert!(glob_match("*", "anything"));
        assert!(!glob_match("*", "a/b"));
        assert!(glob_match("**", "a/b/c"));
    }
}
