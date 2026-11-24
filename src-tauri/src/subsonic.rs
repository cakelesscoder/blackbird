//! Minimal Subsonic/OpenSubsonic client (Navidrome).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const API_VERSION: &str = "1.16.1";
const CLIENT: &str = "deckdrome";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub url: String,
    pub user: String,
    pub token: String,
    pub salt: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone)]
pub struct Subsonic {
    http: reqwest::Client,
    pub session: Session,
}

pub fn normalize_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("http://{u}")
    }
}

impl Subsonic {
    pub fn new(session: Session) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        Self { http, session }
    }

    pub fn from_password(url: &str, user: &str, password: &str) -> Self {
        let salt: String = {
            use rand::Rng;
            let mut r = rand::thread_rng();
            (0..12).map(|_| format!("{:x}", r.gen_range(0..16))).collect()
        };
        let token = format!("{:x}", md5::compute(format!("{password}{salt}")));
        Self::new(Session { url: normalize_url(url), user: user.into(), token, salt, name: None })
    }

    fn auth(&self) -> [(&'static str, &str); 6] {
        [
            ("u", &self.session.user),
            ("t", &self.session.token),
            ("s", &self.session.salt),
            ("v", API_VERSION),
            ("c", CLIENT),
            ("f", "json"),
        ]
    }

    pub fn url(&self, endpoint: &str, params: &[(String, String)]) -> String {
        let base = format!("{}/rest/{}", self.session.url, endpoint);
        let mut u = reqwest::Url::parse(&base).expect("valid server url");
        {
            let mut q = u.query_pairs_mut();
            for (k, v) in self.auth() {
                q.append_pair(k, v);
            }
            for (k, v) in params {
                q.append_pair(k, v);
            }
        }
        u.into()
    }

    pub fn stream_url(&self, id: &str) -> String {
        self.url("stream", &[("id".into(), id.into()), ("format".into(), "raw".into())])
    }

    pub fn download_url(&self, id: &str) -> String {
        self.url("download", &[("id".into(), id.into())])
    }

    pub async fn get(&self, endpoint: &str, params: &[(String, String)]) -> anyhow::Result<Value> {
        let resp = self
            .http
            .get(self.url(endpoint, params))
            .send()
            .await
            .with_context(|| format!("couldn't reach {}", self.session.url))?;
        let status = resp.status();
        let mut v: Value = resp.json().await.with_context(|| format!("bad response from server ({status})"))?;
        let r = v
            .get_mut("subsonic-response")
            .map(Value::take)
            .ok_or_else(|| anyhow!("not a Subsonic server"))?;
        if r.get("status").and_then(Value::as_str) != Some("ok") {
            let msg = r
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            bail!("{msg}");
        }
        Ok(r)
    }

    pub async fn ping(&self) -> anyhow::Result<()> {
        self.get("ping", &[]).await.map(|_| ())
    }
}

/// Pull the first Navidrome/Subsonic server out of Feishin's localStorage.
/// Feishin keeps `u=..&s=..&t=..` token credentials, which are exactly what we need.
pub fn import_feishin() -> anyhow::Result<Session> {
    let dir = dirs::config_dir()
        .ok_or_else(|| anyhow!("no config dir"))?
        .join("feishin/Local Storage/leveldb");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("Feishin data not found at {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("ldb" | "log")))
        .collect();
    // Newest data last so it wins.
    files.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let mut found: Option<Session> = None;
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else { continue };
        // localStorage values are stored as (mostly) plain bytes; scan for server objects.
        let text = String::from_utf8_lossy(&bytes);
        let mut rest: &str = &text;
        while let Some(i) = rest.find("\"credential\":\"") {
            let chunk = &rest[i..];
            let end = chunk.find('}').unwrap_or(chunk.len());
            let obj = &chunk[..end];
            if let Some(s) = parse_feishin_server(obj) {
                found = Some(s);
            }
            rest = &chunk[14..];
        }
    }
    found.ok_or_else(|| anyhow!("no saved Feishin server with a token found"))
}

fn field<'a>(obj: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":\"");
    let i = obj.find(&pat)? + pat.len();
    let j = obj[i..].find('"')?;
    Some(&obj[i..i + j])
}

fn parse_feishin_server(obj: &str) -> Option<Session> {
    let cred = field(obj, "credential")?;
    let url = field(obj, "url")?;
    let mut user = None;
    let mut salt = None;
    let mut token = None;
    for kv in cred.split('&') {
        match kv.split_once('=') {
            Some(("u", v)) => user = Some(v.to_string()),
            Some(("s", v)) => salt = Some(v.to_string()),
            Some(("t", v)) => token = Some(v.to_string()),
            _ => {}
        }
    }
    let user = field(obj, "username").map(str::to_string).or(user)?;
    Some(Session {
        url: normalize_url(url),
        user,
        token: token?,
        salt: salt?,
        name: field(obj, "name").map(str::to_string),
    })
}
