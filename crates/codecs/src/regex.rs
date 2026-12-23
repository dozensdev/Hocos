//! A compact, dependency-free regular expression engine.
//!
//! Supported: literals (Unicode), `.`, character classes with ranges and
//! shorthands, `^`/`$` anchors, `\b`/`\B`, groups (capturing, non-capturing,
//! named), alternation, greedy/lazy quantifiers (`* + ? {n,m}`), backreferences,
//! flags `i` (case-insensitive), `m` (multiline), `s` (dot matches newline),
//! `x` (extended: ignore whitespace/comments), inline `(?i)` / `(?i:...)`.
//! Matching is a bounded backtracking matcher: catastrophic patterns return an
//! error instead of hanging.

use std::cell::Cell;

#[derive(Clone, Debug)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class { negated: bool, items: Vec<ClassItem> },
    StartAnchor,
    EndAnchor,
    WordBoundary(bool),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32>, greedy: bool },
    Group { index: Option<usize>, node: Box<Node> },
    Backref(usize),
}

const DEFAULT_BUDGET: u64 = 1_000_000;

#[derive(Debug)]
pub struct Regex {
    ast: Node,
    ngroups: usize,
    ci: bool,
    multiline: bool,
    dotall: bool,
    named: Vec<(String, usize)>,
    budget: u64,
    anchored_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct Captures {
    pub groups: Vec<Option<(usize, usize)>>,
    named: Vec<(String, usize)>,
}

impl Captures {
    pub fn get(&self, i: usize) -> Option<(usize, usize)> {
        self.groups.get(i).copied().flatten()
    }
    pub fn group<'a>(&self, text: &'a str, i: usize) -> Option<&'a str> {
        self.get(i).map(|(s, e)| &text[s..e])
    }
    pub fn named<'a>(&self, text: &'a str, name: &str) -> Option<&'a str> {
        let idx = self.named.iter().find(|(n, _)| n == name).map(|(_, i)| *i)?;
        self.group(text, idx)
    }
    pub fn len(&self) -> usize {
        self.groups.len()
    }
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

struct Parser {
    c: Vec<char>,
    i: usize,
    ci: bool,
    multiline: bool,
    dotall: bool,
    extended: bool,
    ngroups: usize,
    named: Vec<(String, usize)>,
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, String> {
        Self::new_with_flags(pattern, "")
    }

    /// Flags: `i` case-insensitive, `m` multiline, `s` dotall, `x` extended.
    pub fn new_with_flags(pattern: &str, flags: &str) -> Result<Regex, String> {
        let mut p = Parser {
            c: pattern.chars().collect(),
            i: 0,
            ci: false,
            multiline: false,
            dotall: false,
            extended: false,
            ngroups: 0,
            named: Vec::new(),
        };
        for f in flags.chars() {
            match f {
                'i' => p.ci = true,
                'm' => p.multiline = true,
                's' => p.dotall = true,
                'x' => p.extended = true,
                'g' => {}
                other => return Err(format!("unknown regex flag '{}'", other)),
            }
        }
        let ast = p.parse_alt(0)?;
        if p.i < p.c.len() {
            return Err(format!("unexpected '{}' at position {}", p.c[p.i], p.i + 1));
        }
        if p.ngroups > 99 {
            return Err("too many capture groups (max 99)".into());
        }
        let mut r = Regex {
            ast,
            ngroups: p.ngroups,
            ci: p.ci,
            multiline: p.multiline,
            dotall: p.dotall,
            named: p.named,
            budget: DEFAULT_BUDGET,
            anchored_start: false,
        };
        r.anchored_start = starts_with_anchor(&r.ast) && !r.multiline;
        Ok(r)
    }

    /// Override the backtracking step budget (default 1,000,000 per start position).
    pub fn with_budget(mut self, budget: u64) -> Self {
        self.budget = budget.max(1000);
        self
    }

    pub fn is_match(&self, text: &str) -> bool {
        matches!(self.try_find(text), Ok(Some(_)))
    }

    /// Number of capture groups (excluding group 0).
    pub fn group_count(&self) -> usize {
        self.ngroups
    }

    /// Named groups as (name, group index).
    pub fn named_groups(&self) -> Vec<(String, usize)> {
        self.named.clone()
    }

    pub fn find(&self, text: &str) -> Option<Match> {
        self.try_find(text).ok().flatten()
    }

    pub fn try_find(&self, text: &str) -> Result<Option<Match>, String> {
        let chars = Chars::new(text);
        match self.match_from(&chars.chars, 0)? {
            Some(cap) => {
                let (s, e) = cap.groups[0].unwrap();
                Ok(Some(Match { start: chars.offsets[s], end: chars.offsets[e] }))
            }
            None => Ok(None),
        }
    }

    /// All non-overlapping matches as byte ranges.
    pub fn find_all(&self, text: &str, limit: Option<usize>) -> Vec<Match> {
        self.try_find_all(text, limit).unwrap_or_default()
    }

    pub fn try_find_all(&self, text: &str, limit: Option<usize>) -> Result<Vec<Match>, String> {
        let chars = Chars::new(text);
        let mut out = Vec::new();
        for cap in self.try_captures_all_chars(&chars, limit)? {
            let (s, e) = cap.groups[0].unwrap();
            out.push(Match { start: chars.offsets[s], end: chars.offsets[e] });
        }
        Ok(out)
    }

    pub fn captures(&self, text: &str) -> Option<Captures> {
        self.try_captures(text).ok().flatten()
    }

    pub fn try_captures(&self, text: &str) -> Result<Option<Captures>, String> {
        let chars = Chars::new(text);
        match self.match_from(&chars.chars, 0)? {
            Some(cap) => Ok(Some(self.to_byte_captures(cap, &chars))),
            None => Ok(None),
        }
    }

    pub fn captures_all(&self, text: &str, limit: Option<usize>) -> Vec<Captures> {
        self.try_captures_all(text, limit).unwrap_or_default()
    }

    pub fn try_captures_all(&self, text: &str, limit: Option<usize>) -> Result<Vec<Captures>, String> {
        let chars = Chars::new(text);
        let caps = self.try_captures_all_chars(&chars, limit)?;
        Ok(caps.into_iter().map(|c| self.to_byte_captures(c, &chars)).collect())
    }

    fn to_byte_captures(&self, mut cap: Captures, chars: &Chars) -> Captures {
        for g in cap.groups.iter_mut() {
            if let Some((s, e)) = g {
                *g = Some((chars.offsets[*s], chars.offsets[*e]));
            }
        }
        cap
    }

    fn try_captures_all_chars(&self, chars: &Chars, limit: Option<usize>) -> Result<Vec<Captures>, String> {
        let mut out = Vec::new();
        let n = chars.chars.len();
        let mut pos = 0usize;
        while pos <= n {
            if let Some(cap) = self.match_from(&chars.chars, pos)? {
                let (s, e) = cap.groups[0].unwrap();
                out.push(cap);
                if let Some(l) = limit {
                    if out.len() >= l {
                        break;
                    }
                }
                if e == s {
                    pos = e + 1;
                } else {
                    pos = e;
                }
            } else {
                break;
            }
        }
        Ok(out)
    }

    /// Replace matches. `limit` = None replaces all occurrences.
    /// Replacement supports `$0`..`$99`, `${name}`, `$name`, `$$`, and `\n \t \\`.
    pub fn replace(&self, text: &str, replacement: &str, limit: Option<usize>) -> Result<String, String> {
        let chars = Chars::new(text);
        let caps = self.try_captures_all_chars(&chars, None)?;
        let mut out = String::with_capacity(text.len());
        let mut last = 0usize; // char index
        let mut count = 0usize;
        for cap in &caps {
            if let Some(l) = limit {
                if count >= l {
                    break;
                }
            }
            let (s, e) = cap.groups[0].unwrap();
            for &c in &chars.chars[last..s] {
                out.push(c);
            }
            self.expand_replacement(replacement, cap, &chars.chars, &mut out);
            last = e;
            count += 1;
        }
        for &c in &chars.chars[last..] {
            out.push(c);
        }
        Ok(out)
    }

    pub fn split(&self, text: &str) -> Vec<String> {
        let chars = Chars::new(text);
        let caps = self.try_captures_all_chars(&chars, None).unwrap_or_default();
        let mut out = Vec::new();
        let mut last = 0usize;
        for cap in &caps {
            let (s, e) = cap.groups[0].unwrap();
            out.push(chars.chars[last..s].iter().collect());
            last = e;
        }
        out.push(chars.chars[last..].iter().collect());
        out
    }

    fn expand_replacement(&self, rep: &str, cap: &Captures, text_chars: &[char], out: &mut String) {
        let rc: Vec<char> = rep.chars().collect();
        let mut i = 0;
        while i < rc.len() {
            match rc[i] {
                '\\' if i + 1 < rc.len() => {
                    i += 1;
                    match rc[i] {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '\\' => out.push('\\'),
                        '$' => out.push('$'),
                        c => {
                            out.push('\\');
                            out.push(c);
                        }
                    }
                    i += 1;
                }
                '$' => {
                    if i + 1 < rc.len() && rc[i + 1] == '$' {
                        out.push('$');
                        i += 2;
                        continue;
                    }
                    if i + 1 < rc.len() && rc[i + 1] == '{' {
                        if let Some(close) = rc[i + 2..].iter().position(|&c| c == '}') {
                            let name: String = rc[i + 2..i + 2 + close].iter().collect();
                            self.push_group_ref(&name, cap, text_chars, out);
                            i = i + 2 + close + 1;
                            continue;
                        }
                    }
                    let mut j = i + 1;
                    while j < rc.len() && (rc[j].is_ascii_alphanumeric() || rc[j] == '_') {
                        j += 1;
                    }
                    if j > i + 1 {
                        let name: String = rc[i + 1..j].iter().collect();
                        self.push_group_ref(&name, cap, text_chars, out);
                        i = j;
                        continue;
                    }
                    out.push('$');
                    i += 1;
                }
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
    }

    fn push_group_ref(&self, name: &str, cap: &Captures, text_chars: &[char], out: &mut String) {
        let idx = if let Ok(n) = name.parse::<usize>() {
            Some(n)
        } else {
            cap.named.iter().find(|(n, _)| n == name).map(|(_, i)| *i)
        };
        if let Some(i) = idx {
            if let Some((s, e)) = cap.groups.get(i).copied().flatten() {
                for &c in &text_chars[s..e] {
                    out.push(c);
                }
            }
        }
    }

    fn match_from(&self, s: &[char], from: usize) -> Result<Option<Captures>, String> {
        let n = s.len();
        let mut start = from;
        loop {
            if start > n {
                return Ok(None);
            }
            let mut groups: Groups = vec![None; self.ngroups + 1];
            let steps = Cell::new(0u64);
            let mut end_found: Option<usize> = None;
            let matched = self.eval(&self.ast, s, start, &mut groups, &steps, &mut |end, _g| {
                end_found = Some(end);
                Ok(true)
            })?;
            if matched {
                groups[0] = Some((start, end_found.unwrap_or(start)));
                return Ok(Some(Captures { groups, named: self.named.clone() }));
            }
            if self.anchored_start {
                return Ok(None);
            }
            start += 1;
        }
    }

    fn eval(
        &self,
        node: &Node,
        s: &[char],
        pos: usize,
        g: &mut Groups,
        steps: &Cell<u64>,
        k: &mut dyn FnMut(usize, &mut Groups) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let step_count = steps.get() + 1;
        steps.set(step_count);
        if step_count > self.budget {
            return Err("regex is too complex: backtracking limit exceeded (simplify the pattern or input)".into());
        }
        match node {
            Node::Empty => k(pos, g),
            Node::Char(c) => {
                if pos < s.len() && char_eq(*c, s[pos], self.ci) {
                    k(pos + 1, g)
                } else {
                    Ok(false)
                }
            }
            Node::Any => {
                if pos < s.len() && (self.dotall || s[pos] != '\n') {
                    k(pos + 1, g)
                } else {
                    Ok(false)
                }
            }
            Node::Class { negated, items } => {
                if pos < s.len() && self.class_match(*negated, items, s[pos]) {
                    k(pos + 1, g)
                } else {
                    Ok(false)
                }
            }
            Node::StartAnchor => {
                let ok = pos == 0 || (self.multiline && s[pos - 1] == '\n');
                if ok {
                    k(pos, g)
                } else {
                    Ok(false)
                }
            }
            Node::EndAnchor => {
                let ok = pos == s.len() || (self.multiline && s[pos] == '\n');
                if ok {
                    k(pos, g)
                } else {
                    Ok(false)
                }
            }
            Node::WordBoundary(negated) => {
                let left = pos > 0 && is_word(s[pos - 1]);
                let right = pos < s.len() && is_word(s[pos]);
                let boundary = left != right;
                if boundary != *negated {
                    k(pos, g)
                } else {
                    Ok(false)
                }
            }
            Node::Seq(items) => self.eval_seq(items, 0, s, pos, g, steps, k),
            Node::Alt(alts) => {
                for a in alts {
                    let mut gg = g.clone();
                    if self.eval(a, s, pos, &mut gg, steps, k)? {
                        *g = gg;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Node::Group { index, node } => match index {
                None => self.eval(node, s, pos, g, steps, k),
                Some(idx) => {
                    let idx = *idx;
                    let start = pos;
                    let matched = self.eval(node, s, pos, g, steps, &mut |end, gg| {
                        let old = gg[idx];
                        gg[idx] = Some((start, end));
                        match k(end, gg) {
                            Ok(true) => Ok(true),
                            other => {
                                gg[idx] = old;
                                other
                            }
                        }
                    })?;
                    Ok(matched)
                }
            },
            Node::Repeat { node, min, max, greedy } => {
                self.eval_repeat(node, *min, *max, *greedy, 0, s, pos, g, steps, k)
            }
            Node::Backref(i) => {
                let (st, en) = match g.get(*i).and_then(|x| *x) {
                    Some(v) => v,
                    None => return Ok(false),
                };
                let len = en - st;
                if pos + len <= s.len() {
                    for j in 0..len {
                        if !char_eq(s[st + j], s[pos + j], self.ci) {
                            return Ok(false);
                        }
                    }
                    k(pos + len, g)
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn eval_seq(
        &self,
        items: &[Node],
        idx: usize,
        s: &[char],
        pos: usize,
        g: &mut Groups,
        steps: &Cell<u64>,
        k: &mut dyn FnMut(usize, &mut Groups) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if idx >= items.len() {
            return k(pos, g);
        }
        if idx + 1 == items.len() {
            return self.eval(&items[idx], s, pos, g, steps, k);
        }
        self.eval(&items[idx], s, pos, g, steps, &mut |p2, g2| {
            self.eval_seq(items, idx + 1, s, p2, g2, steps, k)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_repeat(
        &self,
        node: &Node,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        count: u32,
        s: &[char],
        pos: usize,
        g: &mut Groups,
        steps: &Cell<u64>,
        k: &mut dyn FnMut(usize, &mut Groups) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if count < min {
            return self.eval(node, s, pos, g, steps, &mut |p2, g2| {
                if p2 == pos {
                    if count + 1 >= min {
                        return k(p2, g2);
                    }
                }
                self.eval_repeat(node, min, max, greedy, count + 1, s, p2, g2, steps, k)
            });
        }
        let can_more = max.map(|m| count < m).unwrap_or(true);
        if !can_more {
            return k(pos, g);
        }
        if greedy {
            let matched = self.eval(node, s, pos, g, steps, &mut |p2, g2| {
                if p2 == pos {
                    return Ok(false);
                }
                self.eval_repeat(node, min, max, greedy, count + 1, s, p2, g2, steps, k)
            })?;
            if matched {
                return Ok(true);
            }
            k(pos, g)
        } else {
            if k(pos, g)? {
                return Ok(true);
            }
            self.eval(node, s, pos, g, steps, &mut |p2, g2| {
                if p2 == pos {
                    return Ok(false);
                }
                self.eval_repeat(node, min, max, greedy, count + 1, s, p2, g2, steps, k)
            })
        }
    }

    fn class_match(&self, negated: bool, items: &[ClassItem], c: char) -> bool {
        let mut m = false;
        for it in items {
            m = m
                || match it {
                    ClassItem::Char(x) => char_eq(*x, c, self.ci),
                    ClassItem::Range(a, b) => range_match(*a, *b, c, self.ci),
                    ClassItem::Digit => c.is_ascii_digit(),
                    ClassItem::NotDigit => !c.is_ascii_digit(),
                    ClassItem::Word => is_word(c),
                    ClassItem::NotWord => !is_word(c),
                    ClassItem::Space => c.is_whitespace(),
                    ClassItem::NotSpace => !c.is_whitespace(),
                };
        }
        m != negated
    }
}

type Groups = Vec<Option<(usize, usize)>>;

fn starts_with_anchor(node: &Node) -> bool {
    match node {
        Node::StartAnchor => true,
        Node::Seq(items) => items.first().map(starts_with_anchor).unwrap_or(false),
        Node::Group { node, .. } => starts_with_anchor(node),
        Node::Alt(alts) => !alts.is_empty() && alts.iter().all(starts_with_anchor),
        _ => false,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn char_eq(a: char, b: char, ci: bool) -> bool {
    if a == b {
        true
    } else if ci {
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(&b)
        } else {
            a.to_lowercase().eq(b.to_lowercase())
        }
    } else {
        false
    }
}

fn range_match(a: char, b: char, c: char, ci: bool) -> bool {
    if ci && a.is_ascii() && b.is_ascii() && c.is_ascii() {
        let lc = c.to_ascii_lowercase();
        lc >= a.to_ascii_lowercase() && lc <= b.to_ascii_lowercase()
    } else {
        c >= a && c <= b
    }
}

struct Chars {
    chars: Vec<char>,
    offsets: Vec<usize>,
}

impl Chars {
    fn new(s: &str) -> Self {
        let mut chars = Vec::with_capacity(s.len().min(1 << 20));
        let mut offsets = Vec::with_capacity(chars.capacity() + 1);
        for (off, c) in s.char_indices() {
            offsets.push(off);
            chars.push(c);
        }
        offsets.push(s.len());
        Chars { chars, offsets }
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

impl Parser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.i += 1;
        }
        c
    }
    fn skip_extended(&mut self) {
        if !self.extended {
            return;
        }
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => self.i += 1,
                Some('#') => {
                    while let Some(c) = self.peek() {
                        self.i += 1;
                        if c == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn parse_alt(&mut self, depth: usize) -> Result<Node, String> {
        if depth > 200 {
            return Err("regex pattern is nested too deeply".into());
        }
        let mut alts = vec![self.parse_seq(depth)?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.parse_seq(depth)?);
        }
        if alts.len() == 1 {
            Ok(alts.pop().unwrap())
        } else {
            Ok(Node::Alt(alts))
        }
    }

    fn parse_seq(&mut self, depth: usize) -> Result<Node, String> {
        let mut items: Vec<Node> = Vec::new();
        loop {
            self.skip_extended();
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            items.push(self.parse_term(depth)?);
        }
        match items.len() {
            0 => Ok(Node::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(Node::Seq(items)),
        }
    }

    fn parse_term(&mut self, depth: usize) -> Result<Node, String> {
        let atom = self.parse_atom(depth)?;
        self.skip_extended();
        let mut node = atom;
        loop {
            let mut greedy = true;
            let quant: Option<(u32, Option<u32>)>;
            match self.peek() {
                Some('*') => {
                    self.i += 1;
                    quant = Some((0, None));
                }
                Some('+') => {
                    self.i += 1;
                    quant = Some((1, None));
                }
                Some('?') => {
                    self.i += 1;
                    quant = Some((0, Some(1)));
                }
                Some('{') => {
                    let save = self.i;
                    self.i += 1;
                    if let Some(q) = self.try_parse_brace_quant() {
                        quant = Some(q);
                    } else {
                        self.i = save;
                        break;
                    }
                }
                _ => break,
            }
            if quant.is_none() {
                break;
            }
            if self.peek() == Some('?') {
                self.i += 1;
                greedy = false;
            }
            if let Some((min, max)) = quant {
                if let Some(m) = max {
                    if m < min {
                        return Err("quantifier bounds are inverted (min > max)".into());
                    }
                }
                node = Node::Repeat { node: Box::new(node), min, max, greedy };
            }
            // A second quantifier directly after is allowed but usually a mistake; loop handles it
            // with matching semantics similar to stacked repetition.
        }
        Ok(node)
    }

    fn try_parse_brace_quant(&mut self) -> Option<(u32, Option<u32>)> {
        let start = self.i;
        let mut min_s = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                min_s.push(c);
                self.i += 1;
            } else {
                break;
            }
        }
        if min_s.is_empty() {
            self.i = start;
            return None;
        }
        let min: u32 = min_s.parse().ok()?;
        let max = match self.peek() {
            Some('}') => {
                self.i += 1;
                Some(min)
            }
            Some(',') => {
                self.i += 1;
                let mut max_s = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        max_s.push(c);
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                if self.peek() != Some('}') {
                    self.i = start;
                    return None;
                }
                self.i += 1;
                if max_s.is_empty() {
                    None
                } else {
                    Some(max_s.parse().ok()?)
                }
            }
            _ => {
                self.i = start;
                return None;
            }
        };
        Some((min, max))
    }

    fn parse_atom(&mut self, depth: usize) -> Result<Node, String> {
        let c = match self.bump() {
            Some(c) => c,
            None => return Err("unexpected end of pattern".into()),
        };
        match c {
            '(' => self.parse_group(depth),
            '[' => self.parse_class(),
            '.' => Ok(Node::Any),
            '^' => Ok(Node::StartAnchor),
            '$' => Ok(Node::EndAnchor),
            '*' | '+' | '?' => Err(format!("quantifier '{}' has nothing to repeat", c)),
            '\\' => self.parse_escape(),
            ']' | '}' => Ok(Node::Char(c)),
            other => Ok(Node::Char(other)),
        }
    }

    fn parse_group(&mut self, depth: usize) -> Result<Node, String> {
        if self.peek() == Some('?') {
            self.i += 1;
            match self.peek() {
                Some(':') => {
                    self.i += 1;
                    let inner = self.parse_alt(depth + 1)?;
                    if self.bump() != Some(')') {
                        return Err("unterminated group: missing ')'".into());
                    }
                    return Ok(Node::Group { index: None, node: Box::new(inner) });
                }
                Some('P') if self.c.get(self.i + 1) == Some(&'<') => {
                    self.i += 2;
                    return self.parse_named_group(depth);
                }
                Some('<') => {
                    // (?<name>...) named group; (?<= / (?<! are lookbehinds (unsupported)
                    if matches!(self.c.get(self.i + 1), Some('=') | Some('!')) {
                        return Err("lookbehind assertions are not supported by this regex engine".into());
                    }
                    self.i += 1;
                    return self.parse_named_group(depth);
                }
                Some('=') | Some('!') => {
                    return Err("lookahead assertions are not supported by this regex engine".into());
                }
                _ => return self.parse_flag_group(depth),
            }
        }
        self.ngroups += 1;
        if self.ngroups > 99 {
            return Err("too many capture groups (max 99)".into());
        }
        let idx = self.ngroups;
        let inner = self.parse_alt(depth + 1)?;
        if self.bump() != Some(')') {
            return Err("unterminated group: missing ')'".into());
        }
        Ok(Node::Group { index: Some(idx), node: Box::new(inner) })
    }

    fn parse_named_group(&mut self, depth: usize) -> Result<Node, String> {
        let mut name = String::new();
        loop {
            match self.bump() {
                Some('>') => break,
                Some(c) if c.is_alphanumeric() || c == '_' => name.push(c),
                Some(c) => return Err(format!("invalid character '{}' in group name", c)),
                None => return Err("unterminated group name".into()),
            }
        }
        if name.is_empty() {
            return Err("empty group name".into());
        }
        if self.named.iter().any(|(n, _)| *n == name) {
            return Err(format!("duplicate group name '{}'", name));
        }
        self.ngroups += 1;
        if self.ngroups > 99 {
            return Err("too many capture groups (max 99)".into());
        }
        let idx = self.ngroups;
        self.named.push((name, idx));
        let inner = self.parse_alt(depth + 1)?;
        if self.bump() != Some(')') {
            return Err("unterminated group: missing ')'".into());
        }
        Ok(Node::Group { index: Some(idx), node: Box::new(inner) })
    }

    fn parse_flag_group(&mut self, depth: usize) -> Result<Node, String> {
        let saved = (self.ci, self.multiline, self.dotall, self.extended);
        let mut negate = false;
        loop {
            match self.peek() {
                Some('i') => { self.i += 1; self.ci = !negate; }
                Some('m') => { self.i += 1; self.multiline = !negate; }
                Some('s') => { self.i += 1; self.dotall = !negate; }
                Some('x') => { self.i += 1; self.extended = !negate; }
                Some('-') => { self.i += 1; negate = true; }
                Some(')') => {
                    self.i += 1;
                    return Ok(Node::Empty);
                }
                Some(':') => {
                    self.i += 1;
                    let inner = self.parse_alt(depth + 1)?;
                    if self.bump() != Some(')') {
                        return Err("unterminated group: missing ')'".into());
                    }
                    self.ci = saved.0;
                    self.multiline = saved.1;
                    self.dotall = saved.2;
                    self.extended = saved.3;
                    return Ok(Node::Group { index: None, node: Box::new(inner) });
                }
                Some(c) => return Err(format!("unsupported group syntax '(?{}'", c)),
                None => return Err("unterminated group".into()),
            }
        }
    }

    fn parse_escape(&mut self) -> Result<Node, String> {
        let c = self.bump().ok_or("trailing backslash in pattern")?;
        let class_node = |items: Vec<ClassItem>| Node::Class { negated: false, items };
        Ok(match c {
            'd' => class_node(vec![ClassItem::Digit]),
            'D' => class_node(vec![ClassItem::NotDigit]),
            'w' => class_node(vec![ClassItem::Word]),
            'W' => class_node(vec![ClassItem::NotWord]),
            's' => class_node(vec![ClassItem::Space]),
            'S' => class_node(vec![ClassItem::NotSpace]),
            'b' => Node::WordBoundary(false),
            'B' => Node::WordBoundary(true),
            'A' => Node::StartAnchor,
            'z' | 'Z' => Node::EndAnchor,
            '1'..='9' => {
                let mut n = c.to_digit(10).unwrap() as usize;
                while let Some(d) = self.peek().and_then(|d| d.to_digit(10)) {
                    let cand = n * 10 + d as usize;
                    if cand <= self.ngroups {
                        n = cand;
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                Node::Backref(n)
            }
            other => Node::Char(self.escape_char(other)?),
        })
    }

    fn escape_char(&mut self, c: char) -> Result<char, String> {
        Ok(match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'f' => '\u{0c}',
            'v' => '\u{0b}',
            '0' => '\0',
            'x' => {
                let h = self.take_hex(2)?;
                char::from_u32(h).ok_or("invalid \\x code point")?
            }
            'u' => {
                if self.peek() == Some('{') {
                    self.i += 1;
                    let mut hex = String::new();
                    while let Some(ch) = self.peek() {
                        if ch == '}' {
                            self.i += 1;
                            break;
                        }
                        hex.push(ch);
                        self.i += 1;
                    }
                    let v = u32::from_str_radix(&hex, 16).map_err(|_| "invalid \\u{...} escape")?;
                    char::from_u32(v).ok_or("invalid \\u code point")?
                } else {
                    let h = self.take_hex(4)?;
                    char::from_u32(h).ok_or("invalid \\u code point")?
                }
            }
            other => other,
        })
    }

    fn take_hex(&mut self, n: usize) -> Result<u32, String> {
        let mut v: u32 = 0;
        for _ in 0..n {
            let c = self.bump().ok_or("truncated hex escape")?;
            let d = c.to_digit(16).ok_or_else(|| format!("invalid hex digit '{}' in escape", c))?;
            v = v * 16 + d;
        }
        Ok(v)
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let negated = if self.peek() == Some('^') {
            self.i += 1;
            true
        } else {
            false
        };
        let mut items: Vec<ClassItem> = Vec::new();
        let mut first = true;
        loop {
            let c = match self.peek() {
                None => return Err("unterminated character class: missing ']'".into()),
                Some(']') if !first => {
                    self.i += 1;
                    break;
                }
                Some(_) => self.bump().unwrap(),
            };
            first = false;
            if c == ']' {
                items.push(ClassItem::Char(']'));
                continue;
            }
            let atom = self.parse_class_atom(c)?;
            // Range?
            if self.peek() == Some('-') && self.c.get(self.i + 1).map(|&n| n != ']').unwrap_or(false) {
                if let ClassItem::Char(a) = atom {
                    let save = self.i;
                    self.i += 1; // '-'
                    let next = match self.bump() {
                        Some(nc) => nc,
                        None => return Err("unterminated character class".into()),
                    };
                    let b = match self.parse_class_atom(next)? {
                        ClassItem::Char(b) => b,
                        _ => {
                            // e.g. [a-\d] treat '-' literally
                            self.i = save;
                            items.push(ClassItem::Char(a));
                            continue;
                        }
                    };
                    if a > b {
                        return Err(format!("invalid character range '{}-{}'", a, b));
                    }
                    items.push(ClassItem::Range(a, b));
                    continue;
                }
            }
            items.push(atom);
        }
        Ok(Node::Class { negated, items })
    }

    fn parse_class_atom(&mut self, c: char) -> Result<ClassItem, String> {
        if c != '\\' {
            return Ok(ClassItem::Char(c));
        }
        let e = self.bump().ok_or("trailing backslash in character class")?;
        Ok(match e {
            'd' => ClassItem::Digit,
            'D' => ClassItem::NotDigit,
            'w' => ClassItem::Word,
            'W' => ClassItem::NotWord,
            's' => ClassItem::Space,
            'S' => ClassItem::NotSpace,
            'b' => ClassItem::Char('\u{08}'),
            other => ClassItem::Char(self.escape_char(other)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_and_anchors() {
        let r = Regex::new("hello").unwrap();
        assert!(r.is_match("say hello world"));
        assert!(!r.is_match("say hullo"));
        let r = Regex::new("^abc$").unwrap();
        assert!(r.is_match("abc"));
        assert!(!r.is_match("xabc"));
        let m = r.find("abc").unwrap();
        assert_eq!((m.start, m.end), (0, 3));
    }

    #[test]
    fn classes_and_quantifiers() {
        let r = Regex::new(r"[A-Za-z_]\w*").unwrap();
        assert_eq!(r.find("123 foo_bar 4").unwrap().start, 4);
        let r = Regex::new(r"a{2,4}").unwrap();
        assert_eq!(r.find("aaaaa").unwrap().end, 4);
        assert_eq!(r.find("a").map(|m| m.end), None);
        let r = Regex::new(r"\d+\.\d+").unwrap();
        assert_eq!(r.find("pi is 3.14159!").map(|m| (m.start, m.end)), Some((6, 13)));
        let r = Regex::new(r"[^\s]+").unwrap();
        assert_eq!(r.find("  hi there").unwrap().end, 4);
    }

    #[test]
    fn groups_alternation_backrefs() {
        let r = Regex::new(r"(foo|bar)-(?P<num>\d+)").unwrap();
        let c = r.captures("xx bar-42 yy").unwrap();
        assert_eq!(c.group("xx bar-42 yy", 0), Some("bar-42"));
        assert_eq!(c.group("xx bar-42 yy", 1), Some("bar"));
        assert_eq!(c.named("xx bar-42 yy", "num"), Some("42"));
        let r = Regex::new(r"(\w+)\s+\1\b").unwrap();
        assert!(r.is_match("the the end"));
        assert!(!r.is_match("the then"));
        assert!(r.is_match("go go"));
        let r = Regex::new(r"(?:ab)+").unwrap();
        assert_eq!(r.find("xababy").unwrap().end, 5);
    }

    #[test]
    fn lazy_and_flags() {
        let r = Regex::new(r"<.*?>").unwrap();
        assert_eq!(r.find("<a><b>").unwrap().end, 3);
        let r = Regex::new_with_flags("hello", "i").unwrap();
        assert!(r.is_match("HELLO"));
        let r = Regex::new_with_flags("^b", "m").unwrap();
        assert_eq!(r.find("a\nb").unwrap().start, 2);
        let r = Regex::new(r"(?i)abc").unwrap();
        assert!(r.is_match("AbC"));
        let r = Regex::new_with_flags(r"a.c", "s").unwrap();
        assert!(r.is_match("a\nc"));
        let r = Regex::new(r"a.c").unwrap();
        assert!(!r.is_match("a\nc"));
    }

    #[test]
    fn replace_and_split() {
        let r = Regex::new(r"(\w+)=(\w+)").unwrap();
        let out = r.replace("a=1 b=2", "$2:$1;", None).unwrap();
        assert_eq!(out, "1:a; 2:b;");
        let out = r.replace("a=1 b=2", "$2:$1;", Some(1)).unwrap();
        assert_eq!(out, "1:a; b=2");
        let r = Regex::new(r"(?P<key>\w+)=(?P<val>\w+)").unwrap();
        assert_eq!(r.replace("k=v", "${val}-${key}", None).unwrap(), "v-k");
        assert_eq!(r.replace("k=v", "$$", None).unwrap(), "$");
        let r = Regex::new(r",\s*").unwrap();
        assert_eq!(r.split("a, b,c"), vec!["a", "b", "c"]);
    }

    #[test]
    fn unicode_offsets() {
        let r = Regex::new("é+").unwrap();
        let text = "x éé y";
        let m = r.find(text).unwrap();
        assert_eq!(&text[m.start..m.end], "éé");
        let r = Regex::new(".").unwrap();
        assert_eq!(r.find_all("héllo", None).len(), 5);
    }

    #[test]
    fn empty_matches_advance() {
        let r = Regex::new(r"").unwrap();
        assert_eq!(r.find_all("abc", None).len(), 4);
        let r = Regex::new(r"\b").unwrap();
        assert_eq!(r.find_all("a b", None).len(), 4);
    }

    #[test]
    fn catastrophic_pattern_is_bounded() {
        let r = Regex::new(r"(a+)+b").unwrap().with_budget(50_000);
        let text = "a".repeat(40);
        let res = r.try_find(&text);
        assert!(res.is_err());
    }

    #[test]
    fn bad_patterns_error() {
        assert!(Regex::new("(").is_err());
        assert!(Regex::new("[a-").is_err());
        assert!(Regex::new("*a").is_err());
        assert!(Regex::new("(?=a)").is_err());
        assert!(Regex::new(r"\q").is_ok()); // unknown escapes are literals
        assert!(Regex::new("a{3,1}").is_err());
    }
}
