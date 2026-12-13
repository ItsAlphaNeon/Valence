//! Test transports: recorded fixtures (port of tests/fixtures/meta/transport.ts) and scripted
//! closures.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::Deserialize;
use valence_metadata::http::{HttpRequest, HttpResponse, Method, Transport};

#[derive(Deserialize)]
struct Entry {
    file: String,
    status: u16,
}

/// Replays responses recorded by the Electron tests; unknown requests answer 404 and are noted
/// as misses.
pub struct FixtureTransport {
    dir: PathBuf,
    index: HashMap<String, Entry>,
    pub misses: Mutex<Vec<String>>,
    pub requests: Mutex<Vec<String>>,
}

pub fn fixtures(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/meta").join(name)
}

impl FixtureTransport {
    pub fn new(dir: PathBuf) -> Self {
        let index = std::fs::read_to_string(dir.join("index.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { dir, index, misses: Mutex::new(Vec::new()), requests: Mutex::new(Vec::new()) }
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().len()
    }
}

pub fn request_key(req: &HttpRequest) -> String {
    match &req.body {
        Some(b) if !b.is_empty() => format!("{} {}\n{b}", if req.method == Method::Post { "POST" } else { "GET" }, req.url),
        _ => req.url.clone(),
    }
}

impl Transport for FixtureTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, String> {
        let key = request_key(req);
        self.requests.lock().push(key.clone());
        match self.index.get(&key) {
            Some(e) => {
                let body = std::fs::read_to_string(self.dir.join(&e.file)).map_err(|e| e.to_string())?;
                Ok(HttpResponse { status: e.status, headers: vec![("Content-Type".into(), "application/json".into())], body })
            }
            None => {
                self.misses.lock().push(key);
                Ok(HttpResponse { status: 404, headers: Vec::new(), body: r#"{"error":"not recorded"}"#.into() })
            }
        }
    }
}

/// A transport answering from a closure.
pub struct FnTransport<F: Fn(&HttpRequest) -> HttpResponse + Send + Sync> {
    pub f: F,
    pub seen: Mutex<Vec<HttpRequest>>,
}

impl<F: Fn(&HttpRequest) -> HttpResponse + Send + Sync> FnTransport<F> {
    pub fn new(f: F) -> Self {
        Self { f, seen: Mutex::new(Vec::new()) }
    }
}

impl<F: Fn(&HttpRequest) -> HttpResponse + Send + Sync> Transport for FnTransport<F> {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, String> {
        self.seen.lock().push(req.clone());
        Ok((self.f)(req))
    }
}

pub fn json(body: serde_json::Value, status: u16) -> HttpResponse {
    HttpResponse { status, headers: vec![("Content-Type".into(), "application/json".into())], body: body.to_string() }
}
