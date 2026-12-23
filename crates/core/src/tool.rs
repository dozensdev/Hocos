//! Tool description model (params, permissions, handler) and JSON schema export.

use crate::error::ToolError;
use crate::json::{obj, Value};
use crate::security::Ctx;

pub type Handler = fn(&mut Ctx, &Value) -> Result<Value, ToolError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamType {
    String,
    Integer,
    Number,
    Boolean,
    Array,
    Object,
    Any,
}

impl ParamType {
    pub fn name(self) -> &'static str {
        match self {
            ParamType::String => "string",
            ParamType::Integer => "integer",
            ParamType::Number => "number",
            ParamType::Boolean => "boolean",
            ParamType::Array => "array",
            ParamType::Object => "object",
            ParamType::Any => "any",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: &'static str,
    pub ty: ParamType,
    pub desc: &'static str,
    pub required: bool,
    pub default: Option<Value>,
    pub values: Vec<&'static str>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_len: Option<usize>,
    pub max_len: Option<usize>,
}

impl Param {
    pub fn new(name: &'static str, ty: ParamType, desc: &'static str) -> Self {
        Param {
            name,
            ty,
            desc,
            required: true,
            default: None,
            values: Vec::new(),
            min: None,
            max: None,
            min_len: None,
            max_len: None,
        }
    }
    pub fn string(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::String, desc)
    }
    pub fn integer(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Integer, desc)
    }
    pub fn number(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Number, desc)
    }
    pub fn boolean(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Boolean, desc)
    }
    pub fn array(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Array, desc)
    }
    pub fn object(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Object, desc)
    }
    pub fn any(name: &'static str, desc: &'static str) -> Self {
        Self::new(name, ParamType::Any, desc)
    }
    /// Make the parameter optional (required is the default).
    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }
    pub fn default(mut self, v: impl Into<Value>) -> Self {
        self.required = false;
        self.default = Some(v.into());
        self
    }
    pub fn values(mut self, values: &[&'static str]) -> Self {
        self.values = values.to_vec();
        self
    }
    pub fn min(mut self, v: f64) -> Self {
        self.min = Some(v);
        self
    }
    pub fn max(mut self, v: f64) -> Self {
        self.max = Some(v);
        self
    }
    pub fn min_len(mut self, v: usize) -> Self {
        self.min_len = Some(v);
        self
    }
    pub fn max_len(mut self, v: usize) -> Self {
        self.max_len = Some(v);
        self
    }
    /// JSON schema fragment for this parameter.
    pub fn to_schema(&self) -> Value {
        let mut pairs: Vec<(&str, Value)> = Vec::new();
        if self.ty != ParamType::Any {
            pairs.push(("type", Value::from(self.ty.name())));
        }
        pairs.push(("description", Value::from(self.desc)));
        if !self.values.is_empty() {
            pairs.push(("enum", Value::from(self.values.clone())));
        }
        if let Some(d) = &self.default {
            pairs.push(("default", d.clone()));
        }
        if let Some(m) = self.min {
            pairs.push(("minimum", Value::from(m)));
        }
        if let Some(m) = self.max {
            pairs.push(("maximum", Value::from(m)));
        }
        if let Some(m) = self.min_len {
            pairs.push(("minLength", Value::from(m)));
        }
        if let Some(m) = self.max_len {
            pairs.push(("maxLength", Value::from(m)));
        }
        obj(pairs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Read,
    Write,
    Destructive,
    Network,
    Execute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions(pub u8);

impl Permissions {
    pub const READ: u8 = 1;
    pub const WRITE: u8 = 2;
    pub const DESTRUCTIVE: u8 = 4;
    pub const NETWORK: u8 = 8;
    pub const EXECUTE: u8 = 16;

    pub fn with(self, p: Permission) -> Self {
        Permissions(self.0 | p.bit())
    }
    pub fn has(self, p: Permission) -> bool {
        self.0 & p.bit() != 0
    }
    pub fn has_destructive(self) -> bool {
        self.0 & Self::DESTRUCTIVE != 0
    }
    pub fn has_write(self) -> bool {
        self.0 & (Self::WRITE | Self::DESTRUCTIVE) != 0
    }
    pub fn names(self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.has(Permission::Read) {
            v.push("read");
        }
        if self.has(Permission::Write) {
            v.push("write");
        }
        if self.has(Permission::Destructive) {
            v.push("destructive");
        }
        if self.has(Permission::Network) {
            v.push("network");
        }
        if self.has(Permission::Execute) {
            v.push("execute");
        }
        v
    }
    pub fn to_value(self) -> Value {
        Value::from(self.names())
    }
}

impl Permission {
    pub fn bit(self) -> u8 {
        match self {
            Permission::Read => Permissions::READ,
            Permission::Write => Permissions::WRITE,
            Permission::Destructive => Permissions::DESTRUCTIVE,
            Permission::Network => Permissions::NETWORK,
            Permission::Execute => Permissions::EXECUTE,
        }
    }
}

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub category: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
    pub params: Vec<Param>,
    pub permissions: Permissions,
    pub keywords: Vec<&'static str>,
    pub returns: &'static str,
    pub examples: Vec<&'static str>,
    pub handler: Option<Handler>,
    pub virtual_tool: bool,
}

impl std::fmt::Debug for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tool")
            .field("name", &self.name)
            .field("category", &self.category)
            .field("summary", &self.summary)
            .field("virtual_tool", &self.virtual_tool)
            .finish()
    }
}

impl Tool {
    pub fn new(name: &'static str, category: &'static str, summary: &'static str) -> Self {
        Tool {
            name,
            category,
            summary,
            description: "",
            params: Vec::new(),
            permissions: Permissions(0),
            keywords: Vec::new(),
            returns: "",
            examples: Vec::new(),
            handler: None,
            virtual_tool: false,
        }
    }
    pub fn virtual_tool(name: &'static str, category: &'static str, summary: &'static str) -> Self {
        let mut t = Self::new(name, category, summary);
        t.virtual_tool = true;
        t.permissions = Permissions(0).with(Permission::Read);
        t
    }
    pub fn description(mut self, d: &'static str) -> Self {
        self.description = d;
        self
    }
    pub fn param(mut self, p: Param) -> Self {
        self.params.push(p);
        self
    }
    pub fn permission(mut self, p: Permission) -> Self {
        self.permissions = self.permissions.with(p);
        self
    }
    pub fn keywords(mut self, k: &[&'static str]) -> Self {
        self.keywords.extend_from_slice(k);
        self
    }
    pub fn returns(mut self, r: &'static str) -> Self {
        self.returns = r;
        self
    }
    pub fn example(mut self, e: &'static str) -> Self {
        self.examples.push(e);
        self
    }
    pub fn handler(mut self, h: Handler) -> Self {
        self.handler = Some(h);
        self
    }
    pub fn param_names(&self) -> Vec<&'static str> {
        self.params.iter().map(|p| p.name).collect()
    }
    pub fn find_param(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.name == name)
    }
    /// JSON Schema for the argument object, used by MCP and HTTP clients.
    pub fn input_schema(&self) -> Value {
        let mut props: Vec<(String, Value)> = Vec::new();
        let mut required: Vec<Value> = Vec::new();
        for p in &self.params {
            props.push((p.name.to_string(), p.to_schema()));
            if p.required && p.default.is_none() {
                required.push(Value::from(p.name));
            }
        }
        obj(vec![
            ("type", Value::from("object")),
            ("properties", Value::obj_owned(props)),
            ("required", Value::Arr(required)),
            ("additionalProperties", Value::from(false)),
        ])
    }
    /// Compact descriptor (for tool lists).
    pub fn summary_value(&self) -> Value {
        obj(vec![
            ("name", Value::from(self.name)),
            ("category", Value::from(self.category)),
            ("summary", Value::from(self.summary)),
            ("permissions", self.permissions.to_value()),
        ])
    }
    /// Full descriptor (for `tool.info`, MCP `tools/list`, `cli info`).
    pub fn info_value(&self) -> Value {
        let mut pairs: Vec<(&str, Value)> = vec![
            ("name", Value::from(self.name)),
            ("category", Value::from(self.category)),
            ("summary", Value::from(self.summary)),
            ("description", Value::from(self.description)),
            ("permissions", self.permissions.to_value()),
            ("params", Value::Arr(self.params.iter().map(|p| p.to_value()).collect())),
            ("input_schema", self.input_schema()),
        ];
        if !self.keywords.is_empty() {
            pairs.push(("keywords", Value::from(self.keywords.clone())));
        }
        if !self.returns.is_empty() {
            pairs.push(("returns", Value::from(self.returns)));
        }
        if !self.examples.is_empty() {
            pairs.push(("examples", Value::from(self.examples.clone())));
        }
        if self.virtual_tool {
            pairs.push(("virtual", Value::from(true)));
        }
        obj(pairs)
    }
}

impl Param {
    pub fn to_value(&self) -> Value {
        obj(vec![
            ("name", Value::from(self.name)),
            ("type", Value::from(self.ty.name())),
            ("required", Value::from(self.required)),
            ("description", Value::from(self.desc)),
            ("default", self.default.clone().unwrap_or(Value::Null)),
            ("values", Value::from(self.values.clone())),
        ])
    }
}
