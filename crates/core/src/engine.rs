//! Execution engine: validation, permission enforcement, metrics, audit log,
//! virtual tools (discovery, routing, planning, chaining, batch, parallel).

use crate::error::{ErrorCode, ToolError};
use crate::json::{obj, Value};
use crate::registry::{virtual_tools, Registry};
use crate::router;
use crate::security::{CancelToken, Ctx, Policy};
use crate::tool::{Permission, Tool};
use crate::util::*;
use crate::validate::validate_args;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

const MAX_NESTING_DEPTH: usize = 4;

#[derive(Default, Clone)]
struct ToolStat {
    calls: u64,
    errors: u64,
    total_us: u64,
    max_us: u64,
}

#[derive(Default)]
struct MetricsStore {
    total_calls: u64,
    total_errors: u64,
    per_tool: BTreeMap<String, ToolStat>,
}

/// Options for a top-level call (client name, projection, output size cap).
#[derive(Clone, Debug)]
pub struct CallOptions {
    pub client: &'static str,
    pub pick: Option<String>,
    pub max_output_bytes: Option<u64>,
}

impl Default for CallOptions {
    fn default() -> Self {
        CallOptions { client: "api", pick: None, max_output_bytes: None }
    }
}

impl CallOptions {
    pub fn client(client: &'static str) -> Self {
        CallOptions { client, ..Default::default() }
    }
}

pub struct Engine {
    registry: Registry,
    policy: Policy,
    temp_dir: PathBuf,
    audit: Option<Mutex<File>>,
    metrics: Mutex<MetricsStore>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("tools", &self.registry.len())
            .field("temp_dir", &self.temp_dir)
            .finish()
    }
}

impl Engine {
    pub fn new(mut registry: Registry, policy: Policy) -> Result<Engine, ToolError> {
        for t in virtual_tools() {
            if !registry.contains(t.name) {
                registry.register(t);
            }
        }
        let audit = match &policy.audit_log {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent).map_err(|e| ToolError::io(format!("cannot create audit log directory: {}", e)))?;
                    }
                }
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| ToolError::io(format!("cannot open audit log '{}': {}", path.display(), e)))?;
                Some(Mutex::new(f))
            }
            None => None,
        };
        let temp_dir = std::env::temp_dir().join(format!("cli-tmp-{}-{}", std::process::id(), now_ms()));
        Ok(Engine { registry, policy, temp_dir, audit, metrics: Mutex::new(MetricsStore::default()) })
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn temp_dir(&self) -> &std::path::Path {
        &self.temp_dir
    }

    /// Execute one call and return the standard envelope:
    /// `{ok:true, result, meta}` or `{ok:false, error, meta}`.
    pub fn execute(&self, name: &str, args: &Value, cancel: &CancelToken, opts: &CallOptions) -> Value {
        let started = Instant::now();
        let mut result = self.invoke(name, args, cancel, opts.client);
        if let (Ok(v), Some(pick)) = (&result, &opts.pick) {
            if !pick.is_empty() {
                result = Ok(pick_paths(v, pick));
            }
        }
        let elapsed_us = started.elapsed().as_micros() as u64;
        match result {
            Ok(v) => {
                let mut v = v;
                let limit = opts.max_output_bytes.unwrap_or(self.policy.max_output_bytes);
                let bytes = v.approx_size();
                let mut truncated = false;
                if limit > 0 && bytes as u64 > limit {
                    let serialized = v.to_json();
                    let cap = (limit as usize).clamp(120, 4096);
                    let mut end = cap.min(serialized.len());
                    while end > 0 && !serialized.is_char_boundary(end) {
                        end -= 1;
                    }
                    let preview = format!("{}…", &serialized[..end]);
                    v = obj(vec![
                        ("truncated", Value::Bool(true)),
                        ("approx_bytes", Value::from(bytes)),
                        ("limit_bytes", Value::from(limit)),
                        ("preview", Value::from(preview)),
                        ("hint", Value::from("raise --max-output or project the result with --pick to see more")),
                    ]);
                    truncated = true;
                }
                obj(vec![
                    ("ok", Value::Bool(true)),
                    ("result", v),
                    (
                        "meta",
                        obj(vec![
                            ("tool", Value::from(name)),
                            ("elapsed_us", Value::from(elapsed_us)),
                            ("bytes", Value::from(bytes)),
                            ("truncated", Value::Bool(truncated)),
                        ]),
                    ),
                ])
            }
            Err(e) => obj(vec![
                ("ok", Value::Bool(false)),
                ("error", e.to_value()),
                (
                    "meta",
                    obj(vec![
                        ("tool", Value::from(name)),
                        ("elapsed_us", Value::from(elapsed_us)),
                    ]),
                ),
            ]),
        }
    }

    /// Execute a tool and return its raw result (used by tests and nested calls).
    pub fn invoke(&self, name: &str, args: &Value, cancel: &CancelToken, client: &str) -> Result<Value, ToolError> {
        self.invoke_depth(name, args, cancel, client, 0)
    }

    fn invoke_depth(
        &self,
        name: &str,
        args: &Value,
        cancel: &CancelToken,
        client: &str,
        depth: usize,
    ) -> Result<Value, ToolError> {
        let started = Instant::now();
        let res = if is_virtual(name) {
            let tool = self
                .registry
                .get(name)
                .ok_or_else(|| ToolError::not_found(format!("unknown tool '{}'", name)))?;
            if self.policy.max_input_bytes > 0 {
            let inline_bytes = args.approx_size() as u64;
            if inline_bytes > self.policy.max_input_bytes {
                return Err(ToolError::limit(format!(
                    "inline arguments of ~{} bytes exceed --max-input ({} bytes)",
                    inline_bytes, self.policy.max_input_bytes
                ))
                .with_hint("raise --max-input or pass a smaller payload"));
            }
        }
        let normalized = validate_args(tool, args)?;
            cancel.check()?;
            self.call_virtual(name, &normalized, cancel, client, depth)
        } else {
            self.call_tool(name, args, cancel, client)
        };
        let us = started.elapsed().as_micros() as u64;
        self.record(name, &res, us, args, client);
        res
    }

    fn call_tool(&self, name: &str, args: &Value, cancel: &CancelToken, client: &str) -> Result<Value, ToolError> {
        let tool = match self.registry.get(name) {
            Some(t) => t,
            None => {
                let hint = match self.registry.suggest(name) {
                    Some(s) => format!("did you mean '{}'? use tool.search or tool.list to find tools", s),
                    None => "use tool.search or tool.list to find available tools".to_string(),
                };
                return Err(ToolError::not_found(format!("unknown tool '{}'", name)).with_hint(hint));
            }
        };
        if self.policy.max_input_bytes > 0 {
            let inline_bytes = args.approx_size() as u64;
            if inline_bytes > self.policy.max_input_bytes {
                return Err(ToolError::limit(format!(
                    "inline arguments of ~{} bytes exceed --max-input ({} bytes)",
                    inline_bytes, self.policy.max_input_bytes
                ))
                .with_hint("raise --max-input or pass a smaller payload"));
            }
        }
        let normalized = validate_args(tool, args)?;
        self.check_permissions(tool, &normalized)?;
        let handler = tool.handler.ok_or_else(|| ToolError::internal(format!("tool '{}' has no handler", name)))?;
        let mut ctx = Ctx::new(&self.policy, cancel.clone(), self.policy.timeout_ms, &self.temp_dir, client);
        let out = handler(&mut ctx, &normalized)?;
        ctx.check_deadline()?;
        Ok(out)
    }

    fn check_permissions(&self, tool: &Tool, args: &Value) -> Result<(), ToolError> {
        let dry_run = args.get_bool("dry_run").unwrap_or(false);
        if self.policy.read_only && tool.permissions.has_write() {
            return Err(ToolError::permission_denied(format!(
                "tool '{}' modifies the filesystem, but the policy is read-only",
                tool.name
            ))
            .with_hint("remove --read-only to allow write operations"));
        }
        if tool.permissions.has_destructive() && !self.policy.assume_yes && !dry_run {
            return Err(ToolError::permission_denied(format!(
                "tool '{}' is destructive and requires confirmation",
                tool.name
            ))
            .with_hint("pass --yes to confirm, or set dry_run=true to preview"));
        }
        if tool.permissions.has(Permission::Network) && !self.policy.allow_network {
            return Err(ToolError::permission_denied(format!(
                "tool '{}' needs network access, which is disabled",
                tool.name
            ))
            .with_hint("pass --allow-network (and --allow-host <domain> / --allow-private-net as needed)"));
        }
        if tool.permissions.has(Permission::Execute) && !self.policy.allow_exec {
            return Err(ToolError::permission_denied(format!(
                "tool '{}' needs an external backend, which is disabled",
                tool.name
            ))
            .with_hint("pass --allow-exec to permit invoking external binaries like ffmpeg, sqlite3, 7z or curl"));
        }
        Ok(())
    }

    fn record(&self, name: &str, res: &Result<Value, ToolError>, us: u64, args: &Value, client: &str) {
        if let Ok(mut m) = self.metrics.lock() {
            m.total_calls += 1;
            if res.is_err() {
                m.total_errors += 1;
            }
            let st = m.per_tool.entry(name.to_string()).or_default();
            st.calls += 1;
            if res.is_err() {
                st.errors += 1;
            }
            st.total_us += us;
            if us > st.max_us {
                st.max_us = us;
            }
        }
        if let Some(audit) = &self.audit {
            if let Ok(mut f) = audit.lock() {
                let entry = obj(vec![
                    ("ts", Value::from(now_ms())),
                    ("tool", Value::from(name)),
                    ("ok", Value::Bool(res.is_ok())),
                    ("code", res.as_ref().err().map(|e| Value::from(e.code.as_str())).unwrap_or(Value::Null)),
                    ("elapsed_us", Value::from(us)),
                    ("client", Value::from(client)),
                    ("args", redact_args(name, args)),
                ]);
                let _ = writeln!(f, "{}", entry.to_json());
                let _ = f.flush();
            }
        }
    }

    /// Snapshot of execution counters (used by `serve` GET /metrics).
    pub fn metrics_snapshot(&self) -> Value {
        let m = match self.metrics.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut tools = Vec::new();
        let mut total_us: u64 = 0;
        for (name, st) in &m.per_tool {
            total_us += st.total_us;
            tools.push((
                name.clone(),
                obj(vec![
                    ("calls", Value::from(st.calls)),
                    ("errors", Value::from(st.errors)),
                    ("total_us", Value::from(st.total_us)),
                    ("avg_us", Value::from(if st.calls > 0 { st.total_us / st.calls } else { 0 })),
                    ("max_us", Value::from(st.max_us)),
                ]),
            ));
        }
        obj(vec![
            ("total_calls", Value::from(m.total_calls)),
            ("total_errors", Value::from(m.total_errors)),
            ("total_us", Value::from(total_us)),
            ("tools", Value::obj_owned(tools)),
        ])
    }

    // -----------------------------------------------------------------------
    // Virtual tools
    // -----------------------------------------------------------------------

    fn call_virtual(
        &self,
        name: &str,
        args: &Value,
        cancel: &CancelToken,
        client: &str,
        depth: usize,
    ) -> Result<Value, ToolError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(ToolError::limit(format!(
                "tool nesting is too deep (max {})",
                MAX_NESTING_DEPTH
            )));
        }
        match name {
            "tool.list" => Ok(self.v_tool_list(args)),
            "tool.search" => Ok(self.v_tool_search(args)),
            "tool.info" => self.v_tool_info(args),
            "route" => Ok(self.v_route(args)),
            "plan" => Ok(self.v_plan(args)),
            "chain" => self.v_chain(args, cancel, client, depth),
            "batch" => self.v_batch(args, cancel, client, depth),
            other => Err(ToolError::internal(format!("unknown virtual tool '{}'", other))),
        }
    }

    fn v_tool_list(&self, args: &Value) -> Value {
        let category = opt_str(args, "category");
        let search = opt_str(args, "search");
        let full = opt_bool(args, "full", false);
        let render = |t: &Tool| if full { t.info_value() } else { t.summary_value() };
        let tools: Vec<Value> = if let Some(q) = search {
            self.registry
                .search(q, category)
                .into_iter()
                .map(|(_, t)| render(t))
                .collect()
        } else {
            self.registry
                .tools()
                .iter()
                .filter(|t| category.map(|c| t.category.eq_ignore_ascii_case(c)).unwrap_or(true))
                .map(render)
                .collect()
        };
        let cats: Vec<Value> = self
            .registry
            .categories()
            .into_iter()
            .map(|(c, n)| obj(vec![("name", Value::from(c)), ("count", Value::from(n))]))
            .collect();
        let mut pairs: Vec<(&str, Value)> = vec![
            ("count", Value::from(tools.len())),
            ("tools", Value::Arr(tools)),
            ("categories", Value::Arr(cats)),
        ];
        if search.is_some() && pairs[0].1.as_u64() == Some(0) {
            pairs.push(("hint", Value::from("no tool matched; call tool.list without search to browse all tools")));
        }
        obj(pairs)
    }

    fn v_tool_search(&self, args: &Value) -> Value {
        let query = opt_str(args, "query").unwrap_or("");
        let limit = opt_usize(args, "limit", 10);
        let category = opt_str(args, "category");
        let hits: Vec<Value> = self
            .registry
            .search(query, category)
            .into_iter()
            .take(limit)
            .map(|(score, t)| {
                obj(vec![
                    ("name", Value::from(t.name)),
                    ("category", Value::from(t.category)),
                    ("summary", Value::from(t.summary)),
                    ("score", Value::from(router::round3(score))),
                    ("permissions", t.permissions.to_value()),
                ])
            })
            .collect();
        obj(vec![
            ("query", Value::from(query)),
            ("count", Value::from(hits.len())),
            ("results", Value::Arr(hits)),
        ])
    }

    fn v_tool_info(&self, args: &Value) -> Result<Value, ToolError> {
        let name = opt_str(args, "tool").unwrap_or("");
        match self.registry.get(name) {
            Some(t) => Ok(t.info_value()),
            None => Err(self.unknown_tool_error(name)),
        }
    }

    fn unknown_tool_error(&self, name: &str) -> ToolError {
        let hint = match self.registry.suggest(name) {
            Some(s) => format!("did you mean '{}'? use tool.search to explore", s),
            None => "use tool.search or tool.list to browse tools".to_string(),
        };
        ToolError::not_found(format!("unknown tool '{}'", name)).with_hint(hint)
    }

    fn v_route(&self, args: &Value) -> Value {
        let task = opt_str(args, "task").unwrap_or("");
        let limit = opt_usize(args, "limit", 5);
        let real: Vec<Tool> = self.registry.tools().iter().filter(|t| !t.virtual_tool).cloned().collect();
        router::route(&real, task, limit)
    }

    fn v_plan(&self, args: &Value) -> Value {
        let mode = opt_str(args, "mode").unwrap_or("chain");
        let key = if mode == "batch" { "operations" } else { "steps" };
        let steps = args
            .get_arr("steps")
            .or_else(|| args.get_arr("operations"))
            .or_else(|| args.get_arr("ops"))
            .cloned()
            .unwrap_or_default();
        let mut step_plans: Vec<Value> = Vec::new();
        let mut warnings: Vec<Value> = Vec::new();
        let mut all_valid = true;
        let mut any_destructive = false;
        let mut any_write = false;
        let mut any_network = false;
        let mut any_exec = false;
        let _ = key;
        if steps.len() > self.policy.max_steps {
            all_valid = false;
            warnings.push(Value::from(format!(
                "workflow has {} steps, above the limit of {}",
                steps.len(),
                self.policy.max_steps
            )));
        }
        for (i, step) in steps.iter().enumerate() {
            let (tool_name, step_args) = match parse_step(step, i) {
                Ok(v) => v,
                Err(e) => {
                    all_valid = false;
                    step_plans.push(obj(vec![
                        ("index", Value::from(i)),
                        ("valid", Value::Bool(false)),
                        ("error", e.to_value()),
                    ]));
                    continue;
                }
            };
            match self.registry.get(&tool_name) {
                None => {
                    all_valid = false;
                    let err = self.unknown_tool_error(&tool_name);
                    step_plans.push(obj(vec![
                        ("index", Value::from(i)),
                        ("tool", Value::from(tool_name)),
                        ("valid", Value::Bool(false)),
                        ("error", err.to_value()),
                    ]));
                }
                Some(tool) => {
                    let validation = validate_args(tool, &step_args);
                    let perms = tool.permissions;
                    let destructive = perms.has_destructive();
                    let needs_confirm = destructive && !self.policy.assume_yes && !step_args.get_bool("dry_run").unwrap_or(false);
                    any_destructive |= destructive;
                    any_write |= perms.has_write();
                    any_network |= perms.has(Permission::Network);
                    any_exec |= perms.has(Permission::Execute);
                    let mut pairs: Vec<(&str, Value)> = vec![
                        ("index", Value::from(i)),
                        ("tool", Value::from(tool.name)),
                        ("valid", Value::Bool(validation.is_ok())),
                        ("permissions", perms.to_value()),
                        ("destructive", Value::Bool(destructive)),
                        ("requires_confirmation", Value::Bool(needs_confirm)),
                    ];
                    match &validation {
                        Ok(normalized) => pairs.push(("args", normalized.clone())),
                        Err(e) => {
                            all_valid = false;
                            pairs.push(("error", e.to_value()));
                        }
                    }
                    if tool.permissions.has_write() && self.policy.read_only {
                        warnings.push(Value::from(format!("step {}: '{}' writes but the policy is read-only", i, tool.name)));
                    }
                    if destructive && !self.policy.assume_yes {
                        warnings.push(Value::from(format!(
                            "step {}: '{}' is destructive and will require confirmation (--yes)",
                            i, tool.name
                        )));
                    }
                    if perms.has(Permission::Network) && !self.policy.allow_network {
                        warnings.push(Value::from(format!("step {}: '{}' needs network access (--allow-network)", i, tool.name)));
                    }
                    if perms.has(Permission::Execute) && !self.policy.allow_exec {
                        warnings.push(Value::from(format!("step {}: '{}' needs an external backend (--allow-exec)", i, tool.name)));
                    }
                    step_plans.push(obj(pairs));
                }
            }
        }
        let risk = if any_destructive {
            "destructive"
        } else if any_write {
            "write"
        } else if any_network {
            "network"
        } else if any_exec {
            "execute"
        } else {
            "read_only"
        };
        obj(vec![
            ("valid", Value::Bool(all_valid)),
            ("mode", Value::from(mode)),
            ("step_count", Value::from(steps.len())),
            ("risk", Value::from(risk)),
            ("steps", Value::Arr(step_plans)),
            ("warnings", Value::Arr(warnings)),
        ])
    }

    fn v_chain(&self, args: &Value, cancel: &CancelToken, client: &str, depth: usize) -> Result<Value, ToolError> {
        let steps = args.get_arr("steps").cloned().unwrap_or_default();
        if steps.len() > self.policy.max_steps {
            return Err(ToolError::limit(format!(
                "chain has {} steps, above the limit of {}",
                steps.len(),
                self.policy.max_steps
            ))
            .with_hint("raise --max-steps or split the workflow"));
        }
        let stop_on_error = opt_bool(args, "stop_on_error", true);
        let mut results: Vec<Value> = Vec::new();
        let mut raw_results: Vec<Value> = Vec::new();
        let mut prev: Option<Value> = None;
        let mut all_ok = true;
        for (i, step) in steps.iter().enumerate() {
            cancel.check()?;
            let parsed = parse_step(step, i)?;
            let (tool_name, step_args) = parsed;
            let resolved = resolve_refs(&step_args, prev.as_ref(), &raw_results);
            let started = Instant::now();
            let outcome = self.invoke_depth(&tool_name, &resolved, cancel, client, depth + 1);
            let us = started.elapsed().as_micros() as u64;
            match outcome {
                Ok(v) => {
                    raw_results.push(v.clone());
                    prev = Some(v.clone());
                    results.push(obj(vec![
                        ("index", Value::from(i)),
                        ("tool", Value::from(tool_name)),
                        ("ok", Value::Bool(true)),
                        ("result", v),
                        ("elapsed_us", Value::from(us)),
                    ]));
                }
                Err(e) => {
                    all_ok = false;
                    raw_results.push(Value::Null);
                    results.push(obj(vec![
                        ("index", Value::from(i)),
                        ("tool", Value::from(tool_name)),
                        ("ok", Value::Bool(false)),
                        ("error", e.to_value()),
                        ("elapsed_us", Value::from(us)),
                    ]));
                    if stop_on_error {
                        break;
                    }
                    prev = None;
                }
            }
        }
        let completed = results.len();
        Ok(obj(vec![
            ("ok", Value::Bool(all_ok)),
            ("completed", Value::from(completed)),
            ("total", Value::from(steps.len())),
            ("results", Value::Arr(results)),
            ("last", prev.unwrap_or(Value::Null)),
        ]))
    }

    fn v_batch(&self, args: &Value, cancel: &CancelToken, client: &str, depth: usize) -> Result<Value, ToolError> {
        let operations = args
            .get_arr("operations")
            .or_else(|| args.get_arr("ops"))
            .cloned()
            .unwrap_or_default();
        if operations.len() > self.policy.max_steps {
            return Err(ToolError::limit(format!(
                "batch has {} operations, above the limit of {}",
                operations.len(),
                self.policy.max_steps
            ))
            .with_hint("raise --max-steps or split the batch"));
        }
        let parallel = opt_bool(args, "parallel", false);
        let stop_on_error = opt_bool(args, "stop_on_error", false);
        let max_conc = opt_usize(args, "max_concurrency", 8).clamp(1, 32);
        let mut parsed_steps: Vec<(String, Value)> = Vec::with_capacity(operations.len());
        for (i, op) in operations.iter().enumerate() {
            parsed_steps.push(parse_step(op, i)?);
        }
        let mut results: Vec<Value> = Vec::new();
        let mut all_ok = true;
        let mut failed = 0usize;
        if !parallel || parsed_steps.len() <= 1 {
            for (i, (tool_name, op_args)) in parsed_steps.iter().enumerate() {
                cancel.check()?;
                let started = Instant::now();
                let outcome = self.invoke_depth(tool_name, op_args, cancel, client, depth + 1);
                let us = started.elapsed().as_micros() as u64;
                match outcome {
                    Ok(v) => results.push(obj(vec![
                        ("index", Value::from(i)),
                        ("tool", Value::from(tool_name.as_str())),
                        ("ok", Value::Bool(true)),
                        ("result", v),
                        ("elapsed_us", Value::from(us)),
                    ])),
                    Err(e) => {
                        all_ok = false;
                        failed += 1;
                        results.push(obj(vec![
                            ("index", Value::from(i)),
                            ("tool", Value::from(tool_name.as_str())),
                            ("ok", Value::Bool(false)),
                            ("error", e.to_value()),
                            ("elapsed_us", Value::from(us)),
                        ]));
                        if stop_on_error {
                            break;
                        }
                    }
                }
            }
        } else {
            'outer: for chunk in parsed_steps.chunks(max_conc) {
                let base_index = results.len();
                let chunk_results: Vec<(usize, u64, Result<Value, ToolError>)> = std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(chunk.len());
                    for (offset, (tool_name, op_args)) in chunk.iter().enumerate() {
                        let idx = base_index + offset;
                        let cancel = cancel.clone();
                        handles.push(scope.spawn(move || {
                            let started = Instant::now();
                            let outcome = self.invoke_depth(tool_name, op_args, &cancel, client, depth + 1);
                            (idx, started.elapsed().as_micros() as u64, outcome)
                        }));
                    }
                    handles
                        .into_iter()
                        .zip(0..chunk.len())
                        .map(|(h, offset)| {
                            h.join().unwrap_or_else(|_| {
                                (base_index + offset, 0, Err(ToolError::internal("batch worker panicked")))
                            })
                        })
                        .collect()
                });
                for (idx, us, outcome) in chunk_results {
                    let tool_name = parsed_steps[idx].0.as_str();
                    match outcome {
                        Ok(v) => results.push(obj(vec![
                            ("index", Value::from(idx)),
                            ("tool", Value::from(tool_name)),
                            ("ok", Value::Bool(true)),
                            ("result", v),
                            ("elapsed_us", Value::from(us)),
                        ])),
                        Err(e) => {
                            all_ok = false;
                            failed += 1;
                            results.push(obj(vec![
                                ("index", Value::from(idx)),
                                ("tool", Value::from(tool_name)),
                                ("ok", Value::Bool(false)),
                                ("error", e.to_value()),
                                ("elapsed_us", Value::from(us)),
                            ]));
                        }
                    }
                }
                if stop_on_error && failed > 0 {
                    break 'outer;
                }
            }
        }
        let succeeded = results.len() - failed.min(results.len());
        Ok(obj(vec![
            ("ok", Value::Bool(all_ok)),
            ("count", Value::from(results.len())),
            ("succeeded", Value::from(succeeded)),
            ("failed", Value::from(failed)),
            ("results", Value::Arr(results)),
        ]))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

fn is_virtual(name: &str) -> bool {
    matches!(name, "tool.list" | "tool.search" | "tool.info" | "route" | "plan" | "chain" | "batch")
}

fn parse_step(step: &Value, index: usize) -> Result<(String, Value), ToolError> {
    match step {
        Value::Obj(pairs) => {
            let tool = match step.get("tool") {
                Some(Value::Str(s)) if !s.is_empty() => s.clone(),
                Some(Value::Str(_)) => {
                    return Err(ToolError::invalid(format!("step {} has an empty 'tool' name", index)).with_param("steps"))
                }
                Some(other) => {
                    return Err(ToolError::invalid(format!(
                        "step {}: 'tool' must be a string, got {}",
                        index,
                        other.type_name()
                    ))
                    .with_param("steps"))
                }
                None => {
                    return Err(ToolError::invalid(format!("step {} is missing 'tool'", index))
                        .with_param("steps")
                        .with_hint("each step looks like {\"tool\": \"files.read\", \"args\": {\"path\": \"a.txt\"}}"))
                }
            };
            let args = match step.get("args") {
                None | Some(Value::Null) => Value::Obj(Vec::new()),
                Some(v @ Value::Obj(_)) => v.clone(),
                Some(other) => {
                    return Err(ToolError::invalid(format!(
                        "step {}: 'args' must be an object, got {}",
                        index,
                        other.type_name()
                    ))
                    .with_param("steps"))
                }
            };
            let _ = pairs;
            Ok((tool, args))
        }
        other => Err(ToolError::invalid(format!(
            "step {} must be an object, got {}",
            index,
            other.type_name()
        ))
        .with_param("steps")),
    }
}

fn is_secret_key(k: &str) -> bool {
    let l = k.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "api_key", "apikey", "authorization", "cookie", "credential", "private_key"]
        .iter()
        .any(|s| l.contains(s))
}

fn redact_value(v: &Value) -> Value {
    match v {
        Value::Obj(o) => Value::Obj(
            o.iter()
                .map(|(k, val)| {
                    if is_secret_key(k) {
                        (k.clone(), Value::from("***"))
                    } else {
                        (k.clone(), redact_value(val))
                    }
                })
                .collect(),
        ),
        Value::Arr(a) => Value::Arr(a.iter().map(redact_value).collect()),
        Value::Str(s) if s.chars().count() > 300 => {
            let head: String = s.chars().take(300).collect();
            Value::from(format!("{}… ({} chars)", head, s.chars().count()))
        }
        other => other.clone(),
    }
}

fn redact_args(tool: &str, args: &Value) -> Value {
    match tool {
        "chain" | "plan" => obj(vec![(
            "steps",
            Value::from(args.get_arr("steps").or_else(|| args.get_arr("operations")).map(|a| a.len()).unwrap_or(0)),
        )]),
        "batch" => obj(vec![(
            "operations",
            Value::from(args.get_arr("operations").or_else(|| args.get_arr("ops")).map(|a| a.len()).unwrap_or(0)),
        )]),
        _ => redact_value(args),
    }
}

/// Helper to classify an error code for exit codes / HTTP status.
pub fn error_http_status(code: ErrorCode) -> u16 {
    code.http_status()
}
