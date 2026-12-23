//! Zero-config named pipelines (`cli recipe`).
//!
//! Agents invoke a short recipe name instead of repeating verbose chain JSON.

use hocos_core::json::{obj, Value};
use hocos_core::{CallOptions, CancelToken, Engine};
use std::io::Read;

pub struct RecipeDef {
    pub name: &'static str,
    pub summary: &'static str,
    pub mode: &'static str, // "single" or "chain"
}

pub const RECIPES: &[RecipeDef] = &[
    RecipeDef {
        name: "summarize_csv",
        summary: "Parse CSV and return column statistics & summary",
        mode: "chain",
    },
    RecipeDef {
        name: "clean_log",
        summary: "Normalize timestamps/UUIDs/IPs/numbers and group repeated log lines",
        mode: "single",
    },
    RecipeDef {
        name: "extract_pdf_outline",
        summary: "Extract PDF text and condense boilerplate",
        mode: "chain",
    },
    RecipeDef {
        name: "condense_web",
        summary: "Convert HTML to Markdown, strip badges/comments, or compact JSON API body",
        mode: "single",
    },
    RecipeDef {
        name: "outline_file",
        summary: "Extract imports, types, and function signatures without bodies",
        mode: "single",
    },
    RecipeDef {
        name: "lockfile_deps",
        summary: "Summarize Cargo.lock / package-lock.json / pnpm-lock.yaml / yarn.lock to name@version",
        mode: "single",
    },
    RecipeDef {
        name: "cargo_errors",
        summary: "Keep only cargo test failures, compiler errors/warnings, and summaries",
        mode: "single",
    },
    RecipeDef {
        name: "json_to_toon",
        summary: "Encode uniform flat JSON arrays as compact TOON tabular format",
        mode: "single",
    },
    RecipeDef {
        name: "diff_summary",
        summary: "Keep only file headers, hunks, and +/- lines from git diff",
        mode: "single",
    },
];

fn find_recipe(name: &str) -> Option<&'static RecipeDef> {
    RECIPES.iter().find(|r| r.name == name)
}

fn build_steps(name: &str, input_val: Option<Value>, input_path: Option<&str>) -> Option<Value> {
    let mut base_args = Vec::new();
    if let Some(p) = input_path {
        base_args.push(("input_path".to_string(), Value::from(p)));
    } else if let Some(v) = input_val {
        base_args.push(("input".to_string(), v));
    }

    match name {
        "summarize_csv" => Some(Value::Arr(vec![
            obj(vec![("tool", Value::from("parse.csv")), ("args", Value::obj_owned(base_args))]),
            obj(vec![
                ("tool", Value::from("data.summary")),
                ("args", obj(vec![("input", Value::from("$prev.rows"))])),
            ]),
        ])),
        "clean_log" => Some(Value::Arr(vec![obj(vec![
            ("tool", Value::from("logs.condense")),
            ("args", Value::obj_owned(base_args)),
        ])])),
        "extract_pdf_outline" => Some(Value::Arr(vec![
            obj(vec![("tool", Value::from("pdf.extract_text")), ("args", Value::obj_owned(base_args))]),
            obj(vec![
                ("tool", Value::from("text.condense")),
                ("args", obj(vec![("input", Value::from("$prev.text")), ("mode", Value::from("term"))])),
            ]),
        ])),
        "condense_web" => {
            let mut a = base_args;
            a.push(("mode".to_string(), Value::from("web")));
            Some(Value::Arr(vec![obj(vec![
                ("tool", Value::from("text.condense")),
                ("args", Value::obj_owned(a)),
            ])]))
        }
        "outline_file" => Some(Value::Arr(vec![obj(vec![
            ("tool", Value::from("code.outline")),
            ("args", Value::obj_owned(base_args)),
        ])])),
        "lockfile_deps" => {
            let mut a = base_args;
            a.push(("mode".to_string(), Value::from("lockfile")));
            Some(Value::Arr(vec![obj(vec![
                ("tool", Value::from("text.condense")),
                ("args", Value::obj_owned(a)),
            ])]))
        }
        "cargo_errors" => {
            let mut a = base_args;
            a.push(("mode".to_string(), Value::from("cargo")));
            Some(Value::Arr(vec![obj(vec![
                ("tool", Value::from("text.condense")),
                ("args", Value::obj_owned(a)),
            ])]))
        }
        "json_to_toon" => Some(Value::Arr(vec![obj(vec![
            ("tool", Value::from("data.to_toon")),
            ("args", Value::obj_owned(base_args)),
        ])])),
        "diff_summary" => {
            let mut a = base_args;
            a.push(("mode".to_string(), Value::from("git_diff")));
            Some(Value::Arr(vec![obj(vec![
                ("tool", Value::from("text.condense")),
                ("args", Value::obj_owned(a)),
            ])]))
        }
        _ => None,
    }
}

pub fn run_recipe(
    engine: &Engine,
    args: &[String],
    pretty: bool,
) -> Result<(Option<Value>, String), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    match sub {
        "list" => {
            let json_mode = args.iter().any(|a| a == "--json");
            if json_mode {
                let items = Value::Arr(
                    RECIPES
                        .iter()
                        .map(|r| {
                            obj(vec![
                                ("name", Value::from(r.name)),
                                ("mode", Value::from(r.mode)),
                                ("summary", Value::from(r.summary)),
                            ])
                        })
                        .collect(),
                );
                let out = obj(vec![("recipes", items)]);
                if pretty {
                    println!("{}", out.to_json_pretty());
                } else {
                    println!("{}", out.to_json());
                }
            } else {
                for r in RECIPES {
                    println!("{:<22} [{}] {}", r.name, r.mode, r.summary);
                }
            }
            Ok((None, "recipe.list".to_string()))
        }
        "show" => {
            let name = args.get(1).ok_or("usage: recipe show <name>")?;
            let def = find_recipe(name).ok_or_else(|| format!("unknown recipe '{}' (run 'recipe list')", name))?;
            let steps = build_steps(name, Some(Value::from("<input>")), None).unwrap_or(Value::Null);
            let out = obj(vec![
                ("name", Value::from(def.name)),
                ("mode", Value::from(def.mode)),
                ("summary", Value::from(def.summary)),
                ("steps", steps),
            ]);
            if pretty {
                println!("{}", out.to_json_pretty());
            } else {
                println!("{}", out.to_json());
            }
            Ok((None, format!("recipe.show:{}", name)))
        }
        "run" => {
            let name = args.get(1).ok_or("usage: recipe run <name> [--input STR|--input-path P|--stdin]")?;
            let _ = find_recipe(name).ok_or_else(|| format!("unknown recipe '{}' (run 'recipe list')", name))?;
            let mut input_val: Option<Value> = None;
            let mut input_path: Option<String> = None;
            let mut use_stdin = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--input" => {
                        i += 1;
                        let s = args.get(i).ok_or("missing value for --input")?;
                        input_val = Some(Value::from(s.as_str()));
                    }
                    "--input-path" | "--path" => {
                        i += 1;
                        let s = args.get(i).ok_or("missing value for --input-path")?;
                        input_path = Some(s.to_string());
                    }
                    "--stdin" => use_stdin = true,
                    other => {
                        if input_path.is_none() && input_val.is_none() && !other.starts_with('-') {
                            input_path = Some(other.to_string());
                        } else {
                            return Err(format!("unknown option for recipe run: {}", other));
                        }
                    }
                }
                i += 1;
            }
            if use_stdin {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("failed to read stdin: {}", e))?;
                input_val = Some(Value::from(buf));
            }
            let steps = build_steps(name, input_val, input_path.as_deref())
                .ok_or_else(|| format!("failed to build recipe '{}'", name))?;
            let env = if let Some(arr) = steps.as_arr() {
                if arr.len() == 1 {
                    let t = arr[0].get("tool").and_then(|v| v.as_str()).unwrap_or("");
                    let a = arr[0].get("args").cloned().unwrap_or_else(|| obj(vec![]));
                    engine.execute(t, &a, &CancelToken::new(), &CallOptions::client("cli"))
                } else {
                    engine.execute(
                        "chain",
                        &obj(vec![("steps", steps), ("stop_on_error", Value::Bool(true))]),
                        &CancelToken::new(),
                        &CallOptions::client("cli"),
                    )
                }
            } else {
                return Err("internal recipe error".into());
            };
            Ok((Some(env), format!("recipe:{}", name)))
        }
        other => Err(format!("unknown recipe subcommand '{}' (valid: list, show, run)", other)),
    }
}
