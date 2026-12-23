//! Tool registry: registration, lookup, discovery, search, schema export.

use crate::router;
use crate::tool::{Param, Tool};
use crate::util::closest;
use std::collections::HashMap;

pub struct Registry {
    tools: Vec<Tool>,
    index: HashMap<&'static str, usize>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry").field("count", &self.tools.len()).finish()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    /// A registry pre-populated with the engine's virtual tools.
    pub fn new() -> Self {
        let mut r = Registry { tools: Vec::new(), index: HashMap::new() };
        for t in virtual_tools() {
            r.push(t);
        }
        r
    }

    /// Empty registry without virtual tools (for tests of real tools only).
    pub fn empty() -> Self {
        Registry { tools: Vec::new(), index: HashMap::new() }
    }

    fn push(&mut self, tool: Tool) {
        debug_assert!(!self.index.contains_key(tool.name), "duplicate tool {}", tool.name);
        if self.index.contains_key(tool.name) {
            panic!("duplicate tool name registered: {}", tool.name);
        }
        self.index.insert(tool.name, self.tools.len());
        self.tools.push(tool);
    }

    /// Register a real tool. Panics on duplicate names or missing handler.
    pub fn register(&mut self, tool: Tool) {
        if !tool.virtual_tool && tool.handler.is_none() {
            panic!("tool '{}' has no handler", tool.name);
        }
        self.push(tool);
    }

    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.index.get(name).map(|&i| &self.tools[i])
    }

    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Categories with tool counts, sorted by name.
    pub fn categories(&self) -> Vec<(String, usize)> {
        let mut map: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for t in &self.tools {
            *map.entry(t.category).or_insert(0) += 1;
        }
        map.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    /// Ranked search; returns (score, tool) pairs sorted best-first.
    pub fn search(&self, query: &str, category: Option<&str>) -> Vec<(f64, &Tool)> {
        let mut hits: Vec<(f64, &Tool)> = router::rank_tools(&self.tools, query)
            .into_iter()
            .filter(|h| category.map(|c| h.tool.category == c).unwrap_or(true))
            .map(|h| (h.score, h.tool))
            .collect();
        hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.name.cmp(b.1.name)));
        hits
    }

    /// Closest tool-name suggestion for a not-found error.
    pub fn suggest(&self, name: &str) -> Option<String> {
        if let Some(s) = router::suggest_tool(&self.tools, name) {
            return Some(s);
        }
        // Also allow fuzzy match on the operation part (after the dot).
        let op = name.rsplit('.').next().unwrap_or(name);
        let names: Vec<&str> = self.tools.iter().map(|t| t.name).collect();
        if let Some(c) = closest(op, names.iter().copied()) {
            return Some(c);
        }
        router::rank_tools(&self.tools, op).into_iter().next().map(|h| h.tool.name.to_string())
    }

    pub fn to_schemas(&self) -> crate::json::Value {
        crate::json::Value::Arr(self.tools.iter().map(|t| t.info_value()).collect())
    }
}

/// Virtual tools handled directly by the engine (discovery, routing, planning,
/// chaining and batch execution). They appear in listings like real tools.
pub fn virtual_tools() -> Vec<Tool> {
    vec![
        Tool::virtual_tool("tool.list", "core", "List available tools, optionally filtered by category or search text")
            .description("Capability discovery. Returns tool names, categories, summaries and permissions. Set full=true for parameter schemas.")
            .param(Param::string("category", "only tools in this category").optional())
            .param(Param::string("search", "only tools matching this text").optional())
            .param(Param::boolean("full", "include full schemas instead of summaries").default(false))
            .keywords(&["list", "tools", "capabilities", "discover", "help"])
            .returns("{count, tools:[...]}"),
        Tool::virtual_tool("tool.search", "core", "Search tools by describing what you want to do")
            .description("Ranked capability discovery. Returns the best matching tools with scores.")
            .param(Param::string("query", "natural language description of the task"))
            .param(Param::integer("limit", "maximum results").default(10).min(1.0).max(100.0))
            .param(Param::string("category", "only search within this category").optional())
            .keywords(&["search", "find tool", "which tool", "capability"])
            .returns("{query, count, results:[{name, category, summary, score, permissions}]}"),
        Tool::virtual_tool("tool.info", "core", "Show the full schema, parameters and examples for one tool")
            .description("Returns everything needed to call a tool: parameter names, types, defaults, allowed values, permissions and examples.")
            .param(Param::string("tool", "tool name, e.g. formats.convert"))
            .keywords(&["info", "schema", "describe", "parameters", "signature"])
            .returns("tool descriptor with input_schema"),
        Tool::virtual_tool("route", "ai", "Pick the tool that best matches a natural-language task")
            .description("Automatic tool selection. Returns the best tool, a confidence score, suggested arguments (e.g. detected formats) and alternatives. It does not execute anything.")
            .param(Param::string("task", "natural language description of the task"))
            .param(Param::integer("limit", "number of alternatives").default(5).min(1.0).max(25.0))
            .keywords(&["route", "select tool", "choose tool", "automatic", "which tool"])
            .returns("{task, tool, confidence, suggested_args, alternatives}"),
        Tool::virtual_tool("plan", "ai", "Preview and validate a multi-step workflow before running it")
            .description("Execution planning: validates each step, lists required permissions, flags destructive or network operations and warnings. Nothing is executed.")
            .param(Param::array("steps", "array of {tool, args} steps"))
            .param(Param::string("mode", "chain or batch").values(&["chain", "batch"]).default("chain"))
            .keywords(&["plan", "preview", "workflow", "dry run"])
            .returns("{valid, steps:[...], warnings, risk}"),
        Tool::virtual_tool("chain", "ai", "Run several tools in sequence, feeding results into later steps")
            .description("Multi-tool workflow. Later steps reference earlier results with $prev, $prev.path, $step.N.path or {{prev.path}} templates in string arguments. Stops at the first failure unless stop_on_error=false.")
            .param(Param::array("steps", "array of {tool, args} steps, executed in order"))
            .param(Param::boolean("stop_on_error", "stop at the first failing step").default(true))
            .keywords(&["chain", "workflow", "pipeline", "sequence", "compose", "multi-tool"])
            .returns("{ok, completed, total, results:[{index, tool, ok, result|error}], last}"),
        Tool::virtual_tool("batch", "ai", "Run many independent tool calls together (optionally in parallel)")
            .description("Batch execution. Each operation is {tool, args}. With parallel=true operations run on worker threads (bounded by max_concurrency). Results keep the input order.")
            .param(Param::array("operations", "array of {tool, args} operations").optional())
            .param(Param::array("ops", "alias for operations").optional())
            .param(Param::boolean("parallel", "run operations concurrently").default(false))
            .param(Param::boolean("stop_on_error", "stop scheduling new operations after a failure").default(false))
            .param(Param::integer("max_concurrency", "worker threads when parallel").default(8).min(1.0).max(32.0))
            .keywords(&["batch", "bulk", "parallel", "many", "operations"])
            .returns("{ok, count, succeeded, failed, results:[{index, tool, ok, result|error}]}"),
    ]
}
