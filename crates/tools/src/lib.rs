//! `hocos-tools`: all tool implementations and `registry()` that registers them.

use hocos_core::Registry;

pub mod audio;
pub mod common;
pub mod condense;
pub mod daily;
pub mod daily2;
pub mod data;
pub mod data2;
pub mod db;
pub mod docs;
pub mod extras;
pub mod math;
pub mod archive;
pub mod dev;
pub mod dev2;
pub mod files;
pub mod convert;
pub mod files2;
pub mod image;
pub mod net;
pub mod parse;
pub mod parse2;
pub mod text;

/// Build a registry with the virtual tools plus every real tool.
pub fn registry() -> Registry {
    let mut r = Registry::new();
    register_all(&mut r);
    r
}

pub fn register_all(r: &mut Registry) {
    for t in files::tools() {
        r.register(t);
    }
    for t in files2::tools() {
        r.register(t);
    }
    for t in convert::tools() {
        r.register(t);
    }
    for t in parse::tools() {
        r.register(t);
    }
    for t in parse2::tools() {
        r.register(t);
    }
    for t in text::tools() {
        r.register(t);
    }
    for t in dev::tools() {
        r.register(t);
    }
    for t in dev2::tools() {
        r.register(t);
    }
    for t in data::tools() {
        r.register(t);
    }
    for t in data2::tools() {
        r.register(t);
    }
    for t in net::tools() {
        r.register(t);
    }
    for t in archive::tools() {
        r.register(t);
    }
    for t in image::tools() {
        r.register(t);
    }
    for t in docs::tools() {
        r.register(t);
    }
    for t in audio::tools() {
        r.register(t);
    }
    for t in db::tools() {
        r.register(t);
    }
    for t in math::tools() {
        r.register(t);
    }
    for t in extras::tools() {
        r.register(t);
    }
    for t in daily::tools() {
        r.register(t);
    }
    for t in daily2::tools() {
        r.register(t);
    }
    for t in condense::tools() {
        r.register(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::{obj, Value};
    use hocos_core::{CancelToken, Engine, ErrorCode, Policy};

    #[test]
    fn registry_has_all_tools_with_valid_metadata() {
        let r = registry();
        assert!(r.len() >= 250);
        for t in r.tools() {
            assert!(!t.name.is_empty(), "empty tool name");
            assert!(!t.category.is_empty(), "empty category for {}", t.name);
            assert!(!t.summary.is_empty(), "empty summary for {}", t.name);
            if !t.virtual_tool {
                assert!(t.handler.is_some(), "missing handler for {}", t.name);
            }
        }
    }

    #[test]
    fn read_only_policy_blocks_file_writes() {
        let mut policy = Policy::default();
        policy.read_only = true;
        let engine = Engine::new(registry(), policy).unwrap();
        let err = engine
            .invoke(
                "files.write",
                &obj(vec![("path", Value::from("nope.txt")), ("content", Value::from("x"))]),
                &CancelToken::new(),
                "test",
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn network_disabled_by_default() {
        let engine = Engine::new(registry(), Policy::default()).unwrap();
        let err = engine
            .invoke(
                "net.http",
                &obj(vec![("url", Value::from("http://example.com"))]),
                &CancelToken::new(),
                "test",
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn sandbox_blocks_parent_traversal() {
        let engine = Engine::new(registry(), Policy::default()).unwrap();
        let err = engine
            .invoke(
                "files.read",
                &obj(vec![("path", Value::from("../../../../../../etc/passwd"))]),
                &CancelToken::new(),
                "test",
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn destructive_tool_requires_confirmation() {
        let engine = Engine::new(registry(), Policy::default()).unwrap();
        let err = engine
            .invoke(
                "files.delete",
                &obj(vec![("path", Value::from("does_not_exist_12345.tmp"))]),
                &CancelToken::new(),
                "test",
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn formats_convert_and_hash_work_through_engine() {
        let engine = Engine::new(registry(), Policy::default()).unwrap();
        let conv = engine
            .invoke(
                "formats.convert",
                &obj(vec![
                    ("input", Value::from(r#"{"a":1,"b":"ok"}"#)),
                    ("from", Value::from("json")),
                    ("to", Value::from("yaml")),
                ]),
                &CancelToken::new(),
                "test",
            )
            .unwrap();
        let out = conv.get_str("text").unwrap_or("");
        assert!(out.contains("a: 1"));
        assert!(out.contains("b: ok"));

        let h = engine
            .invoke(
                "hash.text",
                &obj(vec![("input", Value::from("hello"))]),
                &CancelToken::new(),
                "test",
            )
            .unwrap();
        assert_eq!(
            h.get_str("hash"),
            Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
        );
    }
}
