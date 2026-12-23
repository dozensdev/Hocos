//! Pure-Rust math tools: expression evaluation, descriptive statistics, matrices.

use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Expression evaluator (recursive descent, zero recursion blowup guard)
// ---------------------------------------------------------------------------

struct ExprParser<'a> {
    s: &'a [u8],
    i: usize,
    vars: &'a HashMap<String, f64>,
    depth: usize,
}

impl<'a> ExprParser<'a> {
    fn new(input: &'a str, vars: &'a HashMap<String, f64>) -> Self {
        ExprParser { s: input.as_bytes(), i: 0, vars, depth: 0 }
    }
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.i).copied()
    }
    fn bump(&mut self) {
        self.i += 1;
    }
    fn enter(&mut self) -> Result<(), ToolError> {
        self.depth += 1;
        if self.depth > 128 {
            Err(ToolError::limit("expression nesting too deep"))
        } else {
            Ok(())
        }
    }
    fn parse_expr(&mut self) -> Result<f64, ToolError> {
        self.enter()?;
        let mut lhs = self.parse_term()?;
        while let Some(c) = self.peek() {
            match c {
                b'+' => {
                    self.bump();
                    lhs += self.parse_term()?;
                }
                b'-' => {
                    self.bump();
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        self.depth -= 1;
        Ok(lhs)
    }
    fn parse_term(&mut self) -> Result<f64, ToolError> {
        let mut lhs = self.parse_power()?;
        while let Some(c) = self.peek() {
            match c {
                b'*' => {
                    self.bump();
                    lhs *= self.parse_power()?;
                }
                b'/' => {
                    self.bump();
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return Err(ToolError::invalid("division by zero"));
                    }
                    lhs /= rhs;
                }
                b'%' => {
                    self.bump();
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return Err(ToolError::invalid("modulo by zero"));
                    }
                    lhs %= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }
    fn parse_power(&mut self) -> Result<f64, ToolError> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.bump();
            let exp = self.parse_power()?; // right-associative
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }
    fn parse_unary(&mut self) -> Result<f64, ToolError> {
        match self.peek() {
            Some(b'+') => {
                self.bump();
                self.parse_unary()
            }
            Some(b'-') => {
                self.bump();
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }
    fn parse_number(&mut self) -> Result<f64, ToolError> {
        let start = self.i;
        while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.') {
            self.i += 1;
        }
        if self.i < self.s.len() && (self.s[self.i] == b'e' || self.s[self.i] == b'E') {
            self.i += 1;
            if self.i < self.s.len() && (self.s[self.i] == b'+' || self.s[self.i] == b'-') {
                self.i += 1;
            }
            while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                self.i += 1;
            }
        }
        let tok = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
        tok.parse::<f64>().map_err(|_| ToolError::parse(format!("invalid number '{}'", tok)))
    }
    fn parse_ident(&mut self) -> String {
        let start = self.i;
        while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_') {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
    }
    fn parse_primary(&mut self) -> Result<f64, ToolError> {
        match self.peek() {
            Some(b'(') => {
                self.bump();
                let v = self.parse_expr()?;
                if self.peek() != Some(b')') {
                    return Err(ToolError::parse("missing closing ')'"));
                }
                self.bump();
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => self.parse_number(),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                let name = self.parse_ident();
                if self.peek() == Some(b'(') {
                    self.bump();
                    let mut args = Vec::new();
                    if self.peek() != Some(b')') {
                        loop {
                            args.push(self.parse_expr()?);
                            match self.peek() {
                                Some(b',') => self.bump(),
                                Some(b')') => break,
                                _ => return Err(ToolError::parse(format!("expected ',' or ')' in {}()", name))),
                            }
                        }
                    }
                    self.bump();
                    return eval_fn(&name, &args);
                }
                if let Some(&v) = self.vars.get(&name) {
                    return Ok(v);
                }
                match name.to_ascii_lowercase().as_str() {
                    "pi" => Ok(std::f64::consts::PI),
                    "e" => Ok(std::f64::consts::E),
                    "tau" => Ok(std::f64::consts::TAU),
                    _ => Err(ToolError::invalid(format!("unknown identifier '{}'", name))),
                }
            }
            Some(c) => Err(ToolError::parse(format!("unexpected character '{}'", c as char))),
            None => Err(ToolError::parse("unexpected end of expression")),
        }
    }
}

fn eval_fn(name: &str, args: &[f64]) -> Result<f64, ToolError> {
    let need1 = || -> Result<f64, ToolError> {
        if args.len() != 1 {
            return Err(ToolError::invalid(format!("{}() takes 1 argument", name)));
        }
        Ok(args[0])
    };
    let need2 = || -> Result<(f64, f64), ToolError> {
        if args.len() != 2 {
            return Err(ToolError::invalid(format!("{}() takes 2 arguments", name)));
        }
        Ok((args[0], args[1]))
    };
    match name.to_ascii_lowercase().as_str() {
        "sqrt" => Ok(need1()?.sqrt()),
        "abs" => Ok(need1()?.abs()),
        "sin" => Ok(need1()?.sin()),
        "cos" => Ok(need1()?.cos()),
        "tan" => Ok(need1()?.tan()),
        "asin" => Ok(need1()?.asin()),
        "acos" => Ok(need1()?.acos()),
        "atan" => Ok(need1()?.atan()),
        "sinh" => Ok(need1()?.sinh()),
        "cosh" => Ok(need1()?.cosh()),
        "tanh" => Ok(need1()?.tanh()),
        "ln" => Ok(need1()?.ln()),
        "log" | "log10" => Ok(need1()?.log10()),
        "log2" => Ok(need1()?.log2()),
        "exp" => Ok(need1()?.exp()),
        "floor" => Ok(need1()?.floor()),
        "ceil" => Ok(need1()?.ceil()),
        "round" => Ok(need1()?.round()),
        "pow" => {
            let (a, b) = need2()?;
            Ok(a.powf(b))
        }
        "min" => {
            if args.is_empty() {
                return Err(ToolError::invalid("min() requires at least 1 argument"));
            }
            Ok(args.iter().copied().fold(f64::INFINITY, f64::min))
        }
        "max" => {
            if args.is_empty() {
                return Err(ToolError::invalid("max() requires at least 1 argument"));
            }
            Ok(args.iter().copied().fold(f64::NEG_INFINITY, f64::max))
        }
        "sum" => Ok(args.iter().sum()),
        "avg" | "mean" => {
            if args.is_empty() {
                return Err(ToolError::invalid("avg() requires at least 1 argument"));
            }
            Ok(args.iter().sum::<f64>() / args.len() as f64)
        }
        _ => Err(ToolError::invalid(format!("unknown function '{}'", name))),
    }
}

fn t_eval(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let expr = req_str(args, "expression")?;
    let mut vars = HashMap::new();
    if let Some(obj_map) = args.get("vars").and_then(|v| v.as_obj()) {
        for (k, v) in obj_map {
            let n = v.as_f64().ok_or_else(|| ToolError::invalid_param("vars", format!("variable '{}' must be numeric", k)))?;
            vars.insert(k.clone(), n);
        }
    }
    let mut p = ExprParser::new(expr, &vars);
    let val = p.parse_expr()?;
    if p.peek().is_some() {
        return Err(ToolError::parse(format!("unexpected trailing input at position {}", p.i)));
    }
    if !val.is_finite() {
        return Err(ToolError::invalid("result is not finite (NaN or Infinity)"));
    }
    Ok(obj(vec![("value", Value::from(val))]))
}

// ---------------------------------------------------------------------------
// Descriptive statistics
// ---------------------------------------------------------------------------

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = p / 100.0 * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

fn t_stats(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let arr = args.get("values").and_then(|v| v.as_arr()).ok_or_else(|| ToolError::invalid_param("values", "provide numeric array 'values'"))?;
    if arr.is_empty() {
        return Err(ToolError::invalid_param("values", "array cannot be empty"));
    }
    let mut nums = Vec::with_capacity(arr.len());
    for v in arr {
        let n = v.as_f64().ok_or_else(|| ToolError::invalid_param("values", "all elements must be numbers"))?;
        if !n.is_finite() {
            return Err(ToolError::invalid_param("values", "values must be finite"));
        }
        nums.push(n);
    }
    let sample = opt_bool(args, "sample", false);
    let n = nums.len();
    let sum: f64 = nums.iter().sum();
    let mean = sum / n as f64;
    let denom = if sample && n > 1 { (n - 1) as f64 } else { n as f64 };
    let var = nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / denom;
    nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min = nums[0];
    let max = nums[n - 1];
    Ok(obj(vec![
        ("count", Value::from(n)),
        ("sum", Value::from(sum)),
        ("mean", Value::from(mean)),
        ("median", Value::from(percentile(&nums, 50.0))),
        ("min", Value::from(min)),
        ("max", Value::from(max)),
        ("range", Value::from(max - min)),
        ("variance", Value::from(var)),
        ("stddev", Value::from(var.sqrt())),
        ("p25", Value::from(percentile(&nums, 25.0))),
        ("p75", Value::from(percentile(&nums, 75.0))),
        ("p95", Value::from(percentile(&nums, 95.0))),
    ]))
}

// ---------------------------------------------------------------------------
// Matrix operations
// ---------------------------------------------------------------------------

fn parse_matrix(args: &Value, key: &str) -> Result<Vec<Vec<f64>>, ToolError> {
    let rows = args.get(key).and_then(|v| v.as_arr()).ok_or_else(|| ToolError::invalid_param(key, format!("missing matrix '{}'", key)))?;
    if rows.is_empty() {
        return Err(ToolError::invalid_param(key, "matrix cannot be empty"));
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut cols: Option<usize> = None;
    for r in rows {
        let cs = r.as_arr().ok_or_else(|| ToolError::invalid_param(key, "matrix must be an array of numeric rows"))?;
        if cs.is_empty() {
            return Err(ToolError::invalid_param(key, "matrix row cannot be empty"));
        }
        if let Some(w) = cols {
            if cs.len() != w {
                return Err(ToolError::invalid_param(key, "matrix rows must have equal length"));
            }
        } else {
            cols = Some(cs.len());
        }
        let mut row = Vec::with_capacity(cs.len());
        for c in cs {
            row.push(c.as_f64().ok_or_else(|| ToolError::invalid_param(key, "matrix entries must be numbers"))?);
        }
        out.push(row);
    }
    Ok(out)
}

fn mat_to_val(m: &[Vec<f64>]) -> Value {
    Value::Arr(m.iter().map(|r| Value::Arr(r.iter().map(|&x| Value::from(x)).collect())).collect())
}

fn mat_det(mut m: Vec<Vec<f64>>) -> f64 {
    let n = m.len();
    let mut sign = 1.0;
    for i in 0..n {
        let mut pivot = i;
        let mut max_v = m[i][i].abs();
        for r in (i + 1)..n {
            if m[r][i].abs() > max_v {
                max_v = m[r][i].abs();
                pivot = r;
            }
        }
        if max_v == 0.0 {
            return 0.0;
        }
        if pivot != i {
            m.swap(i, pivot);
            sign = -sign;
        }
        let diag = m[i][i];
        for r in (i + 1)..n {
            let factor = m[r][i] / diag;
            for c in i..n {
                m[r][c] -= factor * m[i][c];
            }
        }
    }
    let mut det = sign;
    for i in 0..n {
        det *= m[i][i];
    }
    det
}

fn t_matrix(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let op = req_str(args, "op")?.to_ascii_lowercase();
    let a = parse_matrix(args, "a")?;
    let (ar, ac) = (a.len(), a[0].len());
    match op.as_str() {
        "transpose" => {
            let mut out = vec![vec![0.0; ar]; ac];
            for r in 0..ar {
                for c in 0..ac {
                    out[c][r] = a[r][c];
                }
            }
            Ok(obj(vec![("matrix", mat_to_val(&out))]))
        }
        "trace" => {
            if ar != ac {
                return Err(ToolError::invalid("trace requires a square matrix"));
            }
            let tr: f64 = (0..ar).map(|i| a[i][i]).sum();
            Ok(obj(vec![("value", Value::from(tr))]))
        }
        "det" => {
            if ar != ac {
                return Err(ToolError::invalid("det requires a square matrix"));
            }
            if ar > 64 {
                return Err(ToolError::limit("det limited to 64x64 matrices"));
            }
            Ok(obj(vec![("value", Value::from(mat_det(a)))]))
        }
        "scale" => {
            let k = args.get("scalar").and_then(|v| v.as_f64()).ok_or_else(|| ToolError::invalid_param("scalar", "missing numeric 'scalar'"))?;
            let out: Vec<Vec<f64>> = a.iter().map(|r| r.iter().map(|x| x * k).collect()).collect();
            Ok(obj(vec![("matrix", mat_to_val(&out))]))
        }
        "add" | "sub" => {
            let b = parse_matrix(args, "b")?;
            if b.len() != ar || b[0].len() != ac {
                return Err(ToolError::invalid("matrices must have the same dimensions"));
            }
            let s = if op == "add" { 1.0 } else { -1.0 };
            let out: Vec<Vec<f64>> = (0..ar).map(|r| (0..ac).map(|c| a[r][c] + s * b[r][c]).collect()).collect();
            Ok(obj(vec![("matrix", mat_to_val(&out))]))
        }
        "mul" => {
            let b = parse_matrix(args, "b")?;
            let (br, bc) = (b.len(), b[0].len());
            if ac != br {
                return Err(ToolError::invalid(format!("incompatible dimensions: {}x{} * {}x{}", ar, ac, br, bc)));
            }
            let mut out = vec![vec![0.0; bc]; ar];
            for r in 0..ar {
                for k in 0..ac {
                    let av = a[r][k];
                    for c in 0..bc {
                        out[r][c] += av * b[k][c];
                    }
                }
            }
            Ok(obj(vec![("matrix", mat_to_val(&out))]))
        }
        other => Err(ToolError::invalid_param("op", format!("unsupported matrix op '{}'", other))
            .with_hint("add, sub, mul, scale, transpose, trace, det")),
    }
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("math.eval", "math", "Evaluate a mathematical expression with optional variables")
            .param(Param::string("expression", "expression, e.g. sqrt(a^2 + b^2)"))
            .param(Param::object("vars", "optional variable map").optional())
            .permission(Permission::Read)
            .keywords(&["math", "calc", "evaluate", "expression", "formula"])
            .returns("{value}")
            .handler(t_eval),
        Tool::new("math.stats", "math", "Compute descriptive statistics on a numeric array")
            .param(Param::array("values", "array of numbers"))
            .param(Param::boolean("sample", "use sample variance (n-1)").default(false))
            .permission(Permission::Read)
            .keywords(&["math", "stats", "mean", "median", "stddev", "percentile"])
            .returns("{count, sum, mean, median, min, max, range, variance, stddev, p25, p75, p95}")
            .handler(t_stats),
        Tool::new("math.matrix", "math", "Matrix ops: add, sub, mul, scale, transpose, trace, det")
            .param(Param::string("op", "operation").values(&["add", "sub", "mul", "scale", "transpose", "trace", "det"]))
            .param(Param::array("a", "first matrix [[...]]"))
            .param(Param::array("b", "second matrix (for add/sub/mul)").optional())
            .param(Param::number("scalar", "scalar factor (for scale)").optional())
            .permission(Permission::Read)
            .keywords(&["math", "matrix", "determinant", "transpose", "multiply"])
            .returns("{matrix} or {value}")
            .handler(t_matrix),
    ]
}
