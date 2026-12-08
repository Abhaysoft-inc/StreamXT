use reqwest::Client;
use serde::Serialize;
use tracing::warn;

use crate::config::AppConfig;

#[derive(Clone)]
pub struct StatusReporter {
    client: Client,
    api_url: String,
    worker_secret: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusReportBody<'a> {
    session_id: &'a str,
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_message: Option<&'a str>,
}

impl StatusReporter {
    pub fn new(config: &AppConfig) -> Self {
        Self {
            client: Client::new(),
            api_url: config.api_url.trim_end_matches('/').to_string(),
            worker_secret: config.internal_worker_secret.clone(),
        }
    }

    pub async fn report(
        &self,
        session_id: &str,
        status: &str,
        duration_seconds: Option<u64>,
        error_message: Option<&str>,
    ) {
        let url = format!("{}/api/v1/streams/internal/status", self.api_url);
        let body = StatusReportBody {
            session_id,
            status,
            duration_seconds,
            error_message,
        };

        if let Err(err) = self
            .client
            .post(&url)
            .header("x-worker-secret", &self.worker_secret)
            .json(&body)
            .send()
            .await
        {
            warn!("[worker] Failed to report status for {}: {}", session_id, err);
        }
    }
}
