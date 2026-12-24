//! The field format shared with the Worker (`schema/report-v1.json`).
//!
//! Everything here is a whitelist: a value either matches one of the known
//! formats or it is dropped / replaced. Nothing is "cleaned" into shape.

use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const SCHEMA_JSON: &str = include_str!("../schema/report-v1.json");

#[derive(Debug, Deserialize)]
struct RawSchema {
    max_body_bytes: usize,
    fields: Vec<String>,
    kinds: Vec<String>,
    other: String,
    ram: Vec<String>,
    max_frames: usize,
    patterns: HashMap<String, String>,
    common_roots: Vec<String>,
    apps: HashMap<String, RawApp>,
    known_crates: Vec<String>,
    frame_skip_prefixes: Vec<String>,
    cpu_patterns: Vec<String>,
    gpu_patterns: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawApp {
    main_root: String,
    roots: Vec<String>,
    #[serde(default)]
    mpv_modules: Vec<String>,
}

pub struct AppRules {
    pub main_root: String,
    pub roots: Vec<String>,
    pub mpv_modules: Vec<String>,
}

pub struct Schema {
    pub max_body_bytes: usize,
    pub fields: Vec<String>,
    pub kinds: Vec<String>,
    pub other: String,
    pub ram: Vec<String>,
    pub max_frames: usize,
    pub version: Regex,
    pub code: Regex,
    pub rust_location: Regex,
    pub mpv_location: Regex,
    pub frame: Regex,
    pub os: Regex,
    pub fingerprint: Regex,
    pub common_roots: Vec<String>,
    pub apps: HashMap<String, AppRules>,
    pub known_crates: Vec<String>,
    pub frame_skip_prefixes: Vec<String>,
    pub cpu: Vec<Regex>,
    pub gpu: Vec<Regex>,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("schema regex")
}

pub fn schema() -> &'static Schema {
    static S: OnceLock<Schema> = OnceLock::new();
    S.get_or_init(|| {
        let raw: RawSchema = serde_json::from_str(SCHEMA_JSON).expect("schema json");
        let p = |k: &str| re(raw.patterns.get(k).unwrap_or_else(|| panic!("pattern {k}")));
        Schema {
            max_body_bytes: raw.max_body_bytes,
            fields: raw.fields.clone(),
            kinds: raw.kinds.clone(),
            other: raw.other.clone(),
            ram: raw.ram.clone(),
            max_frames: raw.max_frames,
            version: p("version"),
            code: p("code"),
            rust_location: p("rust_location"),
            mpv_location: p("mpv_location"),
            frame: p("frame"),
            os: p("os"),
            fingerprint: p("fingerprint"),
            common_roots: raw.common_roots.clone(),
            apps: raw
                .apps
                .into_iter()
                .map(|(k, v)| {
                    (k, AppRules { main_root: v.main_root, roots: v.roots, mpv_modules: v.mpv_modules })
                })
                .collect(),
            known_crates: raw.known_crates.clone(),
            frame_skip_prefixes: raw.frame_skip_prefixes.clone(),
            cpu: raw.cpu_patterns.iter().map(|s| re(s)).collect(),
            gpu: raw.gpu_patterns.iter().map(|s| re(s)).collect(),
        }
    })
}

impl Schema {
    pub fn app(&self, app: &str) -> Option<&AppRules> {
        self.apps.get(app)
    }

    fn root_allowed(&self, app: &str, root: &str) -> bool {
        self.common_roots.iter().any(|r| r == root)
            || self.known_crates.iter().any(|r| r == root)
            || self.app(app).is_some_and(|a| a.roots.iter().any(|r| r == root) || a.main_root == root)
    }

    pub fn valid_app(&self, app: &str) -> bool {
        self.apps.contains_key(app)
    }

    pub fn valid_version(&self, v: &str) -> bool {
        v.len() <= 40 && self.version.is_match(v)
    }

    pub fn valid_kind(&self, k: &str) -> bool {
        self.kinds.iter().any(|x| x == k)
    }

    pub fn valid_code(&self, c: &str) -> bool {
        self.code.is_match(c)
    }

    /// An empty location means "dropped" and is always valid.
    pub fn valid_location(&self, app: &str, loc: &str) -> bool {
        if loc.is_empty() {
            return true;
        }
        if loc.len() > 160 {
            return false;
        }
        // 5+ digits in a row (phone or account numbers) are never module names.
        // The line number after the last ':' is allowed. Same rule as worker/src/validate.js.
        if long_digit_run(loc.rsplit_once(':').map_or(loc, |(p, _)| p)) {
            return false;
        }
        if let Some(rules) = self.app(app) {
            if !rules.mpv_modules.is_empty() {
                return self.mpv_location.is_match(loc)
                    && rules.mpv_modules.iter().any(|m| loc.strip_prefix("mpv/") == Some(m.as_str()));
            }
        }
        match self.rust_location.captures(loc) {
            Some(c) => self.root_allowed(app, &c[1]),
            None => false,
        }
    }

    pub fn valid_frame(&self, app: &str, f: &str) -> bool {
        if f == "?" {
            return true;
        }
        if f.len() > 200 || long_digit_run(f) {
            return false;
        }
        match self.frame.captures(f) {
            Some(c) => self.root_allowed(app, &c[1]),
            None => false,
        }
    }

    pub fn valid_os(&self, o: &str) -> bool {
        o == self.other || self.os.is_match(o)
    }

    pub fn valid_cpu(&self, c: &str) -> bool {
        c == self.other || (c.len() <= 60 && self.cpu.iter().any(|r| r.is_match(c)))
    }

    pub fn valid_gpu(&self, g: &str) -> bool {
        g == self.other || (g.len() <= 60 && self.gpu.iter().any(|r| r.is_match(g)))
    }

    pub fn valid_ram(&self, r: &str) -> bool {
        self.ram.iter().any(|x| x == r)
    }

    pub fn valid_fingerprint(&self, f: &str) -> bool {
        self.fingerprint.is_match(f)
    }
}

/// True when `s` has 5 or more ASCII digits in a row.
fn long_digit_run(s: &str) -> bool {
    let mut run = 0;
    for b in s.bytes() {
        run = if b.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 5 {
            return true;
        }
    }
    false
}
