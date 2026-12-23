//! CSS selector parser and matcher (querySelector subset):
//! `tag`, `*`, `.class`, `#id`, `[attr]`, `[attr=value]`, `[attr^=v]`,
//! `[attr$=v]`, `[attr*=v]`, `[attr~=v]`, descendant (space) and child (`>`)
//! combinators, comma-separated groups.

use crate::xml::Element;
use std::collections::HashSet;

#[derive(Clone, Debug)]
enum AttrOp {
    Exists,
    Eq(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
    Word(String),
}

#[derive(Clone, Debug)]
struct AttrSel {
    name: String,
    op: AttrOp,
}

#[derive(Clone, Debug, Default)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttrSel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Clone, Debug)]
struct Chain {
    /// (combinator to previous element, compound); the first combinator is ignored.
    steps: Vec<(Combinator, Compound)>,
}

pub fn select<'a>(root: &'a Element, selector: &str) -> Result<Vec<&'a Element>, String> {
    let chains = parse_selector(selector)?;
    let mut out: Vec<&'a Element> = Vec::new();
    let mut seen: HashSet<*const Element> = HashSet::new();
    let mut path: Vec<&'a Element> = Vec::new();
    walk(root, &mut path, &chains, &mut out, &mut seen);
    Ok(out)
}

fn walk<'a>(
    el: &'a Element,
    path: &mut Vec<&'a Element>,
    chains: &[Chain],
    out: &mut Vec<&'a Element>,
    seen: &mut HashSet<*const Element>,
) {
    if el.name != "#document" && !el.name.starts_with('#') {
        for chain in chains {
            if chain_matches(chain, el, path) {
                let key = el as *const Element;
                if seen.insert(key) {
                    out.push(el);
                }
                break;
            }
        }
    }
    path.push(el);
    for c in el.child_elements() {
        walk(c, path, chains, out, seen);
    }
    path.pop();
}

fn chain_matches(chain: &Chain, el: &Element, ancestors: &[&Element]) -> bool {
    let steps = &chain.steps;
    if steps.is_empty() {
        return false;
    }
    let last = steps.len() - 1;
    if !compound_matches(&steps[last].1, el) {
        return false;
    }
    fn rec(steps: &[(Combinator, Compound)], idx: usize, ancestors: &[&Element]) -> bool {
        if idx == 0 {
            return true;
        }
        let comb = steps[idx].0;
        match comb {
            Combinator::Child => match ancestors.last() {
                Some(parent) => compound_matches(&steps[idx - 1].1, parent) && rec(steps, idx - 1, &ancestors[..ancestors.len() - 1]),
                None => false,
            },
            Combinator::Descendant => {
                for k in (0..ancestors.len()).rev() {
                    if compound_matches(&steps[idx - 1].1, ancestors[k]) && rec(steps, idx - 1, &ancestors[..k]) {
                        return true;
                    }
                }
                false
            }
        }
    }
    rec(steps, last, ancestors)
}

fn compound_matches(c: &Compound, el: &Element) -> bool {
    if let Some(tag) = &c.tag {
        if !el.name.eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(id) = &c.id {
        if el.attr("id") != Some(id.as_str()) {
            return false;
        }
    }
    if !c.classes.is_empty() {
        let cls = el.attr("class").unwrap_or("");
        let parts: Vec<&str> = cls.split_whitespace().collect();
        if !c.classes.iter().all(|need| parts.contains(&need.as_str())) {
            return false;
        }
    }
    for attr in &c.attrs {
        let val = match el.attr(&attr.name) {
            Some(v) => v,
            None => return false,
        };
        let ok = match &attr.op {
            AttrOp::Exists => true,
            AttrOp::Eq(v) => val == v,
            AttrOp::Prefix(v) => val.starts_with(v.as_str()),
            AttrOp::Suffix(v) => val.ends_with(v.as_str()),
            AttrOp::Contains(v) => val.contains(v.as_str()),
            AttrOp::Word(v) => val.split_whitespace().any(|w| w == v),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn split_groups(selector: &str) -> Result<Vec<String>, String> {
    let mut groups = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in selector.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '[' | '(' => {
                    depth += 1;
                    cur.push(c);
                }
                ']' | ')' => {
                    depth -= 1;
                    if depth < 0 {
                        return Err("unbalanced brackets in CSS selector".into());
                    }
                    cur.push(c);
                }
                ',' if depth == 0 => {
                    groups.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            },
        }
    }
    if depth != 0 {
        return Err("unbalanced brackets in CSS selector".into());
    }
    if quote.is_some() {
        return Err("unterminated quote in CSS selector".into());
    }
    groups.push(cur);
    let groups: Vec<String> = groups.into_iter().map(|g| g.trim().to_string()).filter(|g| !g.is_empty()).collect();
    if groups.is_empty() {
        return Err("empty CSS selector".into());
    }
    Ok(groups)
}

fn parse_selector(selector: &str) -> Result<Vec<Chain>, String> {
    let mut chains = Vec::new();
    for group in split_groups(selector)? {
        let chars: Vec<char> = group.chars().collect();
        let mut i = 0usize;
        let mut steps: Vec<(Combinator, Compound)> = Vec::new();
        let mut pending_comb = Combinator::Descendant;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            if c == '>' {
                if steps.is_empty() {
                    return Err("CSS selector cannot start with '>'".into());
                }
                pending_comb = Combinator::Child;
                i += 1;
                continue;
            }
            if !steps.is_empty() {
                let comb = if pending_comb == Combinator::Child { Combinator::Child } else { Combinator::Descendant };
                let compound = parse_compound(&chars, &mut i)?;
                steps.push((comb, compound));
            } else {
                let compound = parse_compound(&chars, &mut i)?;
                steps.push((Combinator::Descendant, compound));
            }
            pending_comb = Combinator::Descendant;
        }
        if pending_comb == Combinator::Child {
            return Err("CSS selector cannot end with '>'".into());
        }
        if steps.is_empty() {
            return Err("empty CSS selector group".into());
        }
        chains.push(Chain { steps });
    }
    Ok(chains)
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '\\')
}

fn read_ident(chars: &[char], i: &mut usize) -> String {
    let mut s = String::new();
    while *i < chars.len() && is_ident_char(chars[*i]) {
        if chars[*i] == '\\' && *i + 1 < chars.len() {
            *i += 1;
        }
        s.push(chars[*i]);
        *i += 1;
    }
    s
}

fn parse_compound(chars: &[char], i: &mut usize) -> Result<Compound, String> {
    let mut c = Compound::default();
    let mut any = false;
    while *i < chars.len() {
        let ch = chars[*i];
        match ch {
            ' ' | '\t' | '\n' | '\r' | '>' => break,
            '*' => {
                any = true;
                *i += 1;
            }
            '#' => {
                any = true;
                *i += 1;
                let id = read_ident(chars, i);
                if id.is_empty() {
                    return Err("CSS selector: expected an id after '#'".into());
                }
                c.id = Some(id);
            }
            '.' => {
                any = true;
                *i += 1;
                let cls = read_ident(chars, i);
                if cls.is_empty() {
                    return Err("CSS selector: expected a class name after '.'".into());
                }
                c.classes.push(cls);
            }
            '[' => {
                any = true;
                *i += 1;
                let attr = parse_attr(chars, i)?;
                c.attrs.push(attr);
            }
            ':' => {
                return Err("CSS selector: pseudo-classes and pseudo-elements are not supported".into());
            }
            ch if is_ident_char(ch) => {
                any = true;
                let tag = read_ident(chars, i);
                c.tag = Some(tag.to_ascii_lowercase());
            }
            other => return Err(format!("CSS selector: unexpected character '{}'", other)),
        }
    }
    if !any {
        return Err("CSS selector: expected a simple selector".into());
    }
    Ok(c)
}

fn parse_attr(chars: &[char], i: &mut usize) -> Result<AttrSel, String> {
    // chars[*i] is just after '['
    let skip_ws = |i: &mut usize| {
        while *i < chars.len() && chars[*i].is_whitespace() {
            *i += 1;
        }
    };
    skip_ws(i);
    let mut name = String::new();
    while *i < chars.len() && (is_ident_char(chars[*i]) || chars[*i] == ':') {
        name.push(chars[*i]);
        *i += 1;
    }
    if name.is_empty() {
        return Err("CSS selector: expected an attribute name".into());
    }
    skip_ws(i);
    if *i >= chars.len() {
        return Err("CSS selector: unterminated '['".into());
    }
    if chars[*i] == ']' {
        *i += 1;
        return Ok(AttrSel { name, op: AttrOp::Exists });
    }
    let op_kind = match chars[*i] {
        '=' => {
            *i += 1;
            '='
        }
        '^' | '$' | '*' | '~' | '|' if *i + 1 < chars.len() && chars[*i + 1] == '=' => {
            let k = chars[*i];
            *i += 2;
            k
        }
        other => return Err(format!("CSS selector: unsupported attribute operator '{}'", other)),
    };
    skip_ws(i);
    let value = if *i < chars.len() && (chars[*i] == '\'' || chars[*i] == '"') {
        let q = chars[*i];
        *i += 1;
        let mut v = String::new();
        while *i < chars.len() && chars[*i] != q {
            if chars[*i] == '\\' && *i + 1 < chars.len() {
                *i += 1;
            }
            v.push(chars[*i]);
            *i += 1;
        }
        if *i >= chars.len() {
            return Err("CSS selector: unterminated attribute value".into());
        }
        *i += 1;
        v
    } else {
        let mut v = String::new();
        while *i < chars.len() && chars[*i] != ']' && !chars[*i].is_whitespace() {
            v.push(chars[*i]);
            *i += 1;
        }
        v
    };
    skip_ws(i);
    if *i >= chars.len() || chars[*i] != ']' {
        return Err("CSS selector: expected ']' after attribute selector".into());
    }
    *i += 1;
    let op = match op_kind {
        '=' => AttrOp::Eq(value),
        '^' => AttrOp::Prefix(value),
        '$' => AttrOp::Suffix(value),
        '*' => AttrOp::Contains(value),
        '~' => AttrOp::Word(value),
        '|' => return Err("CSS selector: '|=' (language) attribute operator is not supported".into()),
        _ => AttrOp::Exists,
    };
    Ok(AttrSel { name, op })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    const PAGE: &str = r#"<html><body>
        <div id="main" class="container wide">
            <h1 class="title">Hello</h1>
            <ul id="list">
                <li class="item active" data-id="1">One</li>
                <li class="item" data-id="2">Two</li>
                <li class="item special" data-id="3"><a href="/three">Three</a></li>
            </ul>
            <form><input type="text" name="q" required><input type="submit" value="Go"></form>
            <div class="footer"><span>end</span></div>
        </div>
    </body></html>"#;

    #[test]
    fn tag_class_id() {
        let root = html::parse(PAGE);
        assert_eq!(select(&root, "li").unwrap().len(), 3);
        assert_eq!(select(&root, ".item").unwrap().len(), 3);
        assert_eq!(select(&root, ".item.active").unwrap().len(), 1);
        assert_eq!(select(&root, "#list").unwrap().len(), 1);
        assert_eq!(select(&root, "#main.container.wide").unwrap().len(), 1);
        assert!(select(&root, "div.missing").unwrap().is_empty());
        assert_eq!(select(&root, "h1, form, .footer").unwrap().len(), 3);
    }

    #[test]
    fn attributes() {
        let root = html::parse(PAGE);
        assert_eq!(select(&root, "[data-id]").unwrap().len(), 3);
        assert_eq!(select(&root, "[data-id='2']").unwrap()[0].text_content(), "Two");
        assert_eq!(select(&root, "input[required]").unwrap().len(), 1);
        assert_eq!(select(&root, "input[type=submit]").unwrap().len(), 1);
        assert_eq!(select(&root, "[href^='/th']").unwrap().len(), 1);
        assert_eq!(select(&root, "[href$='ree']").unwrap().len(), 1);
        assert_eq!(select(&root, "[class*='special']").unwrap().len(), 1);
        assert_eq!(select(&root, "[class~='active']").unwrap().len(), 1);
    }

    #[test]
    fn combinators() {
        let root = html::parse(PAGE);
        assert_eq!(select(&root, "#list li").unwrap().len(), 3);
        assert_eq!(select(&root, "ul > li").unwrap().len(), 3);
        assert!(select(&root, "body > li").unwrap().is_empty());
        assert_eq!(select(&root, "li a").unwrap().len(), 1);
        assert_eq!(select(&root, "#list > li.special > a").unwrap().len(), 1);
        assert_eq!(select(&root, "div div span").unwrap().len(), 1);
    }

    #[test]
    fn errors() {
        let root = html::parse(PAGE);
        assert!(select(&root, "li:first-child").is_err());
        assert!(select(&root, "li[attr").is_err());
        assert!(select(&root, "> li").is_err());
        assert!(select(&root, "   ").is_err());
        assert!(select(&root, "li ~ li").is_err());
    }
}
