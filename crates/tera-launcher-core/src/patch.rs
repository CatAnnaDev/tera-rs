use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

pub struct PatchFile {
    pub path: String,
    pub hash: String,
    pub size: u64,
    pub url: String,
}

#[derive(Default)]
pub struct Stats {
    pub downloaded_bytes: u64,
    pub files_done: usize,
    pub retries: usize,
    pub hash_failures: usize,
    pub seconds: f64,
}

pub struct Snapshot {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub files_done: usize,
    pub total_files: usize,
    pub current: String,
}

pub fn load_hashfile(url: &str) -> Result<Vec<PatchFile>, String> {
    let mut response = ureq::get(url)
        .call()
        .map_err(|error| format!("hashfile request failed: {error}"))?;
    let body = response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| format!("hashfile read failed: {error}"))?;
    let root: Value =
        serde_json::from_slice(&body).map_err(|error| format!("hashfile is not json: {error}"))?;
    let files = root
        .get("files")
        .and_then(Value::as_array)
        .ok_or("hashfile has no files array")?;
    let mut out = Vec::with_capacity(files.len());
    for entry in files {
        let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
        let hash = entry.get("hash").and_then(Value::as_str).unwrap_or("");
        let size = entry.get("size").and_then(Value::as_u64).unwrap_or(u64::MAX);
        let url = entry.get("url").and_then(Value::as_str).unwrap_or("");
        if !is_safe_relative_path(path) || !is_hex64(hash) || size == u64::MAX || url.is_empty() {
            return Err(format!("hashfile has a bad entry: {path}"));
        }
        out.push(PatchFile {
            path: path.to_string(),
            hash: hash.to_string(),
            size,
            url: url.to_string(),
        });
    }
    Ok(out)
}

struct Cache {
    path: PathBuf,
    entries: HashMap<String, (String, u64)>,
}

impl Cache {
    fn load(path: PathBuf) -> Self {
        let mut entries = HashMap::new();
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) {
                for (key, value) in map {
                    let hash = value.get("hash").and_then(Value::as_str);
                    let mtime = value.get("mtime").and_then(Value::as_u64);
                    if let (Some(hash), Some(mtime)) = (hash, mtime) {
                        entries.insert(key, (hash.to_string(), mtime));
                    }
                }
            }
        }
        Self { path, entries }
    }

    fn verified(&self, rel: &str, full: &Path, expected: &str) -> bool {
        match self.entries.get(rel) {
            Some((hash, mtime)) => hash == expected && *mtime == mtime_of(full),
            None => false,
        }
    }

    fn set(&mut self, rel: &str, full: &Path, hash: &str) {
        self.entries
            .insert(rel.to_string(), (hash.to_string(), mtime_of(full)));
    }

    fn save(&self) {
        let mut map = serde_json::Map::with_capacity(self.entries.len());
        for (key, (hash, mtime)) in &self.entries {
            let mut object = serde_json::Map::new();
            object.insert("hash".into(), Value::String(hash.clone()));
            object.insert("mtime".into(), Value::Number((*mtime).into()));
            map.insert(key.clone(), Value::Object(object));
        }
        let temporary = self.path.with_extension("json.tmp");
        if fs::write(&temporary, Value::Object(map).to_string()).is_ok() {
            let _ = fs::rename(&temporary, &self.path);
        }
    }
}

fn mtime_of(full: &Path) -> u64 {
    fs::metadata(full)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_secs())
        .unwrap_or(0)
}

fn plan<'a>(
    root: &Path,
    files: &'a [PatchFile],
    cache: &mut Cache,
    log: &dyn Fn(&str),
) -> (Vec<&'a PatchFile>, u64) {
    let mut pending = Vec::new();
    let mut bytes = 0u64;
    for (index, file) in files.iter().enumerate() {
        let full = root.join(rel_to_native(&file.path));
        let need = match fs::metadata(&full) {
            Ok(meta) if meta.len() == file.size => {
                !cache.verified(&file.path, &full, &file.hash)
                    && !verify_and_record(&full, &file.hash, &file.path, cache)
            }
            _ => true,
        };
        if need {
            pending.push(file);
            bytes += file.size;
        }
        if (index + 1) % 2000 == 0 {
            log(&format!("  verified {}/{}", index + 1, files.len()));
        }
    }
    (pending, bytes)
}

fn verify_and_record(full: &Path, expected: &str, rel: &str, cache: &mut Cache) -> bool {
    if hash_file(full).as_deref() == Some(expected) {
        cache.set(rel, full, expected);
        true
    } else {
        false
    }
}

pub fn run(
    root: &Path,
    hashfile_url: &str,
    threads: usize,
    log: &(dyn Fn(&str) + Sync),
    progress: &(dyn Fn(Snapshot) + Sync),
) -> Result<Stats, String> {
    log("loading hash-file ...");
    let files = load_hashfile(hashfile_url)?;
    log(&format!("hash-file: {} files", files.len()));

    let cache_dir = root.join(".launcher");
    fs::create_dir_all(&cache_dir).map_err(|error| format!("cannot create .launcher: {error}"))?;
    let mut cache = Cache::load(cache_dir.join("filecache.json"));

    log("verifying local files (slow on first run) ...");
    let (pending, total_bytes) = plan(root, &files, &mut cache, &|line| log(line));
    cache.save();
    let total_files = pending.len();
    log(&format!(
        "to download: {total_files} files, {}",
        human_bytes(total_bytes)
    ));
    if total_files == 0 {
        return Ok(Stats::default());
    }

    let started = Instant::now();
    let next = AtomicUsize::new(0);
    let done_files = AtomicUsize::new(0);
    let done_bytes = AtomicU64::new(0);
    let cache = Mutex::new(cache);
    let stats = Mutex::new(Stats::default());
    let worker_count = threads.clamp(1, 32).min(total_files);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let agent = ureq::agent();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= total_files {
                        break;
                    }
                    let file = pending[index];
                    let full = root.join(rel_to_native(&file.path));
                    progress(Snapshot {
                        downloaded_bytes: done_bytes.load(Ordering::Relaxed),
                        total_bytes,
                        files_done: done_files.load(Ordering::Relaxed),
                        total_files,
                        current: file.path.clone(),
                    });
                    match fetch_one(&agent, file, &full, &done_bytes) {
                        Ok(retried) => {
                            if let Ok(mut guard) = cache.lock() {
                                guard.set(&file.path, &full, &file.hash);
                            }
                            if retried {
                                if let Ok(mut guard) = stats.lock() {
                                    guard.retries += 1;
                                }
                            }
                        }
                        Err(message) => {
                            log(&format!("failed {}: {message}", file.path));
                            if let Ok(mut guard) = stats.lock() {
                                guard.hash_failures += 1;
                            }
                        }
                    }
                    done_files.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });

    let cache = cache.into_inner().map_err(|_| "cache lock poisoned")?;
    cache.save();
    let mut stats = stats.into_inner().map_err(|_| "stats lock poisoned")?;
    stats.downloaded_bytes = done_bytes.load(Ordering::Relaxed);
    stats.files_done = done_files.load(Ordering::Relaxed);
    stats.seconds = started.elapsed().as_secs_f64();
    Ok(stats)
}

fn fetch_one(
    agent: &ureq::Agent,
    file: &PatchFile,
    full: &Path,
    done_bytes: &AtomicU64,
) -> Result<bool, String> {
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("mkdir: {error}"))?;
    }
    let part = full.with_extension("part");
    let mut retried = false;
    for attempt in 0..2 {
        let resume = if attempt == 0 {
            fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0)
        } else {
            retried = true;
            let _ = fs::remove_file(&part);
            0
        };
        if resume > file.size {
            let _ = fs::remove_file(&part);
            continue;
        }
        if let Err(message) = download_range(agent, &file.url, &part, resume, done_bytes) {
            if attempt == 1 {
                return Err(message);
            }
            continue;
        }
        match hash_file(&part) {
            Some(ref digest) if digest == &file.hash => {
                fs::rename(&part, full).map_err(|error| format!("rename: {error}"))?;
                return Ok(retried);
            }
            _ => {
                let _ = fs::remove_file(&part);
            }
        }
    }
    Err("hash mismatch after retry".into())
}

fn download_range(
    agent: &ureq::Agent,
    url: &str,
    part: &Path,
    resume: u64,
    done_bytes: &AtomicU64,
) -> Result<(), String> {
    let mut request = agent.get(url);
    if resume > 0 {
        request = request.header("Range", &format!("bytes={resume}-"));
    }
    let mut response = request
        .call()
        .map_err(|error| format!("request failed: {error}"))?;
    let status = response.status().as_u16();
    let fresh = status == 200;
    if status != 200 && status != 206 {
        return Err(format!("http {status}"));
    }
    let mut sink = if fresh {
        File::create(part).map_err(|error| format!("create part: {error}"))?
    } else {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(part)
            .map_err(|error| format!("open part: {error}"))?
    };
    let mut reader = response.body_mut().as_reader();
    let mut buffer = [0u8; 131072];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("read: {error}"))?;
        if read == 0 {
            break;
        }
        sink.write_all(&buffer[..read])
            .map_err(|error| format!("write: {error}"))?;
        done_bytes.fetch_add(read as u64, Ordering::Relaxed);
    }
    Ok(())
}

fn hash_file(full: &Path) -> Option<String> {
    let mut file = File::open(full).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 131072];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn rel_to_native(rel: &str) -> PathBuf {
    rel.split('/').collect()
}

fn is_safe_relative_path(p: &str) -> bool {
    if p.is_empty() || p.len() > 400 {
        return false;
    }
    if p.contains('\\') || p.contains(':') || p.starts_with('/') || p.contains('\0') {
        return false;
    }
    p.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && !segment.ends_with(' ')
            && !segment.ends_with('.')
    })
}

fn is_hex64(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn human_bytes(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1}{}", units[unit])
}
