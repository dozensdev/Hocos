//! Database utilities (SQLite via optional `sqlite3` CLI backend, read-only by default).

use crate::common::*;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, ErrorCode, Param, Permission, Tool, ToolError};
use std::process::Command;

fn require_sqlite3(ctx: &Ctx, op: &str) -> Result<std::path::PathBuf, ToolError> {
    if !ctx.policy.allow_exec {
        return Err(ToolError::new(
            ErrorCode::Unsupported,
            format!("{} requires the external 'sqlite3' backend (disabled by policy)", op),
        )
        .with_hint("re-run with --allow-exec and ensure sqlite3 is installed on PATH"));
    }
    find_in_path("sqlite3").ok_or_else(|| {
        ToolError::new(ErrorCode::Unsupported, "external backend 'sqlite3' not found on PATH")
            .with_hint("install sqlite3 or set SQLITE3_PATH")
    })
}

fn run_sqlite(sqlite: &std::path::Path, db: &std::path::Path, args: &[&str], sql: &str) -> Result<String, ToolError> {
    if db.file_name().and_then(|n| n.to_str()).map(|s| s.starts_with('-')).unwrap_or(false) {
        return Err(ToolError::invalid_param("path", "database filename must not start with '-'"));
    }
    let mut cmd = Command::new(sqlite);
    for a in args {
        cmd.arg(a);
    }
    cmd.arg("--").arg(db).arg(sql);
    let out = cmd.output().map_err(|e| ToolError::io(format!("failed to run sqlite3: {}", e)))?;
    if !out.status.success() {
        return Err(ToolError::internal(format!("sqlite3 error: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn looks_read_only_sql(sql: &str) -> bool {
    // Strip single-quoted string literals and SQL comments so keyword/semicolon checks stay accurate.
    let bytes = sql.as_bytes();
    let mut cleaned = String::with_capacity(sql.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            cleaned.push(' ');
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            cleaned.push(' ');
            continue;
        }
        if bytes[i] == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            cleaned.push(' ');
            continue;
        }
        cleaned.push(bytes[i] as char);
        i += 1;
    }
    // Reject stacked statements (anything non-whitespace after a semicolon).
    if let Some(semi) = cleaned.find(';') {
        if !cleaned[semi + 1..].trim().is_empty() {
            return false;
        }
    }
    let upper = cleaned.trim().to_ascii_uppercase();
    let first = upper.split_whitespace().next().unwrap_or("");
    if !matches!(first, "SELECT" | "WITH" | "EXPLAIN" | "PRAGMA" | "VALUES") {
        return false;
    }
    // Reject write/attach/extension keywords inside CTEs or PRAGMAs.
    !upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|tok| {
        matches!(tok, "INSERT" | "UPDATE" | "DELETE" | "DROP" | "ALTER" | "CREATE" | "ATTACH" | "DETACH" | "VACUUM" | "REPLACE" | "LOAD_EXTENSION")
    })
}

fn t_db_tables(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let abs = ctx.resolve_read(path)?;
    if let Ok(bytes) = ctx.read_bytes(&abs) {
        if let Ok(master) = hocos_codecs::sqlite::read_master(&bytes) {
            let tables: Vec<Value> = master
                .into_iter()
                .filter(|m| matches!(m.obj_type.as_str(), "table" | "view") && !m.name.starts_with("sqlite_"))
                .map(|m| obj(vec![("name", Value::from(m.name)), ("type", Value::from(m.obj_type))]))
                .collect();
            let count = tables.len();
            return Ok(obj(vec![
                ("count", Value::from(count)),
                ("backend", Value::from("native")),
                ("tables", Value::Arr(tables)),
            ]));
        }
    }
    let sqlite = require_sqlite3(ctx, "db.tables")?;
    let sql = "SELECT name, type FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY type, name;";
    let out = run_sqlite(&sqlite, &abs, &["-readonly", "-json"], sql)?;
    let parsed = if out.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&out).map_err(|e| ToolError::parse(e.to_string()))? };
    let count = parsed.as_arr().map(|a| a.len()).unwrap_or(0);
    Ok(obj(vec![("count", Value::from(count)), ("backend", Value::from("sqlite3")), ("tables", parsed)]))
}

fn t_db_schema(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let abs = ctx.resolve_read(path)?;
    let table = opt_str(args, "table");
    if let Some(t) = table {
        if !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(ToolError::invalid_param("table", "table name may only contain letters, digits and '_'"));
        }
    }
    if let Ok(bytes) = ctx.read_bytes(&abs) {
        if let Ok(master) = hocos_codecs::sqlite::read_master(&bytes) {
            let items: Vec<Value> = master
                .into_iter()
                .filter(|m| m.sql.is_some() && table.map(|t| m.name == t).unwrap_or(true))
                .map(|m| obj(vec![
                    ("name", Value::from(m.name)),
                    ("type", Value::from(m.obj_type)),
                    ("sql", m.sql.map(Value::from).unwrap_or(Value::Null)),
                ]))
                .collect();
            return Ok(obj(vec![("backend", Value::from("native")), ("schema", Value::Arr(items))]));
        }
    }
    let sqlite = require_sqlite3(ctx, "db.schema")?;
    let sql = match table {
        Some(t) => format!("SELECT sql FROM sqlite_master WHERE name='{}';", t),
        None => "SELECT name, type, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type, name;".to_string(),
    };
    let out = run_sqlite(&sqlite, &abs, &["-readonly", "-json"], &sql)?;
    let parsed = if out.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&out).map_err(|e| ToolError::parse(e.to_string()))? };
    Ok(obj(vec![("backend", Value::from("sqlite3")), ("schema", parsed)]))
}

fn t_db_query(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let sql = req_str(args, "query")?;
    let allow_write = opt_bool(args, "allow_write", false);
    if !allow_write && !looks_read_only_sql(sql) {
        return Err(ToolError::permission_denied("write SQL blocked (read-only by default)")
            .with_hint("pass allow_write=true if you intend to modify the database"));
    }
    let abs = if allow_write { ctx.resolve_write(path)? } else { ctx.resolve_read(path)? };
    let sqlite = require_sqlite3(ctx, "db.query")?;
    let format = opt_str(args, "format").unwrap_or("json").to_ascii_lowercase();
    let mode = match format.as_str() {
        "json" => "-json",
        "csv" => "-csv",
        "tabs" | "tsv" => "-tabs",
        other => return Err(ToolError::invalid_param("format", format!("unsupported format '{}'", other)).with_hint("json, csv, or tsv")),
    };
    let mut cli_args = vec![mode];
    if !allow_write {
        cli_args.insert(0, "-readonly");
    }
    if format == "csv" || format == "tsv" || format == "tabs" {
        cli_args.push("-header");
    }
    let out = run_sqlite(&sqlite, &abs, &cli_args, sql)?;
    if format == "json" {
        let parsed = if out.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&out).map_err(|e| ToolError::parse(e.to_string()))? };
        let count = parsed.as_arr().map(|a| a.len()).unwrap_or(0);
        return Ok(obj(vec![("row_count", Value::from(count)), ("rows", parsed)]));
    }
    finish_text(ctx, args, &out, vec![("format", Value::from(format))])
}

fn t_db_info(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let abs = ctx.resolve_read(path)?;
    if let Ok(bytes) = ctx.read_bytes(&abs) {
        if let Ok(val) = hocos_codecs::sqlite::info_value(&bytes, &abs.display().to_string()) {
            return Ok(val);
        }
    }
    let size = std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
    let sqlite = require_sqlite3(ctx, "db.info")?;
    let page_count = run_sqlite(&sqlite, &abs, &["-readonly"], "PRAGMA page_count;")?.trim().parse::<u64>().unwrap_or(0);
    let page_size = run_sqlite(&sqlite, &abs, &["-readonly"], "PRAGMA page_size;")?.trim().parse::<u64>().unwrap_or(0);
    let tables_raw = run_sqlite(&sqlite, &abs, &["-readonly", "-json"], "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name;")?;
    let tables = if tables_raw.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&tables_raw).unwrap_or(Value::Arr(Vec::new())) };
    Ok(obj(vec![
        ("path", Value::from(abs.display().to_string())),
        ("bytes", Value::from(size)),
        ("page_count", Value::from(page_count)),
        ("page_size", Value::from(page_size)),
        ("backend", Value::from("sqlite3")),
        ("tables", tables),
    ]))
}

fn t_db_export(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let table = req_str(args, "table")?;
    if !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(ToolError::invalid_param("table", "table name may only contain letters, digits and '_'"));
    }
    let abs = ctx.resolve_read(path)?;
    let format = opt_str(args, "format").unwrap_or("csv").to_ascii_lowercase();
    if format != "csv" && format != "json" {
        return Err(ToolError::invalid_param("format", format!("unsupported format '{}'", format)).with_hint("csv or json"));
    }
    if let Ok(bytes) = ctx.read_bytes(&abs) {
        if let Ok((cols, rows)) = hocos_codecs::sqlite::scan_table(&bytes, table, 100_000) {
            let out = if format == "json" {
                Value::Arr(rows).to_json_pretty()
            } else {
                let mut csv_rows = Vec::with_capacity(rows.len() + 1);
                if !cols.is_empty() {
                    csv_rows.push(cols.clone());
                }
                for r in &rows {
                    let line: Vec<String> = cols.iter().map(|c| match r.get(c) {
                        Some(Value::Str(s)) => s.clone(),
                        Some(Value::Null) | None => String::new(),
                        Some(other) => other.to_json(),
                    }).collect();
                    csv_rows.push(line);
                }
                hocos_codecs::csv_ini::write_rows(&csv_rows, b',', false)
            };
            return finish_text(ctx, args, &out, vec![("table", Value::from(table)), ("format", Value::from(format)), ("backend", Value::from("native"))]);
        }
    }
    let sqlite = require_sqlite3(ctx, "db.export")?;
    let mode = if format == "csv" { "-csv" } else { "-json" };
    let mut cli_args = vec!["-readonly", mode];
    if format == "csv" {
        cli_args.push("-header");
    }
    let out = run_sqlite(&sqlite, &abs, &cli_args, &format!("SELECT * FROM \"{}\";", table))?;
    finish_text(ctx, args, &out, vec![("table", Value::from(table)), ("format", Value::from(format)), ("backend", Value::from("sqlite3"))])
}

fn t_db_import_csv(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let db_path = req_str(args, "path")?;
    let csv_path = req_str(args, "csv_path")?;
    let table = req_str(args, "table")?;
    if !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(ToolError::invalid_param("table", "table name may only contain letters, digits and '_'"));
    }
    let abs_db = ctx.resolve_write(db_path)?;
    let abs_csv = ctx.resolve_read(csv_path)?;
    let sqlite = require_sqlite3(ctx, "db.import_csv")?;
    let csv_str = abs_csv.to_string_lossy().replace('\'', "''");
    let script = format!(".mode csv\n.import '{}' {}\n", csv_str, table);
    if abs_db.file_name().and_then(|n| n.to_str()).map(|s| s.starts_with('-')).unwrap_or(false) {
        return Err(ToolError::invalid_param("path", "database filename must not start with '-'"));
    }
    let out = Command::new(&sqlite)
        .arg("--")
        .arg(&abs_db)
        .arg(&script)
        .output()
        .map_err(|e| ToolError::io(format!("failed to run sqlite3: {}", e)))?;
    if !out.status.success() {
        return Err(ToolError::internal(format!("sqlite3 import error: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let count = run_sqlite(&sqlite, &abs_db, &["-readonly"], &format!("SELECT COUNT(*) FROM \"{}\";", table))?
        .trim()
        .parse::<u64>()
        .unwrap_or(0);
    Ok(obj(vec![
        ("path", Value::from(abs_db.display().to_string())),
        ("table", Value::from(table)),
        ("row_count", Value::from(count)),
    ]))
}

fn t_db_backup(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let src = req_str(args, "path")?;
    let dst = req_str(args, "output_path")?;
    let abs_src = ctx.resolve_read(src)?;
    let abs_dst = ctx.resolve_write(dst)?;
    let sqlite = require_sqlite3(ctx, "db.backup")?;
    let dst_str = abs_dst.to_string_lossy().replace('\'', "''");
    run_sqlite(&sqlite, &abs_src, &["-readonly"], &format!(".backup '{}'", dst_str))?;
    let bytes = std::fs::metadata(&abs_dst).map(|m| m.len()).unwrap_or(0);
    Ok(obj(vec![
        ("output_path", Value::from(abs_dst.display().to_string())),
        ("bytes", Value::from(bytes)),
    ]))
}

fn t_db_diff(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = ctx.resolve_read(req_str(args, "a_path")?)?;
    let b = ctx.resolve_read(req_str(args, "b_path")?)?;
    let sqlite = require_sqlite3(ctx, "db.diff")?;
    let sql = "SELECT name, type, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY type, name;";
    let sa = run_sqlite(&sqlite, &a, &["-readonly", "-json"], sql)?;
    let sb = run_sqlite(&sqlite, &b, &["-readonly", "-json"], sql)?;
    let va = if sa.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&sa).map_err(|e| ToolError::parse(e.to_string()))? };
    let vb = if sb.trim().is_empty() { Value::Arr(Vec::new()) } else { hocos_core::json::parse(&sb).map_err(|e| ToolError::parse(e.to_string()))? };
    let same = va.to_json() == vb.to_json();
    let td = hocos_codecs::diff::diff_text(&va.to_json_pretty(), &vb.to_json_pretty(), 3);
    let patch = hocos_codecs::diff::format_unified(&td.ops, 3, "a.db", "b.db");
    Ok(obj(vec![("identical_schema", Value::Bool(same)), ("diff", Value::from(patch))]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("db.info", "db", "Inspect SQLite database size, pages and table names (native reader, sqlite3 fallback)")
            .param(Param::string("path", "SQLite database file path"))
            .permission(Permission::Read)
            .keywords(&["sqlite", "database", "db", "info", "inspect"])
            .returns("{path, bytes, page_count, page_size, backend, tables}")
            .handler(t_db_info),
        Tool::new("db.tables", "db", "List tables and views in a SQLite database (native reader, sqlite3 fallback)")
            .param(Param::string("path", "SQLite database file path"))
            .permission(Permission::Read)
            .keywords(&["sqlite", "tables", "list tables", "database"])
            .returns("{count, backend, tables}")
            .handler(t_db_tables),
        Tool::new("db.schema", "db", "Extract SQLite schema DDL (native reader, sqlite3 fallback)")
            .param(Param::string("path", "SQLite database file path"))
            .param(Param::string("table", "optional single table name").optional())
            .permission(Permission::Read)
            .keywords(&["sqlite", "schema", "ddl", "database"])
            .returns("{backend, schema}")
            .handler(t_db_schema),
        Tool::new("db.query", "db", "Query a SQLite database (read-only by default, via sqlite3)")
            .param(Param::string("path", "SQLite database file path"))
            .param(Param::string("query", "SQL query"))
            .param(Param::string("format", "json, csv, or tsv").values(&["json", "csv", "tsv", "tabs"]).default("json"))
            .param(Param::boolean("allow_write", "allow mutating SQL statements").default(false))
            .param(Param::string("output_path", "write csv/tsv output to file").optional())
            .permission(Permission::Read)
            .permission(Permission::Execute)
            .keywords(&["sqlite", "sql", "query", "database", "export"])
            .returns("{row_count, rows} or {text|output_path, format}")
            .handler(t_db_query),
        Tool::new("db.export", "db", "Export a SQLite table to CSV or JSON (native reader, sqlite3 fallback)")
            .param(Param::string("path", "SQLite database file path"))
            .param(Param::string("table", "table name"))
            .param(Param::string("format", "csv or json").values(&["csv", "json"]).default("csv"))
            .param(Param::string("output_path", "destination file").optional())
            .permission(Permission::Read)
            .keywords(&["sqlite", "export", "csv", "json", "dump"])
            .returns("{text|output_path, table, format, backend}")
            .handler(t_db_export),
        Tool::new("db.import_csv", "db", "Import a CSV file into a SQLite table (via sqlite3)")
            .param(Param::string("path", "SQLite database file path"))
            .param(Param::string("csv_path", "source CSV file path"))
            .param(Param::string("table", "destination table name"))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .permission(Permission::Execute)
            .keywords(&["sqlite", "import", "csv"])
            .returns("{path, table, row_count}")
            .handler(t_db_import_csv),
        Tool::new("db.backup", "db", "Create a consistent SQLite database backup (via sqlite3)")
            .param(Param::string("path", "source SQLite file"))
            .param(Param::string("output_path", "backup destination path"))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .permission(Permission::Execute)
            .keywords(&["sqlite", "backup", "snapshot"])
            .returns("{output_path, bytes}")
            .handler(t_db_backup),
        Tool::new("db.diff", "db", "Compare schemas of two SQLite databases (via sqlite3)")
            .param(Param::string("a_path", "first SQLite database"))
            .param(Param::string("b_path", "second SQLite database"))
            .permission(Permission::Read)
            .permission(Permission::Execute)
            .keywords(&["sqlite", "diff", "compare", "schema"])
            .returns("{identical_schema, diff}")
            .handler(t_db_diff),
    ]
}
