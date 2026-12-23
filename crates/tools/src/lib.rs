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
