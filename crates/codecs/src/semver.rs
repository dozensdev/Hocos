//! Semantic Versioning 2.0.0 parsing, comparison and bumping.

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<String>,
    pub build: Vec<String>,
}

impl SemVer {
    pub fn parse(input: &str) -> Result<SemVer, String> {
        let s = input.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        if s.is_empty() {
            return Err("empty version string".into());
        }
        let (rest, build_part) = match s.split_once('+') {
            Some((a, b)) => (a, Some(b)),
            None => (s, None),
        };
        let (core, pre_part) = match rest.split_once('-') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        let nums: Vec<&str> = core.split('.').collect();
        if nums.len() != 3 {
            return Err(format!("invalid semantic version '{}': expected MAJOR.MINOR.PATCH", input));
        }
        let parse_num = |t: &str, what: &str| -> Result<u64, String> {
            if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("invalid {} version in '{}'", what, input));
            }
            if t.len() > 1 && t.starts_with('0') {
                return Err(format!("leading zeros are not allowed in '{}'", input));
            }
            t.parse::<u64>().map_err(|_| format!("{} version is too large in '{}'", what, input))
        };
        let major = parse_num(nums[0], "major")?;
        let minor = parse_num(nums[1], "minor")?;
        let patch = parse_num(nums[2], "patch")?;
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_part {
            if pre.is_empty() {
                return Err(format!("empty prerelease in '{}'", input));
            }
            for ident in pre.split('.') {
                if ident.is_empty() || !ident.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(format!("invalid prerelease identifier '{}' in '{}'", ident, input));
                }
                if ident.bytes().all(|b| b.is_ascii_digit()) && ident.len() > 1 && ident.starts_with('0') {
                    return Err(format!("numeric prerelease identifier '{}' has a leading zero", ident));
                }
                prerelease.push(ident.to_string());
            }
        }
        let mut build = Vec::new();
        if let Some(b) = build_part {
            if b.is_empty() {
                return Err(format!("empty build metadata in '{}'", input));
            }
            for ident in b.split('.') {
                if ident.is_empty() || !ident.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(format!("invalid build identifier '{}' in '{}'", ident, input));
                }
                build.push(ident.to_string());
            }
        }
        Ok(SemVer { major, minor, patch, prerelease, build })
    }

    pub fn precedence(&self, other: &SemVer) -> Ordering {
        let core = (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater, // release > prerelease
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                    let an = a.bytes().all(|c| c.is_ascii_digit());
                    let bn = b.bytes().all(|c| c.is_ascii_digit());
                    let ord = match (an, bn) {
                        (true, true) => a.len().cmp(&b.len()).then(a.cmp(b)),
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        (false, false) => a.cmp(b),
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }

    pub fn bump(&self, part: &str) -> Result<SemVer, String> {
        let mut out = self.clone();
        match part.to_ascii_lowercase().as_str() {
            "major" => {
                out.major += 1;
                out.minor = 0;
                out.patch = 0;
                out.prerelease.clear();
                out.build.clear();
            }
            "minor" => {
                out.minor += 1;
                out.patch = 0;
                out.prerelease.clear();
                out.build.clear();
            }
            "patch" => {
                out.patch += 1;
                out.prerelease.clear();
                out.build.clear();
            }
            "prerelease" | "pre" => {
                out.build.clear();
                if out.prerelease.is_empty() {
                    out.prerelease = vec!["0".into()];
                } else {
                    // Increment the last numeric identifier, or append 0.
                    let mut done = false;
                    for ident in out.prerelease.iter_mut().rev() {
                        if ident.bytes().all(|b| b.is_ascii_digit()) {
                            let n: u128 = ident.parse().unwrap_or(0);
                            *ident = (n + 1).to_string();
                            done = true;
                            break;
                        }
                    }
                    if !done {
                        out.prerelease.push("0".into());
                    }
                }
            }
            "release" => {
                out.prerelease.clear();
                out.build.clear();
            }
            other => return Err(format!("unknown version part '{}': use major, minor, patch or prerelease", other)),
        }
        Ok(out)
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        if !self.build.is_empty() {
            write!(f, "+{}", self.build.join("."))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        let v = SemVer::parse("v1.2.3-alpha.1+build.456").unwrap();
        assert_eq!((v.major, v.minor, v.patch), (1, 2, 3));
        assert_eq!(v.prerelease, vec!["alpha", "1"]);
        assert_eq!(v.build, vec!["build", "456"]);
        assert_eq!(v.to_string(), "1.2.3-alpha.1+build.456");
        assert!(SemVer::parse("1.2").is_err());
        assert!(SemVer::parse("01.2.3").is_err());
        assert!(SemVer::parse("1.2.3-").is_err());
        assert!(SemVer::parse("1.2.3-01").is_err());
        assert!(SemVer::parse("1.2.3+").is_err());
        assert!(SemVer::parse("a.b.c").is_err());
    }

    #[test]
    fn precedence() {
        let order = ["1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0", "1.0.1", "1.1.0", "2.0.0"];
        for i in 0..order.len() {
            for j in 0..order.len() {
                let a = SemVer::parse(order[i]).unwrap();
                let b = SemVer::parse(order[j]).unwrap();
                assert_eq!(a.precedence(&b), i.cmp(&j), "{} vs {}", order[i], order[j]);
            }
        }
        // build metadata ignored
        assert_eq!(SemVer::parse("1.0.0+a").unwrap().precedence(&SemVer::parse("1.0.0+b").unwrap()), Ordering::Equal);
    }

    #[test]
    fn bumping() {
        let v = SemVer::parse("1.2.3").unwrap();
        assert_eq!(v.bump("major").unwrap().to_string(), "2.0.0");
        assert_eq!(v.bump("minor").unwrap().to_string(), "1.3.0");
        assert_eq!(v.bump("patch").unwrap().to_string(), "1.2.4");
        assert_eq!(v.bump("prerelease").unwrap().to_string(), "1.2.3-0");
        let pre = SemVer::parse("1.2.3-rc.1").unwrap();
        assert_eq!(pre.bump("prerelease").unwrap().to_string(), "1.2.3-rc.2");
        assert_eq!(pre.bump("patch").unwrap().to_string(), "1.2.4");
        assert!(v.bump("nope").is_err());
    }
}
