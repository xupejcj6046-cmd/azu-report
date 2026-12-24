//! The update list: which program, which version, and every file with its size
//! and SHA-256. It is only trusted after its signature checks out (`sign`).

use serde::{Deserialize, Serialize};

use crate::version;

pub const FORMAT: &str = "azu-update/1";
/// Release asset names.
pub const MANIFEST_NAME: &str = "azu-update.json";
pub const SIGNATURE_NAME: &str = "azu-update.json.sig";
/// Work folder next to the program; nothing in an update may be written there.
pub const WORK_DIR: &str = ".azu-update";
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_NOTES_CHARS: usize = 8000;
const MAX_FILES: usize = 64;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Files next to the program are swapped in place.
    Portable,
    /// One installer is downloaded and run.
    Installer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Relative path with `/`, e.g. `AzuMeowClean.exe` or `scripts/azu.lua`.
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: String,
    pub app: String,
    pub version: String,
    pub arch: String,
    pub kind: Kind,
    /// Plain text shown before anything is downloaded.
    pub notes: String,
    /// Release page, opened when the files cannot be swapped here.
    pub page: String,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    Format,
    OtherApp,
    OtherArch,
    OtherKind,
    BadVersion,
    /// Same or older than what is running (never downgrade).
    NotNewer,
    Notes,
    Page,
    FileCount,
    FileName(String),
    FileUrl(String),
    FileHash(String),
    FileSize(String),
    DuplicateName(String),
}

/// What the running program expects of an update list.
pub struct Expect<'a> {
    pub app: &'a str,
    pub arch: &'a str,
    pub kind: Kind,
    pub current_version: &'a str,
    /// `https://github.com/owner/repo/releases/`
    pub release_prefix: &'a str,
}

impl Expect<'_> {
    fn download_prefix(&self) -> String {
        format!("{}download/", self.release_prefix)
    }
}

pub fn parse(bytes: &[u8]) -> Option<Manifest> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

/// A path relative to the program folder that cannot leave it or hit a device name.
pub fn safe_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 200 || name.starts_with('/') {
        return false;
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.first().is_some_and(|p| p.eq_ignore_ascii_case(WORK_DIR)) {
        return false;
    }
    parts.iter().all(|p| {
        let stem = p.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        // COM1–9 / LPT1–9, also with ¹ ² ³ (Windows treats those as devices too).
        let rest: Vec<char> = stem.chars().skip(3).collect();
        let numbered = (stem.starts_with("COM") || stem.starts_with("LPT"))
            && rest.len() == 1
            && (rest[0].is_ascii_digit() || "¹²³".contains(rest[0]));
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered;
        !p.is_empty()
            && *p != "."
            && *p != ".."
            && !device
            && !p.ends_with('.')
            && !p.ends_with(' ')
            && !p.chars().any(|c| (c as u32) < 0x20 || "\\:<>\"|?*".contains(c))
    })
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn url_ok(url: &str, prefix: &str) -> bool {
    url.starts_with(prefix)
        && url.len() <= 2048
        && !url.contains("..")
        && !url[prefix.len()..].starts_with('/')
        && !url[prefix.len()..].contains("//")
        && url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'%' | b'\\' | b'?' | b'#'))
}

pub fn check(m: &Manifest, e: &Expect<'_>) -> Result<(), Problem> {
    if m.format != FORMAT {
        return Err(Problem::Format);
    }
    if m.app != e.app {
        return Err(Problem::OtherApp);
    }
    if m.arch != e.arch {
        return Err(Problem::OtherArch);
    }
    if m.kind != e.kind {
        return Err(Problem::OtherKind);
    }
    if !version::is_valid(&m.version) {
        return Err(Problem::BadVersion);
    }
    if !version::is_newer(&m.version, e.current_version) {
        return Err(Problem::NotNewer);
    }
    if m.notes.chars().count() > MAX_NOTES_CHARS || m.notes.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(Problem::Notes);
    }
    if !url_ok(&m.page, e.release_prefix) {
        return Err(Problem::Page);
    }
    if m.files.is_empty() || m.files.len() > MAX_FILES || (m.kind == Kind::Installer && m.files.len() != 1) {
        return Err(Problem::FileCount);
    }
    let prefix = e.download_prefix();
    let mut seen: Vec<String> = Vec::new();
    for f in &m.files {
        if !safe_name(&f.name) || (m.kind == Kind::Installer && (f.name.contains('/') || !f.name.to_ascii_lowercase().ends_with(".exe"))) {
            return Err(Problem::FileName(f.name.clone()));
        }
        let lower = f.name.to_ascii_lowercase();
        if seen.contains(&lower) {
            return Err(Problem::DuplicateName(f.name.clone()));
        }
        seen.push(lower);
        if !url_ok(&f.url, &prefix) {
            return Err(Problem::FileUrl(f.name.clone()));
        }
        if !is_hex64(&f.sha256) {
            return Err(Problem::FileHash(f.name.clone()));
        }
        if f.size == 0 || f.size > MAX_FILE_BYTES {
            return Err(Problem::FileSize(f.name.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "https://github.com/o/AzuMeowClean/releases/";

    fn expect() -> Expect<'static> {
        Expect { app: "AzuMeowClean", arch: "x86_64", kind: Kind::Portable, current_version: "12.0.2-azu.1", release_prefix: PREFIX }
    }

    fn good() -> Manifest {
        Manifest {
            format: FORMAT.into(),
            app: "AzuMeowClean".into(),
            version: "12.0.2-azu.2".into(),
            arch: "x86_64".into(),
            kind: Kind::Portable,
            notes: "修好匯入設定。\n- 第二點".into(),
            page: format!("{PREFIX}tag/v12.0.2-azu.2"),
            files: vec![FileEntry {
                name: "AzuMeowClean.exe".into(),
                url: format!("{PREFIX}download/v12.0.2-azu.2/AzuMeowClean.exe"),
                sha256: "a".repeat(64),
                size: 1234,
            }],
        }
    }

    #[test]
    fn a_good_list_passes_and_round_trips() {
        let m = good();
        assert_eq!(check(&m, &expect()), Ok(()));
        let bytes = serde_json::to_vec(&m).unwrap();
        assert_eq!(parse(&bytes), Some(m));
    }

    #[test]
    fn other_program_arch_kind_or_older_version_is_refused() {
        let mut m = good();
        m.app = "AzuMeow".into();
        assert_eq!(check(&m, &expect()), Err(Problem::OtherApp));
        let mut m = good();
        m.arch = "aarch64".into();
        assert_eq!(check(&m, &expect()), Err(Problem::OtherArch));
        let mut m = good();
        m.kind = Kind::Installer;
        assert_eq!(check(&m, &expect()), Err(Problem::OtherKind));
        for v in ["12.0.2-azu.1", "12.0.1-azu.9", "11.0.0"] {
            let mut m = good();
            m.version = v.into();
            assert_eq!(check(&m, &expect()), Err(Problem::NotNewer), "{v}");
        }
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        for bad in [
            "../evil.exe", "a/../../x", "C:/Windows/x.exe", "/abs.exe", "a\\b.exe", "x:stream", "con", "Con.txt",
            "lpt1.log", "a/./b", "a//b", "trailing.", "space ", ".azu-update/journal.json", ".AZU-UPDATE/x", "",
            "tab\tname", "COM¹", "lpt².txt", "com³.log",
        ] {
            assert!(!safe_name(bad), "{bad:?}");
            let mut m = good();
            m.files[0].name = bad.into();
            assert!(matches!(check(&m, &expect()), Err(Problem::FileName(_))), "{bad:?}");
        }
        for ok in ["AzuMeowClean.exe", "portable_config/scripts/azu.lua", "fonts/思源黑體.ttf", "com10.txt", "console.dll"] {
            assert!(safe_name(ok), "{ok}");
        }
    }

    #[test]
    fn files_must_come_from_this_repo_with_a_real_hash() {
        let mut m = good();
        m.files[0].url = "https://evil.example/AzuMeowClean.exe".into();
        assert!(matches!(check(&m, &expect()), Err(Problem::FileUrl(_))));
        let mut m = good();
        m.files[0].url = format!("{PREFIX}download/../../other/x.exe");
        assert!(matches!(check(&m, &expect()), Err(Problem::FileUrl(_))));
        for odd in ["download/v1/%2e%2e%2fx.exe", "download/v1\\x.exe", "download//v1/x.exe", "download/v1/x.exe?x=1", "download/v1/x.exe#a"] {
            let mut m = good();
            m.files[0].url = format!("{PREFIX}{odd}");
            assert!(matches!(check(&m, &expect()), Err(Problem::FileUrl(_))), "{odd}");
        }
        let mut m = good();
        m.files[0].sha256 = "A".repeat(64);
        assert!(matches!(check(&m, &expect()), Err(Problem::FileHash(_))));
        let mut m = good();
        m.files[0].size = 0;
        assert!(matches!(check(&m, &expect()), Err(Problem::FileSize(_))));
        let mut m = good();
        m.files.push(FileEntry { name: "azumeowclean.EXE".into(), ..m.files[0].clone() });
        assert!(matches!(check(&m, &expect()), Err(Problem::DuplicateName(_))));
        let mut m = good();
        m.page = "https://evil.example/".into();
        assert_eq!(check(&m, &expect()), Err(Problem::Page));
    }

    #[test]
    fn an_installer_is_one_exe_at_the_top() {
        let e = Expect { kind: Kind::Installer, ..expect() };
        let mut m = good();
        m.kind = Kind::Installer;
        m.files[0].name = "AzuMeowClean-setup.exe".into();
        assert_eq!(check(&m, &e), Ok(()));
        m.files[0].name = "sub/setup.exe".into();
        assert!(matches!(check(&m, &e), Err(Problem::FileName(_))));
        m.files[0].name = "setup.msi".into();
        assert!(matches!(check(&m, &e), Err(Problem::FileName(_))));
    }

    #[test]
    fn unknown_fields_odd_notes_and_huge_lists_are_refused() {
        let mut v = serde_json::to_value(good()).unwrap();
        v["extra"] = serde_json::json!(1);
        assert_eq!(parse(&serde_json::to_vec(&v).unwrap()), None);
        assert_eq!(parse(&vec![b' '; MAX_MANIFEST_BYTES + 1]), None);
        let mut m = good();
        m.notes = "bell\u{7}".into();
        assert_eq!(check(&m, &expect()), Err(Problem::Notes));
    }
}
