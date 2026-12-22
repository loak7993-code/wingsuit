//! Append-only, hash-chained audit trail. Every decision the agent makes is
//! written locally as one JSON line; 'wingsuit audit verify' re-computes the
//! chain so edits or deletions are visible.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use time::OffsetDateTime;

use crate::frame::{Frame, ImageFormat};

/// When screenshots of what the model saw are kept on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotPolicy {
    #[default]
    None,
    OnConfirm,
    Always,
}

enum State {
    Disabled,
    Open(std::sync::Arc<std::sync::Mutex<Open>>),
    /// For tests: a trail that cannot be written to.
    #[cfg_attr(not(test), allow(dead_code))]
    Broken,
}

#[cfg(test)]
impl Audit {
    pub fn broken() -> Self {
        Self {
            state: std::sync::Arc::new(State::Broken),
        }
    }
}

struct Open {
    dir: PathBuf,
    path: PathBuf,
    file: BufWriter<File>,
    seq: u64,
    prev: String,
    redact: Vec<Regex>,
    screenshots: ScreenshotPolicy,
}

/// The audit trail writer. Cheap to clone; every clone writes to the same file.
/// A disabled audit drops records without error.
#[derive(Clone)]
pub struct Audit {
    state: std::sync::Arc<State>,
}

impl Audit {
    pub fn disabled() -> Self {
        Self {
            state: std::sync::Arc::new(State::Disabled),
        }
    }

    pub fn open(dir: &Path, screenshots: ScreenshotPolicy, redact: Vec<Regex>) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let stamp = OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Iso8601::DEFAULT)
            .unwrap_or_else(|_| "session".into())
            .replace(':', "");
        let path = dir.join(format!("{stamp}.jsonl"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            state: std::sync::Arc::new(State::Open(std::sync::Arc::new(std::sync::Mutex::new(
                Open {
                    dir: dir.to_path_buf(),
                    path,
                    file: BufWriter::new(file),
                    seq: 0,
                    prev: "genesis".into(),
                    redact,
                    screenshots,
                },
            )))),
        })
    }

    pub fn is_enabled(&self) -> bool {
        matches!(*self.state, State::Open(_))
    }

    /// The file this audit writes to, when enabled.
    pub fn path(&self) -> Option<PathBuf> {
        match &*self.state {
            State::Open(o) => Some(o.lock().unwrap_or_else(|e| e.into_inner()).path.clone()),
            State::Disabled | State::Broken => None,
        }
    }

    pub fn screenshots(&self) -> ScreenshotPolicy {
        match &*self.state {
            State::Open(o) => o.lock().unwrap_or_else(|e| e.into_inner()).screenshots,
            State::Disabled | State::Broken => ScreenshotPolicy::None,
        }
    }

    /// Appends one record. Errors are returned so callers can decide to stop.
    pub fn record(&self, kind: &str, data: &impl Serialize) -> io::Result<()> {
        if matches!(&*self.state, State::Broken) {
            return Err(io::Error::other("the trail cannot be written (test)"));
        }
        let State::Open(open) = &*self.state else {
            return Ok(());
        };
        let mut o = open.lock().unwrap_or_else(|e| e.into_inner());
        let mut value = serde_json::to_value(data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        redact(&mut value, &o.redact);
        o.seq += 1;
        let ts = OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let payload =
            json!({ "seq": o.seq, "ts": ts, "kind": kind, "prev": o.prev, "data": value });
        let digest = sha2::Sha256::digest(payload.to_string().as_bytes());
        let hash = hex::encode(digest);
        let line = json!({ "seq": o.seq, "ts": ts, "kind": kind, "prev": o.prev, "data": value, "hash": hash });
        o.file.write_all(line.to_string().as_bytes())?;
        o.file.write_all(b"\n")?;
        o.file.flush()?;
        o.prev = hash;
        Ok(())
    }

    /// Saves a frame next to the trail when the screenshot policy asks for it.
    pub fn save_frame(&self, frame: &Frame, step: u32, reason: &str) -> Option<PathBuf> {
        let State::Open(o) = &*self.state else {
            return None;
        };
        let o = o.lock().unwrap_or_else(|e| e.into_inner());
        let keep = match o.screenshots {
            ScreenshotPolicy::Always => true,
            ScreenshotPolicy::OnConfirm => reason == "confirm",
            ScreenshotPolicy::None => false,
        };
        if !keep {
            return None;
        }
        let shots = o.dir.join("screenshots");
        fs::create_dir_all(&shots).ok()?;
        let path = shots.join(format!("step-{step:04}-{reason}.png"));
        let bytes = frame.encode(ImageFormat::Png, 0).ok()?;
        fs::write(&path, bytes).ok()?;
        Some(path)
    }
}

fn redact(value: &mut Value, rules: &[Regex]) {
    if rules.is_empty() {
        return;
    }
    match value {
        Value::String(s) => {
            for re in rules {
                *s = re.replace_all(s, "[REDACTED]").into_owned();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| redact(v, rules)),
        Value::Object(map) => map.values_mut().for_each(|v| redact(v, rules)),
        _ => {}
    }
}

/// Result of re-computing a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainReport {
    pub path: PathBuf,
    pub records: u64,
    /// Sequence number of the first record whose hash does not match.
    pub broken_at: Option<u64>,
    pub first_ts: Option<String>,
    pub last_ts: Option<String>,
}

impl ChainReport {
    pub fn is_intact(&self) -> bool {
        self.broken_at.is_none()
    }
}

/// Re-computes the hash chain of one trail file.
pub fn verify(path: &Path) -> io::Result<ChainReport> {
    let file = File::open(path)?;
    let mut report = ChainReport {
        path: path.to_path_buf(),
        records: 0,
        broken_at: None,
        first_ts: None,
        last_ts: None,
    };
    let mut prev = "genesis".to_string();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                report.broken_at.get_or_insert(n as u64 + 1);
                break;
            }
        };
        let reported_prev = v["prev"].as_str().unwrap_or_default().to_string();
        let payload = json!({ "seq": v["seq"], "ts": v["ts"], "kind": v["kind"], "prev": v["prev"], "data": v["data"] });
        let digest = hex::encode(sha2::Sha256::digest(payload.to_string().as_bytes()));
        if digest != v["hash"].as_str().unwrap_or_default() || reported_prev != prev {
            report
                .broken_at
                .get_or_insert(v["seq"].as_u64().unwrap_or(n as u64 + 1));
            break;
        }
        if report.first_ts.is_none() {
            report.first_ts = v["ts"].as_str().map(str::to_string);
        }
        report.last_ts = v["ts"].as_str().map(str::to_string);
        prev = digest;
        report.records += 1;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_verifies_and_detects_tampering() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let audit = Audit::open(
            dir.path(),
            ScreenshotPolicy::Always,
            vec![Regex::new("hunter2").unwrap()],
        )?;
        audit.record(
            "task_start",
            &serde_json::json!({ "request": "log in with hunter2" }),
        )?;
        audit.record("action", &serde_json::json!({ "do": "click" }))?;
        let path = audit.path().unwrap();
        let report = verify(&path)?;
        assert!(report.is_intact(), "{report:?}");
        assert_eq!(report.records, 2);
        let text = fs::read_to_string(&path)?;
        assert!(text.contains("[REDACTED]"), "secrets are masked: {text}");
        assert!(!text.contains("hunter2"));

        let edited = text.replace("\"do\":\"click\"", "\"do\":\"type\"");
        fs::write(&path, edited)?;
        let report = verify(&path)?;
        assert_eq!(report.broken_at, Some(2));

        let truncated: Vec<&str> = text.lines().take(1).collect();
        fs::write(&path, truncated.join("\n") + "\n")?;
        assert!(
            verify(&path)?.is_intact(),
            "a truncated but consistent prefix verifies; the record count shows the loss"
        );
        assert_eq!(verify(&path)?.records, 1);
        Ok(())
    }

    #[test]
    fn disabled_audit_is_silent() {
        let audit = Audit::disabled();
        assert!(audit.record("x", &1).is_ok());
        assert!(!audit.is_enabled());
    }

    #[test]
    fn screenshots_follow_policy() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let frame = Frame::blank(8, 8, [1, 2, 3], 1);
        let audit = Audit::open(dir.path(), ScreenshotPolicy::OnConfirm, vec![])?;
        assert!(audit.save_frame(&frame, 1, "model").is_none());
        assert!(audit.save_frame(&frame, 1, "confirm").is_some());
        Ok(())
    }
}
