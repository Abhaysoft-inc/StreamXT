use std::env;

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub port: u16,
    pub client_url: String,
    pub api_url: String,
    pub stream_ticket_secret: String,
    pub internal_worker_secret: String,
    pub max_concurrent_streams: usize,
    pub max_backpressure_bytes: usize,
    pub ffmpeg_path: String,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
        let _ = dotenvy::dotenv();

        let port = env::var("PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|p| *p > 0)
            .unwrap_or(3001);

        let client_url = env::var("CLIENT_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "http://localhost:3000".to_string());

        let api_url = env::var("API_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "http://localhost:4000".to_string());

        let stream_ticket_secret = env::var("STREAM_TICKET_SECRET").unwrap_or_default();
        if stream_ticket_secret.len() < 32 {
            return Err("STREAM_TICKET_SECRET must be at least 32 characters".to_string());
        }

        let internal_worker_secret = env::var("INTERNAL_WORKER_SECRET").unwrap_or_default();
        if internal_worker_secret.len() < 16 {
            return Err("INTERNAL_WORKER_SECRET must be at least 16 characters".to_string());
        }

        let max_concurrent_streams = env::var("MAX_CONCURRENT_STREAMS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(10);

        let max_backpressure_bytes = env::var("MAX_BACKPRESSURE_BYTES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(16 * 1024 * 1024);

        let ffmpeg_path = env::var("FFMPEG_PATH")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "ffmpeg".to_string());

        Ok(Self {
            port,
            client_url,
            api_url,
            stream_ticket_secret,
            internal_worker_secret,
            max_concurrent_streams,
            max_backpressure_bytes,
            ffmpeg_path,
        })
    }
}
