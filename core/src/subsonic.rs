//! Minimal Subsonic/OpenSubsonic client (Navidrome).

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const API_VERSION: &str = "1.16.1";
const CLIENT: &str = "blackbird";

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

    /// The original file (`kbps` None), or the server's MP3 transcode at that bitrate.
    pub fn stream_url_at(&self, id: &str, kbps: Option<u32>) -> String {
        match kbps {
            None => self.url("stream", &[("id".into(), id.into()), ("format".into(), "raw".into())]),
            Some(k) => self.url("stream", &[("id".into(), id.into()), ("format".into(), "mp3".into()), ("maxBitRate".into(), k.to_string())]),
        }
    }

    pub fn cover_url(&self, id: &str, size: u32) -> String {
        self.url("getCoverArt", &[("id".into(), id.into()), ("size".into(), size.to_string())])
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
            .map_err(|e| {
                let e = anyhow::Error::new(e).context(format!("couldn't reach {}", self.session.url));
                crate::netstate::report_err(&e);
                e
            })?;
        crate::netstate::report_ok();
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

    /// Like `get`, but sends the parameters as a form body (OpenSubsonic `formPost`), for
    /// values too long for a URL.
    pub async fn post(&self, endpoint: &str, params: &[(String, String)]) -> anyhow::Result<Value> {
        let mut form: Vec<(String, String)> = self.auth().iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        form.extend(params.iter().cloned());
        let resp = self
            .http
            .post(format!("{}/rest/{}", self.session.url, endpoint))
            .form(&form)
            .send()
            .await
            .with_context(|| format!("couldn't reach {}", self.session.url))?;
        let status = resp.status();
        let mut v: Value = resp.json().await.with_context(|| format!("bad response from server ({status})"))?;
        let r = v.get_mut("subsonic-response").map(Value::take).ok_or_else(|| anyhow!("not a Subsonic server"))?;
        if r.get("status").and_then(Value::as_str) != Some("ok") {
            bail!("{}", r.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed"));
        }
        Ok(r)
    }

    pub async fn ping(&self) -> anyhow::Result<()> {
        self.get("ping", &[]).await.map(|_| ())
    }
}
