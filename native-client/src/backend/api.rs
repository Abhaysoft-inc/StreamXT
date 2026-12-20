//! The StreamXT API: sign in and create stream sessions.
//!
//! The API sets its tokens as cookies (built for the browser), so they are read out of
//! `Set-Cookie` here and sent back as a Bearer token / refresh cookie.

use anyhow::{Context, Result, anyhow, bail};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::backend::Credentials;
use crate::model::Quality;

const ACCESS_COOKIE: &str = "streamxt_access";
const REFRESH_COOKIE: &str = "streamxt_refresh";

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("StreamXT-Native/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("http client")
}

fn api_base(api_url: &str) -> String {
    format!("{}/api/v1", api_url.trim_end_matches('/'))
}

fn cookie(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers().get_all(reqwest::header::SET_COOKIE).iter().find_map(|v| {
        let s = v.to_str().ok()?;
        let (k, rest) = s.split_once('=')?;
        (k.trim() == name).then(|| rest.split(';').next().unwrap_or("").to_string())
    })
}

async fn error_message(resp: reqwest::Response) -> String {
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    body.pointer("/error/message")
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("request failed ({status})"))
}

pub async fn login(api_url: &str, email: &str, password: &str) -> Result<Credentials> {
    let resp = http()
        .post(format!("{}/auth/signin/password", api_base(api_url)))
        .json(&json!({ "email": email, "password": password }))
        .send()
        .await
        .with_context(|| format!("could not reach {api_url}"))?;
    if !resp.status().is_success() {
        bail!(error_message(resp).await);
    }
    let access_token = cookie(&resp, ACCESS_COOKIE).ok_or_else(|| anyhow!("sign-in returned no access token"))?;
    let refresh_token = cookie(&resp, REFRESH_COOKIE).ok_or_else(|| anyhow!("sign-in returned no refresh token"))?;
    Ok(Credentials { api_url: api_url.to_string(), email: email.to_string(), access_token, refresh_token })
}

async fn refresh(creds: &mut Credentials) -> Result<()> {
    let resp = http()
        .post(format!("{}/auth/refresh", api_base(&creds.api_url)))
        .header(reqwest::header::COOKIE, format!("{REFRESH_COOKIE}={}", creds.refresh_token))
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!("Your session expired. Please log in again.");
    }
    if let Some(a) = cookie(&resp, ACCESS_COOKIE) {
        creds.access_token = a;
    }
    if let Some(r) = cookie(&resp, REFRESH_COOKIE) {
        creds.refresh_token = r;
    }
    let _ = creds.save();
    Ok(())
}

pub async fn sign_out(creds: &Credentials) {
    let _ = http()
        .post(format!("{}/auth/signout", api_base(&creds.api_url)))
        .header(reqwest::header::COOKIE, format!("{REFRESH_COOKIE}={}", creds.refresh_token))
        .send()
        .await;
}

/// Where a stream goes, as the API expects it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Target {
    pub destination: String, // "youtube" | "custom_rtmp"
    #[serde(rename = "streamKey")]
    pub stream_key: String,
    #[serde(rename = "rtmpUrl", skip_serializing_if = "Option::is_none")]
    pub rtmp_url: Option<String>,
}

impl Target {
    /// `youtube:KEY` or `rtmp(s)://server/app/KEY`.
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if let Some(key) = s.strip_prefix("youtube:") {
            return Ok(Self { destination: "youtube".into(), stream_key: key.trim().into(), rtmp_url: None });
        }
        if s.starts_with("rtmp://") || s.starts_with("rtmps://") {
            let (server, key) =
                s.trim_end_matches('/').rsplit_once('/').ok_or_else(|| anyhow!("missing stream key"))?;
            if server.ends_with(':') || server.ends_with('/') || key.is_empty() {
                bail!("expected rtmp://server/app/STREAM_KEY");
            }
            return Ok(Self {
                destination: "custom_rtmp".into(),
                stream_key: key.into(),
                rtmp_url: Some(server.into()),
            });
        }
        bail!("target must be youtube:KEY or rtmp://server/app/KEY")
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamSession {
    pub session_id: String,
    pub ingest_url: String,
    pub ticket: String,
    pub target_count: usize,
}

pub async fn create_session(
    creds: &mut Credentials,
    targets: &[Target],
    quality: Quality,
    title: Option<&str>,
) -> Result<StreamSession> {
    let body = json!({
        "targets": targets,
        "mode": "native",
        "quality": quality.as_str(),
        "title": title,
    });
    for attempt in 0..2 {
        let resp = http()
            .post(format!("{}/streams/sessions", api_base(&creds.api_url)))
            .bearer_auth(&creds.access_token)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("could not reach {}", creds.api_url))?;
        if resp.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
            refresh(creds).await?;
            continue;
        }
        if !resp.status().is_success() {
            bail!(error_message(resp).await);
        }
        let v: Value = resp.json().await?;
        return serde_json::from_value(v.get("data").cloned().unwrap_or(Value::Null))
            .context("unexpected session response");
    }
    unreachable!("loop returns or retries once")
}

#[cfg(test)]
mod tests {
    use super::Target;

    #[test]
    fn parses_targets() {
        let y = Target::parse("youtube:abcd-1234").unwrap();
        assert_eq!((y.destination.as_str(), y.stream_key.as_str()), ("youtube", "abcd-1234"));
        let c = Target::parse("rtmp://live.twitch.tv/app/live_123").unwrap();
        assert_eq!(c.rtmp_url.as_deref(), Some("rtmp://live.twitch.tv/app"));
        assert_eq!(c.stream_key, "live_123");
        assert!(Target::parse("rtmp://host").is_err());
        assert!(Target::parse("twitch").is_err());
    }
}
