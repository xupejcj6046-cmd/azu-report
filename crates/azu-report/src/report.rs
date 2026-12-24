//! The report that is sent: fixed fields only.

use crate::schema::schema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub app: String,
    pub version: String,
    pub kind: String,
    pub code: String,
    pub location: String,
    pub frames: Vec<String>,
    pub os: String,
    pub cpu: String,
    pub gpu: String,
    pub ram: String,
    pub fingerprint: String,
}

/// First 16 hex digits of SHA-256 over app, version, code and location.
pub fn fingerprint(app: &str, version: &str, code: &str, location: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{app}\n{version}\n{code}\n{location}").as_bytes());
    let d = h.finalize();
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    Field(&'static str),
    Fingerprint,
    TooLarge,
}

impl Report {
    /// Checks every field against the shared schema (the Worker runs the same checks).
    pub fn validate(&self) -> Result<(), Invalid> {
        let s = schema();
        if !s.valid_app(&self.app) {
            return Err(Invalid::Field("app"));
        }
        if !s.valid_version(&self.version) {
            return Err(Invalid::Field("version"));
        }
        if !s.valid_kind(&self.kind) {
            return Err(Invalid::Field("kind"));
        }
        if !s.valid_code(&self.code) {
            return Err(Invalid::Field("code"));
        }
        if !s.valid_location(&self.app, &self.location) {
            return Err(Invalid::Field("location"));
        }
        if self.frames.len() > s.max_frames || !self.frames.iter().all(|f| s.valid_frame(&self.app, f)) {
            return Err(Invalid::Field("frames"));
        }
        if !s.valid_os(&self.os) {
            return Err(Invalid::Field("os"));
        }
        if !s.valid_cpu(&self.cpu) {
            return Err(Invalid::Field("cpu"));
        }
        if !s.valid_gpu(&self.gpu) {
            return Err(Invalid::Field("gpu"));
        }
        if !s.valid_ram(&self.ram) {
            return Err(Invalid::Field("ram"));
        }
        if !s.valid_fingerprint(&self.fingerprint)
            || self.fingerprint != fingerprint(&self.app, &self.version, &self.code, &self.location)
        {
            return Err(Invalid::Fingerprint);
        }
        if self.to_json().len() > s.max_body_bytes {
            return Err(Invalid::TooLarge);
        }
        Ok(())
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("report json")
    }

    /// The rows the preview window shows: exactly what will be sent.
    pub fn preview_rows(&self) -> Vec<(&'static str, String)> {
        let kind = match self.kind.as_str() {
            "panic" => "閃退（panic）",
            "abnormal_exit" => "非正常結束（abnormal_exit）",
            "error" => "出錯但沒關（error）",
            _ => "?",
        };
        vec![
            ("程式 app", self.app.clone()),
            ("版本 version", self.version.clone()),
            ("種類 kind", format!("{} → {kind}", self.kind)),
            ("錯誤代碼 code", self.code.clone()),
            ("位置 location", if self.location.is_empty() { "（沒有）".into() } else { self.location.clone() }),
            (
                "函式 frames",
                if self.frames.is_empty() { "（沒有）".into() } else { self.frames.join(" ← ") },
            ),
            ("系統 os", self.os.clone()),
            ("處理器 cpu", self.cpu.clone()),
            ("顯示卡 gpu", self.gpu.clone()),
            ("記憶體 ram", self.ram.clone()),
            ("錯誤指紋 fingerprint", self.fingerprint.clone()),
        ]
    }
}

/// Hardware fields, gathered once per run.
#[derive(Debug, Clone)]
pub struct Hardware {
    pub os: String,
    pub cpu: String,
    pub gpu: String,
    pub ram: String,
}

impl Hardware {
    pub fn unknown() -> Self {
        let o = schema().other.clone();
        Hardware { os: o.clone(), cpu: o.clone(), gpu: o, ram: schema().ram[0].clone() }
    }
}

/// Builds a report from raw local data. Raw values that do not pass the
/// whitelist are dropped or replaced; the result always validates, unless the
/// app name or version given by the program itself is wrong.
pub fn build(
    app: &str,
    version: &str,
    kind: &str,
    code: &str,
    raw_location: &str,
    raw_backtrace: &str,
    hw: &Hardware,
) -> Result<Report, Invalid> {
    use crate::sanitize;
    let s = schema();
    let code = if s.valid_code(code) { code.to_string() } else { "E0000".to_string() };
    let location = sanitize::location(app, raw_location);
    let frames = sanitize::frames_from_backtrace(app, raw_backtrace);
    let pick = |v: &str, ok: bool| if ok { v.to_string() } else { s.other.clone() };
    let r = Report {
        app: app.to_string(),
        version: version.to_string(),
        kind: kind.to_string(),
        fingerprint: fingerprint(app, version, &code, &location),
        code,
        location,
        frames,
        os: pick(&hw.os, s.valid_os(&hw.os)),
        cpu: pick(&hw.cpu, s.valid_cpu(&hw.cpu)),
        gpu: pick(&hw.gpu, s.valid_gpu(&hw.gpu)),
        ram: if s.valid_ram(&hw.ram) { hw.ram.clone() } else { s.ram[0].clone() },
    };
    // Long symbol names can push 15 frames past the 2 KB limit: drop frames
    // from the end (the outermost ones) rather than the whole report.
    let mut r = r;
    while !r.frames.is_empty() && r.to_json().len() > s.max_body_bytes {
        r.frames.pop();
    }
    r.validate()?;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw() -> Hardware {
        Hardware {
            os: "Windows 11 26300".into(),
            cpu: "AMD Ryzen 7 7800X3D".into(),
            gpu: "NVIDIA GeForce RTX 4070".into(),
            ram: "32GB 級".into(),
        }
    }

    #[test]
    fn build_valid_report() {
        let r = build("AzuMeowClean", "12.0.2-azu.1", "panic", "E1203", r"krokiet\src\model.rs:214:9", "", &hw()).unwrap();
        assert_eq!(r.location, "krokiet/src/model.rs:214");
        assert_eq!(r.fingerprint.len(), 16);
        assert!(r.validate().is_ok());
        assert!(r.to_json().len() < 2048);
    }

    #[test]
    fn bad_values_are_replaced_not_sent() {
        let mut h = hw();
        h.cpu = r"C:\Users\王曦".into();
        h.gpu = "NVIDIA GeForce RTX 4070 driver 566.36 by wang@example.com".into();
        h.os = "Windows 11 26300 王曦".into();
        h.ram = "31.8 GB".into();
        let r = build("AzuMeowClean", "12.0.2", "error", "bad", r"C:\Users\王曦\x\src\a.rs:1:1", "", &h).unwrap();
        assert_eq!(r.code, "E0000");
        assert_eq!(r.location, "");
        assert_eq!(r.cpu, "其他");
        assert_eq!(r.gpu, "其他");
        assert_eq!(r.os, "其他");
        assert_eq!(r.ram, "8GB 級");
        let j = r.to_json();
        for leak in ["王曦", "Users", "566", "@", "\\\\"] {
            assert!(!j.contains(leak), "{leak} in {j}");
        }
    }

    #[test]
    fn program_supplied_bad_app_or_version_fails() {
        assert!(build("Other", "1.0.0", "panic", "E0000", "", "", &hw()).is_err());
        assert!(build("AzuMeowClean", r"C:\Users\x", "panic", "E0000", "", "", &hw()).is_err());
        assert!(build("AzuMeowClean", "1.0.0", "crash", "E0000", "", "", &hw()).is_err());
    }

    #[test]
    fn versions() {
        let s = schema();
        for ok in ["12.0.2", "12.0.2-azu.1", "1.0.0-rc.4.zhtw.9", "0.5.0-azu1", "1.7.3"] {
            assert!(s.valid_version(ok), "{ok}");
        }
        for bad in [
            "",
            "1.0",
            "v1.0.0",
            "1.0.0 ",
            "1.0.0-王",
            r"1.0.0-C:\x",
            "1.0.0-a/b",
            "1.0.0-WANGXI~1",
            "1.0.0-a@b",
            "1.0.0-192.0.2.1",
            "1.0.0-rc.192.0.2.1",
            "1.0.0-alice",
        ] {
            assert!(!s.valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn long_frames_are_trimmed_not_dropped() {
        let seg = |c: char| c.to_string().repeat(60);
        let bt: String = (0..15)
            .map(|i| {
                let c = (b'a' + i as u8) as char;
                format!("  {i}: krokiet::{}::{}::{}\n", seg(c), seg(c), seg(c))
            })
            .collect();
        let r = build("AzuMeowClean", "12.0.2", "panic", "E0001", "krokiet/src/a.rs:1", &bt, &hw()).unwrap();
        assert!(!r.frames.is_empty() && r.frames.len() < 15, "{}", r.frames.len());
        assert!(r.to_json().len() <= schema().max_body_bytes);
        assert!(r.frames[0].contains(&seg('a')), "the innermost frames are kept");
    }

    #[test]
    fn fingerprint_mismatch_rejected() {
        let mut r = build("AzuMeowClean", "12.0.2", "panic", "E0001", "", "", &hw()).unwrap();
        r.fingerprint = "0123456789abcdef".into();
        assert_eq!(r.validate(), Err(Invalid::Fingerprint));
    }

    #[test]
    fn unknown_fields_rejected_on_parse() {
        let r = build("AzuMeowClean", "12.0.2", "panic", "E0001", "", "", &hw()).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
        v["message"] = "hello".into();
        assert!(serde_json::from_value::<Report>(v).is_err());
    }
}

/// The same fixtures are checked by the Worker tests (`worker/test`), so both
/// sides accept and refuse exactly the same reports.
#[cfg(test)]
mod shared_fixtures {
    use super::*;

    #[test]
    fn fixtures_agree_with_schema() {
        let v: serde_json::Value = serde_json::from_str(include_str!("../schema/fixtures.json")).unwrap();
        for r in v["valid"].as_array().unwrap() {
            let rep: Report = serde_json::from_value(r.clone()).unwrap();
            assert_eq!(rep.validate(), Ok(()), "{r}");
        }
        for (name, r) in v["invalid"].as_object().unwrap() {
            let ok = serde_json::from_value::<Report>(r.clone()).map(|rep| rep.validate().is_ok()).unwrap_or(false);
            assert!(!ok, "should be refused: {name}");
        }
    }
}
