//! Mini SQL engine for structured datasets (arrays of JSON objects):
//! SELECT [DISTINCT] cols/aggregates FROM table [WHERE ...] [GROUP BY ...]
//! [HAVING ...] [ORDER BY ...] [LIMIT n [OFFSET m]], plus a SQL formatter.

use hocos_core::json::{Number, Value};
use hocos_core::util::closest;
use std::collections::{BTreeMap, HashMap, HashSet};

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Sym(char),
    Op(String),
    Eof,
}

fn tokenize(sql: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '-' && c.get(i + 1) == Some(&'-') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '\'' {
            i += 1;
            let mut s = String::new();
            loop {
                if i >= c.len() {
                    return Err("unterminated string literal".into());
                }
                if c[i] == '\'' {
                    if c.get(i + 1) == Some(&'\'') {
                        s.push('\'');
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    s.push(c[i]);
                    i += 1;
                }
            }
            out.push(Tok::Str(s));
            continue;
        }
        if ch == '"' || ch == '`' {
            let q = ch;
            i += 1;
            let mut s = String::new();
            while i < c.len() && c[i] != q {
                s.push(c[i]);
                i += 1;
            }
            if i >= c.len() {
                return Err("unterminated quoted identifier".into());
            }
            i += 1;
            out.push(Tok::Ident(s));
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let start = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let save = i;
                i += 1;
                if i < c.len() && (c[i] == '+' || c[i] == '-') {
                    i += 1;
                }
                if i < c.len() && c[i].is_ascii_digit() {
                    while i < c.len() && c[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save;
                }
            }
            let s: String = c[start..i].iter().collect();
            out.push(Tok::Num(s.parse().map_err(|_| format!("invalid number '{}'", s))?));
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut s = String::new();
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                s.push(c[i]);
                i += 1;
            }
            out.push(Tok::Ident(s));
            continue;
        }
        if matches!(ch, '<' | '>' | '!' | '=') {
            let two: String = if i + 1 < c.len() { c[i..i + 2].iter().collect() } else { ch.to_string() };
            if matches!(two.as_str(), "<=" | ">=" | "!=" | "<>" | "==") {
                out.push(Tok::Op(two));
                i += 2;
            } else {
                if ch == '!' {
                    return Err("unexpected '!' in SQL expression".into());
                }
                out.push(Tok::Op(ch.to_string()));
                i += 1;
            }
            continue;
        }
        if matches!(ch, '(' | ')' | ',' | '*' | ';' | '.' | '+' | '-' | '/') {
            out.push(Tok::Sym(ch));
            i += 1;
            continue;
        }
        return Err(format!("unexpected character '{}' in SQL", ch));
    }
    out.push(Tok::Eof);
    Ok(out)
}

// ---------------------------------------------------------------------------
// AST
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl AggFunc {
    fn parse(name: &str) -> Option<AggFunc> {
        match name.to_ascii_uppercase().as_str() {
            "COUNT" => Some(AggFunc::Count),
            "SUM" => Some(AggFunc::Sum),
            "AVG" => Some(AggFunc::Avg),
            "MIN" => Some(AggFunc::Min),
            "MAX" => Some(AggFunc::Max),
            _ => None,
        }
    }
    fn lower(self) -> &'static str {
        match self {
            AggFunc::Count => "count",
            AggFunc::Sum => "sum",
            AggFunc::Avg => "avg",
            AggFunc::Min => "min",
            AggFunc::Max => "max",
        }
    }
}

#[derive(Clone, Debug)]
enum SelectItem {
    Star,
    Column { col: String, alias: Option<String> },
    Aggregate { func: AggFunc, col: Option<String>, alias: Option<String> },
}

#[derive(Clone, Copy, Debug)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Cmp { col: String, op: CmpOp, value: Value },
    AggCmp { func: AggFunc, col: Option<String>, op: CmpOp, value: Value },
    IsNull { col: String, negated: bool },
    Like { col: String, negated: bool, pattern: String },
    In { col: String, negated: bool, values: Vec<Value> },
    Bool(bool),
}

#[derive(Clone, Debug)]
struct Query {
    distinct: bool,
    items: Vec<SelectItem>,
    table: String,
    where_: Option<Expr>,
    group_by: Vec<String>,
    having: Option<Expr>,
    order_by: Vec<(String, bool)>,
    limit: Option<usize>,
    offset: usize,
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser {
    t: Vec<Tok>,
    p: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.t[self.p]
    }
    fn peek_at(&self, n: usize) -> &Tok {
        self.t.get(self.p + n).unwrap_or(&Tok::Eof)
    }
    fn bump(&mut self) -> Tok {
        let t = self.t[self.p].clone();
        if self.p + 1 < self.t.len() {
            self.p += 1;
        }
        t
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_kw(&mut self, kw: &str) -> Result<(), String> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(format!("SQL syntax error: expected {} but found {:?}", kw, self.peek()))
        }
    }
    fn eat_sym(&mut self, c: char) -> bool {
        if matches!(self.peek(), Tok::Sym(x) if *x == c) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_sym(&mut self, c: char) -> Result<(), String> {
        if self.eat_sym(c) {
            Ok(())
        } else {
            Err(format!("SQL syntax error: expected '{}' but found {:?}", c, self.peek()))
        }
    }
    fn ident(&mut self) -> Result<String, String> {
        match self.bump() {
            Tok::Ident(s) => Ok(s),
            other => Err(format!("SQL syntax error: expected an identifier, found {:?}", other)),
        }
    }
    fn column_ref(&mut self) -> Result<String, String> {
        let mut name = self.ident()?;
        while self.eat_sym('.') {
            name = self.ident()?;
        }
        Ok(name)
    }
    fn alias(&mut self) -> Option<String> {
        if self.eat_kw("AS") {
            return match self.bump() {
                Tok::Ident(s) => Some(s),
                _ => None,
            };
        }
        if let Tok::Ident(s) = self.peek() {
            let up = s.to_ascii_uppercase();
            if !matches!(
                up.as_str(),
                "FROM" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "LIMIT" | "OFFSET" | "UNION" | "JOIN" | "LEFT" | "RIGHT" | "INNER" | "ON" | "ASC" | "DESC"
            ) {
                let s = s.clone();
                self.bump();
                return Some(s);
            }
        }
        None
    }
    fn value(&mut self) -> Result<Value, String> {
        match self.bump() {
            Tok::Str(s) => Ok(Value::Str(s)),
            Tok::Num(f) => Ok(number_value(f)),
            Tok::Sym('-') => match self.bump() {
                Tok::Num(f) => Ok(number_value(-f)),
                other => Err(format!("SQL syntax error: expected a number after '-', found {:?}", other)),
            },
            Tok::Sym('+') => match self.bump() {
                Tok::Num(f) => Ok(number_value(f)),
                other => Err(format!("SQL syntax error: expected a number after '+', found {:?}", other)),
            },
            Tok::Ident(s) => match s.to_ascii_uppercase().as_str() {
                "NULL" => Ok(Value::Null),
                "TRUE" => Ok(Value::Bool(true)),
                "FALSE" => Ok(Value::Bool(false)),
                _ => Err(format!("SQL syntax error: '{}' is not a literal value (strings need single quotes)", s)),
            },
            other => Err(format!("SQL syntax error: expected a value, found {:?}", other)),
        }
    }

    fn parse_query(&mut self) -> Result<Query, String> {
        self.expect_kw("SELECT")?;
        let distinct = self.eat_kw("DISTINCT");
        let mut items = Vec::new();
        loop {
            if self.eat_sym('*') {
                items.push(SelectItem::Star);
            } else {
                let name = self.ident()?;
                if matches!(self.peek(), Tok::Sym('(')) {
                    let func = AggFunc::parse(&name).ok_or_else(|| format!("unknown function '{}' (supported: COUNT, SUM, AVG, MIN, MAX)", name))?;
                    self.bump(); // (
                    let col = if self.eat_sym('*') {
                        None
                    } else {
                        Some(self.column_ref()?)
                    };
                    self.expect_sym(')')?;
                    let alias = self.alias();
                    items.push(SelectItem::Aggregate { func, col, alias });
                } else {
                    let mut col = name;
                    while self.eat_sym('.') {
                        col = self.ident()?;
                    }
                    let alias = self.alias();
                    items.push(SelectItem::Column { col, alias });
                }
            }
            if !self.eat_sym(',') {
                break;
            }
        }
        self.expect_kw("FROM")?;
        let table = self.column_ref()?;
        let where_ = if self.eat_kw("WHERE") { Some(self.parse_expr()?) } else { None };
        let mut group_by = Vec::new();
        if self.eat_kw("GROUP") {
            self.expect_kw("BY")?;
            loop {
                group_by.push(self.column_ref()?);
                if !self.eat_sym(',') {
                    break;
                }
            }
        }
        let having = if self.eat_kw("HAVING") { Some(self.parse_expr()?) } else { None };
        let mut order_by = Vec::new();
        if self.eat_kw("ORDER") {
            self.expect_kw("BY")?;
            loop {
                let col = self.column_ref()?;
                let desc = if self.eat_kw("DESC") {
                    true
                } else {
                    self.eat_kw("ASC");
                    false
                };
                order_by.push((col, desc));
                if !self.eat_sym(',') {
                    break;
                }
            }
        }
        let limit = if self.eat_kw("LIMIT") {
            match self.bump() {
                Tok::Num(f) if f >= 0.0 => Some(f as usize),
                other => return Err(format!("SQL syntax error: LIMIT expects a non-negative integer, found {:?}", other)),
            }
        } else {
            None
        };
        let offset = if self.eat_kw("OFFSET") {
            match self.bump() {
                Tok::Num(f) if f >= 0.0 => f as usize,
                other => return Err(format!("SQL syntax error: OFFSET expects a non-negative integer, found {:?}", other)),
            }
        } else {
            0
        };
        self.eat_sym(';');
        if !matches!(self.peek(), Tok::Eof) {
            return Err(format!("SQL syntax error: unexpected trailing token {:?}", self.peek()));
        }
        Ok(Query { distinct, items, table, where_, group_by, having, order_by, limit, offset })
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_or()
    }
    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        while self.eat_kw("OR") {
            let right = self.parse_and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_not()?;
        while self.eat_kw("AND") {
            let right = self.parse_not()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_not(&mut self) -> Result<Expr, String> {
        if self.eat_kw("NOT") {
            Ok(Expr::Not(Box::new(self.parse_not()?)))
        } else {
            self.parse_predicate()
        }
    }
    fn parse_predicate(&mut self) -> Result<Expr, String> {
        if self.eat_sym('(') {
            let e = self.parse_expr()?;
            self.expect_sym(')')?;
            return Ok(e);
        }
        if self.eat_kw("TRUE") {
            return Ok(Expr::Bool(true));
        }
        if self.eat_kw("FALSE") {
            return Ok(Expr::Bool(false));
        }
        // Aggregate comparison in HAVING, e.g. COUNT(*) > 1
        if let Tok::Ident(name) = self.peek() {
            if matches!(self.peek_at(1), Tok::Sym('(')) {
                if let Some(func) = AggFunc::parse(name) {
                    self.bump();
                    self.bump(); // (
                    let col = if self.eat_sym('*') {
                        None
                    } else {
                        Some(self.column_ref()?)
                    };
                    self.expect_sym(')')?;
                    let op = match self.bump() {
                        Tok::Op(o) => match o.as_str() {
                            "=" | "==" => CmpOp::Eq,
                            "!=" | "<>" => CmpOp::Ne,
                            "<" => CmpOp::Lt,
                            "<=" => CmpOp::Le,
                            ">" => CmpOp::Gt,
                            ">=" => CmpOp::Ge,
                            _ => return Err(format!("unsupported SQL operator '{}'", o)),
                        },
                        other => return Err(format!("SQL syntax error: expected a comparison operator after aggregate, found {:?}", other)),
                    };
                    let value = self.value()?;
                    return Ok(Expr::AggCmp { func, col, op, value });
                }
            }
        }
        let col = self.column_ref()?;
        if self.eat_kw("IS") {
            let negated = self.eat_kw("NOT");
            self.expect_kw("NULL")?;
            return Ok(Expr::IsNull { col, negated });
        }
        let negated = self.eat_kw("NOT");
        if self.eat_kw("LIKE") {
            let pattern = match self.bump() {
                Tok::Str(s) => s,
                other => return Err(format!("SQL syntax error: LIKE expects a string pattern, found {:?}", other)),
            };
            return Ok(Expr::Like { col, negated, pattern });
        }
        if self.eat_kw("IN") {
            self.expect_sym('(')?;
            let mut values = Vec::new();
            loop {
                values.push(self.value()?);
                if !self.eat_sym(',') {
                    break;
                }
            }
            self.expect_sym(')')?;
            return Ok(Expr::In { col, negated, values });
        }
        if negated {
            return Err("SQL syntax error: expected LIKE or IN after NOT".into());
        }
        let op = match self.bump() {
            Tok::Op(o) => match o.as_str() {
                "=" | "==" => CmpOp::Eq,
                "!=" | "<>" => CmpOp::Ne,
                "<" => CmpOp::Lt,
                "<=" => CmpOp::Le,
                ">" => CmpOp::Gt,
                ">=" => CmpOp::Ge,
                _ => return Err(format!("unsupported SQL operator '{}'", o)),
            },
            other => return Err(format!("SQL syntax error: expected a comparison operator after '{}', found {:?}", col, other)),
        };
        let value = self.value()?;
        Ok(Expr::Cmp { col, op, value })
    }
}

fn number_value(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9e15 {
        Value::Num(Number::Int(f as i64))
    } else {
        Value::Num(Number::Float(f))
    }
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

fn cmp_values(a: &Value, b: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.as_f64().partial_cmp(&y.as_f64()).unwrap_or(Ordering::Equal),
        (Value::Str(x), Value::Str(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Arr(x), Value::Arr(y)) => x.len().cmp(&y.len()),
        (Value::Obj(x), Value::Obj(y)) => x.len().cmp(&y.len()),
        _ => a.to_json().cmp(&b.to_json()),
    }
}

fn like_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 0..=p.len() {
        for j in 0..=t.len() {
            if i == 0 && j == 0 {
                continue;
            }
            let mut v = false;
            if i > 0 && p[i - 1] == '%' {
                v = dp[i - 1][j] || (j > 0 && dp[i][j - 1]);
            } else if i > 0 && j > 0 && (p[i - 1] == '_' || p[i - 1].eq_ignore_ascii_case(&t[j - 1])) {
                v = dp[i - 1][j - 1];
            }
            dp[i][j] = v;
        }
    }
    dp[p.len()][t.len()]
}

fn compare_ordered(a: &Value, op: CmpOp, b: &Value) -> bool {
    use std::cmp::Ordering;
    let ord = match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.as_f64().partial_cmp(&y.as_f64()),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => None,
    };
    match ord {
        Some(o) => match op {
            CmpOp::Lt => o == Ordering::Less,
            CmpOp::Le => o != Ordering::Greater,
            CmpOp::Gt => o == Ordering::Greater,
            CmpOp::Ge => o != Ordering::Less,
            _ => false,
        },
        None => false,
    }
}

fn eval_expr(expr: &Expr, row: &Value) -> Result<bool, String> {
    match expr {
        Expr::Bool(b) => Ok(*b),
        Expr::Not(e) => Ok(!eval_expr(e, row)?),
        Expr::And(a, b) => Ok(eval_expr(a, row)? && eval_expr(b, row)?),
        Expr::Or(a, b) => Ok(eval_expr(a, row)? || eval_expr(b, row)?),
        Expr::IsNull { col, negated } => {
            let v = row.get(col).unwrap_or(&Value::Null);
            Ok(v.is_null() == !*negated)
        }
        Expr::Like { col, negated, pattern } => {
            let v = row.get(col).unwrap_or(&Value::Null);
            let matched = match v {
                Value::Str(s) => like_match(pattern, s),
                Value::Null => false,
                other => like_match(pattern, &other.to_json()),
            };
            Ok(matched != *negated)
        }
        Expr::In { col, negated, values } => {
            let v = row.get(col).unwrap_or(&Value::Null);
            if v.is_null() {
                return Ok(false);
            }
            let found = values.iter().any(|x| x == v);
            Ok(found != *negated)
        }
        Expr::AggCmp { func, col, op, value } => {
            let key = format!("{}({})", func.lower(), col.clone().unwrap_or_else(|| "*".into()));
            let v = row.get(&key).unwrap_or(&Value::Null);
            if v.is_null() || value.is_null() {
                return Ok(false);
            }
            Ok(match op {
                CmpOp::Eq => v == value,
                CmpOp::Ne => v != value,
                _ => compare_ordered(v, *op, value),
            })
        }
        Expr::Cmp { col, op, value } => {
            let v = row.get(col).unwrap_or(&Value::Null);
            if v.is_null() || value.is_null() {
                return Ok(false);
            }
            Ok(match op {
                CmpOp::Eq => v == value,
                CmpOp::Ne => v != value,
                _ => compare_ordered(v, *op, value),
            })
        }
    }
}

fn check_column(col: &str, schema: &[String], context: &str) -> Result<(), String> {
    if schema.is_empty() || schema.iter().any(|c| c == col) {
        return Ok(());
    }
    let hint = match closest(col, schema.iter().map(|s| s.as_str())) {
        Some(s) => format!("did you mean '{}'? available columns: {}", s, schema.join(", ")),
        None => format!("available columns: {}", schema.join(", ")),
    };
    Err(format!("unknown column '{}' in {}: {}", col, context, hint))
}

fn load_table<'a>(tables: &'a BTreeMap<String, Vec<Value>>, name: &str) -> Result<&'a Vec<Value>, String> {
    if let Some(t) = tables.get(name) {
        return Ok(t);
    }
    let found = tables.keys().find(|k| k.eq_ignore_ascii_case(name));
    match found {
        Some(k) => Ok(&tables[k]),
        None => Err(format!(
            "unknown table '{}'; available tables: {}",
            name,
            if tables.is_empty() { "(none)".to_string() } else { tables.keys().cloned().collect::<Vec<_>>().join(", ") }
        )),
    }
}

/// Execute a SELECT query over named tables of row objects.
/// Returns `{columns, rows, row_count}`.
pub fn execute(sql: &str, tables: &BTreeMap<String, Vec<Value>>) -> Result<Value, String> {
    let toks = tokenize(sql)?;
    let mut parser = Parser { t: toks, p: 0 };
    let q = parser.parse_query()?;
    let table = load_table(tables, &q.table)?;
    // Schema: union of row keys in first-seen order.
    let mut schema: Vec<String> = Vec::new();
    for row in table {
        match row {
            Value::Obj(pairs) => {
                for (k, _) in pairs {
                    if !schema.contains(k) {
                        schema.push(k.clone());
                    }
                }
            }
            other => {
                return Err(format!(
                    "table '{}' rows must be JSON objects, got {}",
                    q.table,
                    other.type_name()
                ))
            }
        }
    }
    // Validate referenced columns up-front.
    for item in &q.items {
        if let SelectItem::Column { col, .. } = item {
            check_column(col, &schema, "SELECT")?;
        }
        if let SelectItem::Aggregate { col: Some(col), .. } = item {
            check_column(col, &schema, "aggregate")?;
        }
    }
    for c in &q.group_by {
        check_column(c, &schema, "GROUP BY")?;
    }
    // Filter rows.
    let mut rows: Vec<&Value> = Vec::new();
    for row in table {
        let keep = match &q.where_ {
            Some(e) => eval_expr(e, row)?,
            None => true,
        };
        if keep {
            rows.push(row);
        }
    }
    let aggregated = !q.group_by.is_empty() || q.items.iter().any(|i| matches!(i, SelectItem::Aggregate { .. }));
    let has_star = q.items.iter().any(|i| matches!(i, SelectItem::Star));
    if aggregated && has_star {
        return Err("SELECT * cannot be combined with aggregate functions or GROUP BY".into());
    }
    // Output columns.
    let mut out_cols: Vec<String> = Vec::new();
    for item in &q.items {
        match item {
            SelectItem::Star => out_cols.extend(schema.iter().cloned()),
            SelectItem::Column { col, alias } => out_cols.push(alias.clone().unwrap_or_else(|| col.clone())),
            SelectItem::Aggregate { func, col, alias } => out_cols.push(
                alias.clone().unwrap_or_else(|| format!("{}({})", func.lower(), col.clone().unwrap_or_else(|| "*".into()))),
            ),
        }
    }
    // Produce result rows plus the source row used for ORDER BY.
    let mut produced: Vec<(Vec<Value>, Value)> = Vec::new();
    if aggregated {
        let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        if q.group_by.is_empty() {
            groups.push((String::from("*"), rows.clone()));
        } else {
            for row in &rows {
                let key: String = q
                    .group_by
                    .iter()
                    .map(|c| row.get(c).unwrap_or(&Value::Null).to_json())
                    .collect::<Vec<_>>()
                    .join("\u{1}");
                match index.get(&key) {
                    Some(&i) => groups[i].1.push(row),
                    None => {
                        index.insert(key.clone(), groups.len());
                        groups.push((key, vec![*row]));
                    }
                }
            }
        }
        for (_, group) in &groups {
            let mut out_row: Vec<Value> = Vec::new();
            let mut pairs: Vec<(String, Value)> = Vec::new();
            for (item, name) in q.items.iter().zip(&out_cols) {
                let _ = name;
                let v = match item {
                    SelectItem::Star => unreachable!(),
                    SelectItem::Column { col, .. } => group.first().and_then(|r| r.get(col)).cloned().unwrap_or(Value::Null),
                    SelectItem::Aggregate { func, col, .. } => eval_aggregate(*func, col.as_deref(), group),
                };
                out_row.push(v.clone());
                let default_name = match item {
                    SelectItem::Column { col, .. } => col.clone(),
                    SelectItem::Aggregate { func, col, .. } => {
                        format!("{}({})", func.lower(), col.clone().unwrap_or_else(|| "*".into()))
                    }
                    SelectItem::Star => String::new(),
                };
                let alias = match item {
                    SelectItem::Column { alias, .. } | SelectItem::Aggregate { alias, .. } => alias.clone(),
                    SelectItem::Star => None,
                };
                pairs.push((default_name, v.clone()));
                if let Some(a) = alias {
                    if !pairs.iter().any(|(k, _)| k == &a) {
                        pairs.push((a, v));
                    }
                }
            }
            let source = Value::Obj(pairs);
            if let Some(h) = &q.having {
                if !eval_expr(h, &source)? {
                    continue;
                }
            }
            produced.push((out_row, source));
        }
    } else {
        for row in &rows {
            let mut out_row: Vec<Value> = Vec::new();
            for item in &q.items {
                match item {
                    SelectItem::Star => {
                        for c in &schema {
                            out_row.push(row.get(c).cloned().unwrap_or(Value::Null));
                        }
                    }
                    SelectItem::Column { col, .. } => out_row.push(row.get(col).cloned().unwrap_or(Value::Null)),
                    SelectItem::Aggregate { .. } => unreachable!(),
                }
            }
            produced.push((out_row, (*row).clone()));
        }
    }
    // DISTINCT
    if q.distinct {
        let mut seen: HashSet<String> = HashSet::new();
        produced.retain(|(vals, _)| seen.insert(Value::Arr(vals.clone()).to_json()));
    }
    // ORDER BY
    if !q.order_by.is_empty() {
        let mut key_specs: Vec<(Option<usize>, String, bool)> = Vec::new();
        for (col, desc) in &q.order_by {
            let idx = out_cols.iter().position(|c| c.eq_ignore_ascii_case(col));
            if idx.is_none() {
                check_column(col, &schema, "ORDER BY")?;
            }
            key_specs.push((idx, col.clone(), *desc));
        }
        produced.sort_by(|(a_vals, a_src), (b_vals, b_src)| {
            for (idx, col, desc) in &key_specs {
                let get = |vals: &Vec<Value>, src: &Value| -> Value {
                    match idx {
                        Some(i) => vals.get(*i).cloned().unwrap_or(Value::Null),
                        None => src.get(col).cloned().unwrap_or(Value::Null),
                    }
                };
                let av = get(a_vals, a_src);
                let bv = get(b_vals, b_src);
                let ord = match (&av, &bv) {
                    (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                    (Value::Null, _) => std::cmp::Ordering::Greater, // NULLs last
                    (_, Value::Null) => std::cmp::Ordering::Less,
                    _ => {
                        let o = cmp_values(&av, &bv);
                        if *desc {
                            o.reverse()
                        } else {
                            o
                        }
                    }
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            std::cmp::Ordering::Equal
        });
    }
    // OFFSET / LIMIT
    let total = produced.len();
    let start = q.offset.min(total);
    let end = match q.limit {
        Some(l) => (start + l).min(total),
        None => total,
    };
    let out_rows: Vec<Value> = produced[start..end].iter().map(|(vals, _)| Value::Arr(vals.clone())).collect();
    let row_count = out_rows.len();
    Ok(Value::obj(vec![
        ("columns", Value::Arr(out_cols.into_iter().map(Value::from).collect())),
        ("rows", Value::Arr(out_rows)),
        ("row_count", Value::from(row_count)),
        ("total_rows", Value::from(total)),
    ]))
}

fn eval_aggregate(func: AggFunc, col: Option<&str>, group: &[&Value]) -> Value {
    match func {
        AggFunc::Count => {
            let n = match col {
                None => group.len(),
                Some(c) => group.iter().filter(|r| !r.get(c).unwrap_or(&Value::Null).is_null()).count(),
            };
            Value::from(n)
        }
        AggFunc::Sum | AggFunc::Avg => {
            let Some(c) = col else { return Value::Null };
            let mut sum = 0f64;
            let mut count = 0usize;
            let mut all_int = true;
            for r in group {
                if let Some(v) = r.get(c) {
                    if let Some(f) = v.as_f64() {
                        if !matches!(v, Value::Num(Number::Int(_))) {
                            all_int = false;
                        }
                        sum += f;
                        count += 1;
                    }
                }
            }
            if count == 0 {
                return Value::Null;
            }
            if func == AggFunc::Avg {
                Value::float(sum / count as f64)
            } else if all_int && sum.fract() == 0.0 && sum.abs() < 9e15 {
                Value::int(sum as i64)
            } else {
                Value::float(sum)
            }
        }
        AggFunc::Min | AggFunc::Max => {
            let Some(c) = col else { return Value::Null };
            let mut best: Option<&Value> = None;
            for r in group {
                if let Some(v) = r.get(c) {
                    if v.is_null() {
                        continue;
                    }
                    best = Some(match best {
                        None => v,
                        Some(b) => {
                            let o = cmp_values(v, b);
                            if (func == AggFunc::Min && o == std::cmp::Ordering::Less) || (func == AggFunc::Max && o == std::cmp::Ordering::Greater) {
                                v
                            } else {
                                b
                            }
                        }
                    });
                }
            }
            best.cloned().unwrap_or(Value::Null)
        }
    }
}

// ---------------------------------------------------------------------------
// Formatter
// ---------------------------------------------------------------------------

const KEYWORDS: &[&str] = &[
    "SELECT", "DISTINCT", "FROM", "WHERE", "GROUP", "BY", "HAVING", "ORDER", "LIMIT", "OFFSET", "AS", "AND", "OR", "NOT",
    "IN", "IS", "NULL", "LIKE", "ASC", "DESC", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "ON", "UNION",
    "ALL", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "ALTER", "DROP", "INDEX", "VIEW",
    "PRIMARY", "KEY", "FOREIGN", "REFERENCES", "DEFAULT", "UNIQUE", "CASE", "WHEN", "THEN", "ELSE", "END", "EXISTS", "BETWEEN",
    "TRUE", "FALSE", "WITH", "RETURNING",
];

fn tok_text(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => {
            let up = s.to_ascii_uppercase();
            if KEYWORDS.contains(&up.as_str()) {
                up
            } else {
                s.clone()
            }
        }
        Tok::Str(s) => format!("'{}'", s.replace('\'', "''")),
        Tok::Num(f) => {
            if f.fract() == 0.0 && f.abs() < 9e15 {
                format!("{}", *f as i64)
            } else {
                format!("{}", f)
            }
        }
        Tok::Sym(c) => c.to_string(),
        Tok::Op(o) => o.clone(),
        Tok::Eof => String::new(),
    }
}

/// Pretty-print SQL with uppercase keywords and clause line breaks.
pub fn format_sql(sql: &str) -> Result<String, String> {
    let toks = tokenize(sql)?;
    let toks: Vec<Tok> = toks.into_iter().filter(|t| *t != Tok::Eof).collect();
    let mut out = String::new();
    let mut depth = 0i32;
    let mut prev: Option<String> = None;
    let mut clause = String::new();
    let needs_space = |prev: &Option<String>, cur: &str| -> bool {
        let Some(p) = prev else { return false };
        if p == "(" || p == "." || p == "-" && cur.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if cur == ")" || cur == "," || cur == "." || cur == ";" {
            return false;
        }
        if cur == "(" {
            // function call: no space after identifier
            return !p.chars().next().map(|c| c.is_alphanumeric() || c == '_').unwrap_or(false);
        }
        true
    };
    let mut i = 0usize;
    while i < toks.len() {
        let raw = tok_text(&toks[i]);
        let up = raw.to_ascii_uppercase();
        // Multi-word clauses
        if (up == "GROUP" || up == "ORDER") && i + 1 < toks.len() && matches!(&toks[i + 1], Tok::Ident(s) if s.eq_ignore_ascii_case("BY")) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&up);
            out.push_str(" BY");
            prev = Some("BY".into());
            clause = format!("{} BY", up);
            i += 2;
            continue;
        }
        if matches!(up.as_str(), "LEFT" | "RIGHT" | "INNER" | "FULL" | "CROSS") {
            // Join sequences: LEFT [OUTER] JOIN
            let mut j = i;
            let mut words = vec![up.clone()];
            while j + 1 < toks.len() && toks[j + 1] != toks[j] {
                let nxt = tok_text(&toks[j + 1]).to_ascii_uppercase();
                if matches!(nxt.as_str(), "OUTER" | "JOIN") {
                    words.push(nxt.clone());
                    j += 1;
                    if nxt == "JOIN" {
                        break;
                    }
                } else {
                    break;
                }
            }
            if words.last().map(|w| w == "JOIN").unwrap_or(false) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&words.join(" "));
                prev = Some("JOIN".into());
                clause = "JOIN".into();
                i = j + 1;
                continue;
            }
        }
        if matches!(up.as_str(), "SELECT" | "FROM" | "WHERE" | "HAVING" | "LIMIT" | "OFFSET" | "UNION" | "VALUES" | "SET" | "JOIN") {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&up);
            prev = Some(up.clone());
            clause = up.clone();
            i += 1;
            continue;
        }
        if raw.eq_ignore_ascii_case("ON") {
            clause = "ON".into();
        }
        if (up == "AND" || up == "OR") && depth == 0 && matches!(clause.as_str(), "WHERE" | "HAVING" | "ON") {
            out.push('\n');
            out.push_str("  ");
            out.push_str(&up);
            prev = Some(up);
            i += 1;
            continue;
        }
        if raw == "(" {
            if needs_space(&prev, &raw) {
                out.push(' ');
            }
            out.push('(');
            depth += 1;
            prev = Some("(".into());
            i += 1;
            continue;
        }
        if raw == ")" {
            out.push(')');
            depth = (depth - 1).max(0);
            prev = Some(")".into());
            i += 1;
            continue;
        }
        if raw == "," {
            out.push(',');
            prev = Some(",".into());
            i += 1;
            continue;
        }
        if raw == ";" {
            out.push(';');
            out.push('\n');
            prev = Some(";".into());
            i += 1;
            continue;
        }
        if raw == "." {
            out.push('.');
            prev = Some(".".into());
            i += 1;
            continue;
        }
        if needs_space(&prev, &raw) {
            out.push(' ');
        }
        out.push_str(&raw);
        prev = Some(raw);
        i += 1;
    }
    Ok(out.trim().to_string())
}

/// Parse SQL without executing: returns the list of referenced columns/tables
/// as a JSON object (used by `sql.parse`).
pub fn parse_summary(sql: &str) -> Result<Value, String> {
    let toks = tokenize(sql)?;
    let mut parser = Parser { t: toks, p: 0 };
    let q = parser.parse_query()?;
    let items: Vec<Value> = q
        .items
        .iter()
        .map(|i| match i {
            SelectItem::Star => Value::from("*"),
            SelectItem::Column { col, alias } => {
                if let Some(a) = alias {
                    Value::from(format!("{} AS {}", col, a))
                } else {
                    Value::from(col.as_str())
                }
            }
            SelectItem::Aggregate { func, col, alias } => {
                let base = format!("{}({})", func.lower(), col.clone().unwrap_or_else(|| "*".into()));
                Value::from(match alias {
                    Some(a) => format!("{} AS {}", base, a),
                    None => base,
                })
            }
        })
        .collect();
    Ok(Value::obj(vec![
        ("type", Value::from("select")),
        ("distinct", Value::Bool(q.distinct)),
        ("table", Value::from(q.table.as_str())),
        ("columns", Value::Arr(items)),
        ("has_where", Value::Bool(q.where_.is_some())),
        ("group_by", Value::from(q.group_by.clone())),
        ("has_having", Value::Bool(q.having.is_some())),
        ("order_by", Value::Arr(q.order_by.iter().map(|(c, d)| Value::from(format!("{} {}", c, if *d { "DESC" } else { "ASC" }))).collect())),
        ("limit", q.limit.map(Value::from).unwrap_or(Value::Null)),
        ("offset", Value::from(q.offset)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    fn tables() -> BTreeMap<String, Vec<Value>> {
        let rows = jparse(
            r#"[
            {"id": 1, "name": "Ada", "dept": "eng", "salary": 120, "city": "London"},
            {"id": 2, "name": "Bob", "dept": "eng", "salary": 100, "city": null},
            {"id": 3, "name": "Cara", "dept": "sales", "salary": 90, "city": "Paris"},
            {"id": 4, "name": "Dan", "dept": "sales", "salary": 95, "city": "Paris"},
            {"id": 5, "name": "Eve", "dept": "hr", "salary": 80, "city": "Berlin"}
        ]"#,
        )
        .unwrap();
        let mut t = BTreeMap::new();
        t.insert("people".to_string(), rows.as_arr().unwrap().clone());
        t
    }

    fn rows(v: &Value) -> Vec<Vec<Value>> {
        v.get_arr("rows").unwrap().clone().into_iter().map(|r| r.as_arr().unwrap().clone()).collect()
    }

    #[test]
    fn select_where_order_limit() {
        let t = tables();
        let r = execute("SELECT name, salary FROM people WHERE dept = 'eng' ORDER BY salary DESC", &t).unwrap();
        assert_eq!(r.get_arr("columns").unwrap(), &vec![Value::from("name"), Value::from("salary")]);
        let rr = rows(&r);
        assert_eq!(rr.len(), 2);
        assert_eq!(rr[0][0].as_str(), Some("Ada"));
        assert_eq!(rr[1][0].as_str(), Some("Bob"));
        let r2 = execute("select * from people where salary >= 95 order by id limit 2 offset 1", &t).unwrap();
        let rr2 = rows(&r2);
        assert_eq!(rr2.len(), 2);
        assert_eq!(rr2[0][0].as_i64(), Some(2));
        assert_eq!(rr2[1][0].as_i64(), Some(4));
        assert_eq!(r2.get_i64("total_rows"), Some(3));
        let r3 = execute("SELECT id AS ident, name FROM people WHERE id = 3", &t).unwrap();
        assert_eq!(r3.get_arr("columns").unwrap()[0].as_str(), Some("ident"));
        assert_eq!(rows(&r3)[0][0].as_i64(), Some(3));
    }

    #[test]
    fn where_operators() {
        let t = tables();
        let q = |sql: &str| rows(&execute(sql, &t).unwrap()).len();
        assert_eq!(q("SELECT * FROM people WHERE name != 'Ada'"), 4);
        assert_eq!(q("SELECT * FROM people WHERE name LIKE 'A%'"), 1);
        assert_eq!(q("SELECT * FROM people WHERE name LIKE '%a'"), 2); // Ada, Cara
        assert_eq!(q("SELECT * FROM people WHERE name LIKE '_ob'"), 1);
        assert_eq!(q("SELECT * FROM people WHERE NOT name LIKE '%a'"), 3);
        assert_eq!(q("SELECT * FROM people WHERE dept IN ('eng', 'hr')"), 3);
        assert_eq!(q("SELECT * FROM people WHERE dept NOT IN ('eng', 'hr')"), 2);
        assert_eq!(q("SELECT * FROM people WHERE city IS NULL"), 1);
        assert_eq!(q("SELECT * FROM people WHERE city IS NOT NULL"), 4);
        assert_eq!(q("SELECT * FROM people WHERE dept = 'eng' AND salary > 110"), 1);
        assert_eq!(q("SELECT * FROM people WHERE dept = 'hr' OR salary > 110"), 2);
        assert_eq!(q("SELECT * FROM people WHERE (dept = 'sales' OR dept = 'hr') AND salary < 92"), 2);
        assert_eq!(q("SELECT * FROM people WHERE city = NULL"), 0);
        assert_eq!(q("SELECT DISTINCT dept FROM people"), 3);
        assert_eq!(q("SELECT DISTINCT city FROM people"), 4);
    }

    #[test]
    fn aggregates_and_groups() {
        let t = tables();
        let r = execute("SELECT COUNT(*) AS n, AVG(salary) AS avg_sal, MIN(salary) AS lo, MAX(salary) AS hi, SUM(salary) AS total FROM people", &t).unwrap();
        let rr = rows(&r);
        assert_eq!(rr[0][0].as_i64(), Some(5));
        assert_eq!(rr[0][1].as_f64(), Some(97.0));
        assert_eq!(rr[0][2].as_i64(), Some(80));
        assert_eq!(rr[0][3].as_i64(), Some(120));
        assert_eq!(rr[0][4].as_i64(), Some(485));
        let r2 = execute("SELECT dept, COUNT(*) AS n, SUM(salary) AS total FROM people GROUP BY dept ORDER BY total DESC", &t).unwrap();
        let rr2 = rows(&r2);
        assert_eq!(rr2.len(), 3);
        assert_eq!(rr2[0][0].as_str(), Some("eng"));
        assert_eq!(rr2[0][1].as_i64(), Some(2));
        assert_eq!(rr2[0][2].as_i64(), Some(220));
        assert_eq!(rr2[2][0].as_str(), Some("hr"));
        let r3 = execute("SELECT dept, COUNT(*) AS n FROM people GROUP BY dept HAVING COUNT(*) > 1 ORDER BY dept", &t).unwrap();
        let rr3 = rows(&r3);
        assert_eq!(rr3.len(), 2);
        assert_eq!(rr3[0][0].as_str(), Some("eng"));
        let r4 = execute("SELECT COUNT(city) AS with_city FROM people", &t).unwrap();
        assert_eq!(rows(&r4)[0][0].as_i64(), Some(4));
        let r5 = execute("SELECT dept, COUNT(*) AS n FROM people WHERE salary > 1000 GROUP BY dept", &t).unwrap();
        assert_eq!(rows(&r5).len(), 0);
        let r6 = execute("SELECT COUNT(*) AS n FROM people WHERE salary > 1000", &t).unwrap();
        assert_eq!(rows(&r6)[0][0].as_i64(), Some(0));
    }

    #[test]
    fn errors_are_helpful() {
        let t = tables();
        let e = execute("SELECT nmae FROM people", &t).unwrap_err();
        assert!(e.contains("unknown column 'nmae'"));
        assert!(e.contains("did you mean 'name'"));
        assert!(execute("SELECT * FROM missing_table", &t).unwrap_err().contains("unknown table"));
        assert!(execute("SELECT * FROM people WHERE", &t).unwrap_err().contains("expected"));
        assert!(execute("SELECT dept FROM people WHERE),", &t).is_err());
        assert!(execute("UPDATE people SET x = 1", &t).is_err());
        assert!(execute("SELECT * FROM people WHERE id = 'unterminated", &t).is_err());
        assert!(execute("SELECT FOO(name) FROM people", &t).unwrap_err().contains("unknown function"));
    }

    #[test]
    fn formatter() {
        let f = format_sql("select name,count(*) as n from people where dept='eng' and salary>10 or city is null group by name order by n desc limit 5").unwrap();
        assert!(f.starts_with("SELECT name, count(*) AS n\nFROM people\nWHERE dept = 'eng'\n  AND salary > 10\n  OR city IS NULL\nGROUP BY name\nORDER BY n DESC\nLIMIT 5"), "got:\n{}", f);
        let f2 = format_sql("select * from a left join b on a.id=b.id where a.x in (1,2,3)").unwrap();
        assert!(f2.contains("LEFT JOIN b"), "got:\n{}", f2);
        assert!(f2.contains("a.id = b.id"));
        assert!(format_sql("select 'a' from").is_ok());
        assert!(parse_summary("SELECT DISTINCT dept, COUNT(*) AS n FROM people GROUP BY dept LIMIT 3").unwrap().get_arr("columns").unwrap().len() == 2);
    }
}
