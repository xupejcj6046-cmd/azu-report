//! azu-update-tool：發版用的小工具。私鑰只從檔案讀，任何輸出都不含私鑰。
//!
//!   keygen   --dir <資料夾> --id <金鑰代號>            產生新金鑰（已有就拒絕），只印公鑰
//!   manifest --app <英文名> --version <版本> --repo <owner/name> --tag <tag>
//!            --kind portable|installer --notes <文字檔> --root <資料夾> --out <資料夾> <檔名>...
//!                                                    寫 azu-update.json（SHA-256 和大小自己算）
//!   sign     --key <私鑰檔> --in <azu-update.json>     寫 azu-update.json.sig
//!   verify   --in <azu-update.json> [--public <id>:<hex>]  用內建公鑰（或指定的）驗簽
//!   public   --key <私鑰檔>                            印出這把私鑰對應的公鑰

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use azu_update::manifest::{self, FileEntry, Kind, Manifest};
use azu_update::sign::{self, signing};
use sha2::{Digest, Sha256};

fn opts(args: &[String]) -> Result<(HashMap<String, String>, Vec<String>), String> {
    let mut map = HashMap::new();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if let Some(k) = args[i].strip_prefix("--") {
            let v = args.get(i + 1).ok_or(format!("--{k} 後面要接值"))?;
            map.insert(k.to_string(), v.clone());
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    Ok((map, rest))
}

fn need<'a>(m: &'a HashMap<String, String>, k: &str) -> Result<&'a str, String> {
    m.get(k).map(String::as_str).ok_or(format!("缺少 --{k}"))
}

fn read_key(path: &str) -> Result<(String, [u8; 32]), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("讀不到私鑰檔：{e}"))?;
    signing::parse_private_key_file(&text).ok_or("私鑰檔格式不對".into())
}

fn sha256_file(p: &Path) -> Result<(String, u64), String> {
    let mut f = fs::File::open(p).map_err(|e| format!("{}：{e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let r = f.read(&mut buf).map_err(|e| e.to_string())?;
        if r == 0 {
            break;
        }
        h.update(&buf[..r]);
        n += r as u64;
    }
    Ok((sign::hex(&h.finalize()), n))
}

fn keygen(m: &HashMap<String, String>) -> Result<(), String> {
    let dir = PathBuf::from(need(m, "dir")?);
    let id = need(m, "id")?;
    let key_path = dir.join("azu-update-private.key");
    if key_path.exists() {
        return Err(format!("{} 已經存在，不覆蓋", key_path.display()));
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
    let file = signing::private_key_file(&seed, id);
    if signing::parse_private_key_file(&file).is_none() {
        return Err("金鑰代號只能用英文、數字和 -".into());
    }
    fs::OpenOptions::new().write(true).create_new(true).open(&key_path).and_then(|mut f| {
        use std::io::Write;
        f.write_all(file.as_bytes())?;
        f.sync_all()
    }).map_err(|e| e.to_string())?;
    let public = sign::hex(&signing::public_key(&seed));
    fs::write(dir.join("azu-update-public.txt"), format!("{id} {public}\n")).map_err(|e| e.to_string())?;
    println!("{id} {public}");
    Ok(())
}

fn write_manifest(m: &HashMap<String, String>, names: &[String]) -> Result<(), String> {
    let (app, ver, repo, tag) = (need(m, "app")?, need(m, "version")?, need(m, "repo")?, need(m, "tag")?);
    let server = m.get("server").map(String::as_str).unwrap_or("https://github.com/");
    let kind = match need(m, "kind")? {
        "portable" => Kind::Portable,
        "installer" => Kind::Installer,
        other => return Err(format!("--kind 只能是 portable 或 installer，不是 {other}")),
    };
    let notes = fs::read_to_string(need(m, "notes")?).map_err(|e| format!("讀不到更新內容：{e}"))?;
    let root = PathBuf::from(need(m, "root")?);
    let out = PathBuf::from(need(m, "out")?);
    if names.is_empty() {
        return Err("沒有列出任何檔案".into());
    }
    let prefix = format!("{server}{repo}/releases/");
    let mut files = Vec::new();
    let mut assets: Vec<String> = Vec::new();
    for name in names {
        if !manifest::safe_name(name) {
            return Err(format!("檔名不安全：{name}"));
        }
        let path = name.split('/').fold(root.clone(), |p, part| p.join(part));
        let (sha256, size) = sha256_file(&path)?;
        // Release assets are flat: a sub folder name uses its last part.
        let asset = name.rsplit('/').next().unwrap_or(name);
        // Release files sit side by side: two files with one name would share a URL.
        if assets.iter().any(|a| a.eq_ignore_ascii_case(asset)) {
            return Err(format!("兩個檔案在 Release 上會同名：{asset}（換一個檔名）"));
        }
        assets.push(asset.to_string());
        files.push(FileEntry { name: name.clone(), url: format!("{prefix}download/{tag}/{asset}"), sha256, size });
    }
    let man = Manifest {
        format: manifest::FORMAT.into(),
        app: app.into(),
        version: ver.into(),
        arch: m.get("arch").cloned().unwrap_or_else(|| "x86_64".into()),
        kind,
        notes: notes.replace("\r\n", "\n").trim().to_string(),
        page: format!("{prefix}tag/{tag}"),
        files,
    };
    // Same checks a program does, as if it ran version 0.
    let expect = manifest::Expect { app, arch: &man.arch, kind, current_version: "0", release_prefix: &prefix };
    manifest::check(&man, &expect).map_err(|p| format!("清單不合格：{p:?}"))?;
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut body = serde_json::to_string_pretty(&man).map_err(|e| e.to_string())?;
    body.push('\n');
    fs::write(out.join(manifest::MANIFEST_NAME), body).map_err(|e| e.to_string())?;
    println!("{}", out.join(manifest::MANIFEST_NAME).display());
    Ok(())
}

fn sign_cmd(m: &HashMap<String, String>) -> Result<(), String> {
    let (id, seed) = read_key(need(m, "key")?)?;
    let input = PathBuf::from(need(m, "in")?);
    let body = fs::read(&input).map_err(|e| e.to_string())?;
    if manifest::parse(&body).is_none() {
        return Err("這不是更新清單".into());
    }
    let sig = signing::sign(&seed, &id, &body);
    let pubkey = (id.clone(), signing::public_key(&seed));
    if !sign::verify(&body, &sig, &[pubkey]) {
        return Err("簽完自己驗不過".into());
    }
    let out = input.with_file_name(manifest::SIGNATURE_NAME);
    fs::write(&out, sig).map_err(|e| e.to_string())?;
    println!("{}", out.display());
    Ok(())
}

fn verify_cmd(m: &HashMap<String, String>) -> Result<(), String> {
    let input = PathBuf::from(need(m, "in")?);
    let body = fs::read(&input).map_err(|e| e.to_string())?;
    let sig = fs::read_to_string(input.with_file_name(manifest::SIGNATURE_NAME)).map_err(|e| e.to_string())?;
    let mut keys = sign::trusted_keys(&[]);
    if let Some(p) = m.get("public") {
        let (id, hex) = p.split_once(':').ok_or("--public 格式是 <id>:<hex>")?;
        keys.push((id.into(), sign::unhex::<32>(hex).ok_or("公鑰格式不對")?));
    }
    if sign::verify(&body, &sig, &keys) {
        println!("簽名正確");
        Ok(())
    } else {
        Err("簽名不對".into())
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = args.split_first().ok_or("用法見原始碼開頭說明")?;
    let (m, names) = opts(rest)?;
    match cmd.as_str() {
        "keygen" => keygen(&m),
        "manifest" => write_manifest(&m, &names),
        "sign" => sign_cmd(&m),
        "verify" => verify_cmd(&m),
        "public" => {
            let (id, seed) = read_key(need(&m, "key")?)?;
            println!("{id} {}", sign::hex(&signing::public_key(&seed)));
            Ok(())
        }
        other => Err(format!("不認得的指令：{other}")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
