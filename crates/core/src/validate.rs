//! Input validation and coercion against a tool's declared parameters.
//! Produces self-describing errors (missing/wrong/unknown params + suggestions).

use crate::error::ToolError;
use crate::json::{Number, Value};
use crate::tool::{Param, ParamType, Tool};
use crate::util::closest;

/// Validate `args` against `tool` and return a normalized object with defaults
/// applied and CLI-friendly coercions (numeric strings, stringified scalars).
pub fn validate_args(tool: &Tool, args: &Value) -> Result<Value, ToolError> {
    let empty = Value::Obj(Vec::new());
    let args = match args {
        Value::Null => &empty,
        v @ Value::Obj(_) => v,
        other => {
            return Err(ToolError::invalid(format!(
                "arguments for '{}' must be a JSON object, got {}",
                tool.name,
                other.type_name()
            ))
            .with_hint("pass arguments like {\"param\": value}"))
        }
    };

    // Reject unknown parameters with a suggestion (semantic aliases first).
    if let Some(provided) = args.as_obj() {
        let names = tool.param_names();
        for (k, _) in provided {
            if tool.find_param(k).is_none() {
                let suggested = alias_suggestion(k, &names)
                    .map(str::to_string)
                    .or_else(|| closest(k, names.iter().copied()));
                let hint = match suggested {
                    Some(s) => format!("did you mean '{}'? valid parameters: {}", s, names.join(", ")),
                    None => format!("valid parameters: {}", names.join(", ")),
                };
                return Err(ToolError::invalid_param(k, format!("unknown parameter '{}' for tool '{}'", k, tool.name))
                    .with_hint(hint));
            }
        }
    }

    let mut out: Vec<(String, Value)> = Vec::new();
    for p in &tool.params {
        match args.get(p.name) {
            None | Some(Value::Null) => {
                if let Some(d) = &p.default {
                    out.push((p.name.to_string(), d.clone()));
                } else if p.required {
                    return Err(ToolError::invalid_param(
                        p.name,
                        format!("missing required parameter '{}': {}", p.name, p.desc),
                    )
                    .with_hint(format!("required parameters: {}", required_list(tool))));
                }
            }
            Some(v) => {
                let coerced = coerce(p, v)?;
                check_constraints(p, &coerced)?;
                out.push((p.name.to_string(), coerced));
            }
        }
    }
    Ok(Value::Obj(out))
}

fn alias_suggestion<'a>(unknown: &str, valid: &[&'a str]) -> Option<&'a str> {
    let groups: &[&[&str]] = &[
        &["input_path", "path", "file", "file_path"],
        &["output_path", "out", "output", "out_path"],
        &["source", "src", "from_path", "input_path", "path"],
        &["dest", "dst", "to_path", "target", "output_path"],
        &["input", "text", "content", "data", "body"],
    ];
    let lower = unknown.to_ascii_lowercase();
    for group in groups {
        if group.contains(&lower.as_str()) {
            for &candidate in *group {
                if let Some(&v) = valid.iter().find(|&&n| n == candidate) {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn required_list(tool: &Tool) -> String {
    let names: Vec<&str> = tool
        .params
        .iter()
        .filter(|p| p.required && p.default.is_none())
        .map(|p| p.name)
        .collect();
    if names.is_empty() {
        "(none)".to_string()
    } else {
        names.join(", ")
    }
}

fn coerce(p: &Param, v: &Value) -> Result<Value, ToolError> {
    let wrong = |expected: &str, got: &Value| {
        ToolError::invalid_param(
            p.name,
            format!("parameter '{}' must be {}, got {}", p.name, expected, got.type_name()),
        )
        .with_hint(format!("{} — {}", p.desc, p.name))
    };
    match p.ty {
        ParamType::Any => Ok(v.clone()),
        ParamType::String => match v {
            Value::Str(_) => Ok(v.clone()),
            Value::Num(n) => Ok(Value::Str(n.to_string())),
            Value::Bool(b) => Ok(Value::Str(b.to_string())),
            other => Err(wrong("a string", other)),
        },
        ParamType::Integer => match v {
            Value::Num(Number::Int(i)) => Ok(Value::from(*i)),
            Value::Num(Number::Float(f)) if f.is_finite() && f.fract() == 0.0 => Ok(Value::from(*f as i64)),
            Value::Str(s) => s
                .trim()
                .parse::<i64>()
                .map(Value::from)
                .map_err(|_| wrong("an integer", v)),
            other => Err(wrong("an integer", other)),
        },
        ParamType::Number => match v {
            Value::Num(_) => Ok(v.clone()),
            Value::Str(s) => s
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .map(Value::from)
                .ok_or_else(|| wrong("a number", v)),
            other => Err(wrong("a number", other)),
        },
        ParamType::Boolean => match v {
            Value::Bool(_) => Ok(v.clone()),
            Value::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
                "false" | "0" | "no" | "off" => Ok(Value::Bool(false)),
                _ => Err(wrong("a boolean (true/false)", v)),
            },
            Value::Num(Number::Int(0)) => Ok(Value::Bool(false)),
            Value::Num(Number::Int(1)) => Ok(Value::Bool(true)),
            other => Err(wrong("a boolean", other)),
        },
        ParamType::Array => match v {
            Value::Arr(_) => Ok(v.clone()),
            other => Err(wrong("an array", other)),
        },
        ParamType::Object => match v {
            Value::Obj(_) => Ok(v.clone()),
            Value::Str(s) => {
                // Accept a JSON-encoded object string (common from CLI).
                match crate::json::parse(s) {
                    Ok(parsed @ Value::Obj(_)) => Ok(parsed),
                    _ => Err(wrong("an object", v)),
                }
            }
            other => Err(wrong("an object", other)),
        },
    }
}

fn check_constraints(p: &Param, v: &Value) -> Result<(), ToolError> {
    if !p.values.is_empty() {
        let ok = match v {
            Value::Str(s) => p.values.iter().any(|x| x.eq_ignore_ascii_case(s)),
            _ => false,
        };
        if !ok {
            return Err(ToolError::invalid_param(
                p.name,
                format!("invalid value for '{}': {}", p.name, v),
            )
            .with_hint(format!("valid values: {}", p.values.join(", "))));
        }
    }
    if let Some(n) = v.as_f64() {
        if matches!(p.ty, ParamType::Integer | ParamType::Number) {
            if let Some(min) = p.min {
                if n < min {
                    return Err(ToolError::invalid_param(
                        p.name,
                        format!("parameter '{}' is {} but must be >= {}", p.name, n, min),
                    ));
                }
            }
            if let Some(max) = p.max {
                if n > max {
                    return Err(ToolError::invalid_param(
                        p.name,
                        format!("parameter '{}' is {} but must be <= {}", p.name, n, max),
                    ));
                }
            }
        }
    }
    let len = match v {
        Value::Str(s) => Some(s.chars().count()),
        Value::Arr(a) => Some(a.len()),
        _ => None,
    };
    if let Some(len) = len {
        if let Some(min) = p.min_len {
            if len < min {
                return Err(ToolError::invalid_param(
                    p.name,
                    format!("parameter '{}' is too short ({} < {})", p.name, len, min),
                ));
            }
        }
        if let Some(max) = p.max_len {
            if len > max {
                return Err(ToolError::invalid_param(
                    p.name,
                    format!("parameter '{}' is too long ({} > {})", p.name, len, max),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;
    use crate::tool::{Param, Tool};

    fn tool() -> Tool {
        Tool::new("test.echo", "test", "echo")
            .param(Param::string("text", "text to echo"))
            .param(Param::integer("count", "repeat count").default(1).min(1.0).max(10.0))
            .param(Param::string("mode", "mode").values(&["upper", "lower"]).optional())
            .param(Param::boolean("loud", "exclaim").optional())
    }

    #[test]
    fn applies_defaults_and_coercions() {
        let v = validate_args(&tool(), &parse(r#"{"text":123,"count":"3","loud":"true"}"#).unwrap()).unwrap();
        assert_eq!(v.get_str("text"), Some("123"));
        assert_eq!(v.get_i64("count"), Some(3));
        assert_eq!(v.get_bool("loud"), Some(true));
        // default applied
        let v2 = validate_args(&tool(), &parse(r#"{"text":"hi"}"#).unwrap()).unwrap();
        assert_eq!(v2.get_i64("count"), Some(1));
    }

    #[test]
    fn rejects_unknown_with_suggestion() {
        let e = validate_args(&tool(), &parse(r#"{"txet":"hi","text":"x"}"#).unwrap()).unwrap_err();
        assert_eq!(e.code, crate::error::ErrorCode::InvalidInput);
        assert!(e.hint.unwrap().contains("did you mean 'text'"));
    }

    #[test]
    fn rejects_missing_required() {
        let e = validate_args(&tool(), &parse(r#"{}"#).unwrap()).unwrap_err();
        assert_eq!(e.param.as_deref(), Some("text"));
        assert!(e.message.contains("missing required parameter 'text'"));
    }

    #[test]
    fn rejects_bad_enum_and_bounds() {
        assert!(validate_args(&tool(), &parse(r#"{"text":"a","mode":"sideways"}"#).unwrap()).is_err());
        let e = validate_args(&tool(), &parse(r#"{"text":"a","count":99}"#).unwrap()).unwrap_err();
        assert!(e.message.contains("<= 10"));
    }

    #[test]
    fn type_mismatch_error_does_not_repeat_expected_type() {
        let e = validate_args(&tool(), &parse(r#"{"text":["not","a","str"]}"#).unwrap()).unwrap_err();
        assert_eq!(e.message, "parameter 'text' must be a string, got array");
    }
}
