use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamQuality {
    P720_30,
    P720_60,
    P1080_30,
}

impl StreamQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::P720_30 => "720p30",
            Self::P720_60 => "720p60",
            Self::P1080_30 => "1080p30",
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Self::P720_60 => 60,
            Self::P720_30 | Self::P1080_30 => 30,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    Cloud,
    Browser,
    /// Native desktop client: pushes ready-to-air H.264/AAC FLV, server only remuxes (`-c copy`).
    Native,
}

impl StreamMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Browser => "browser",
            Self::Native => "native",
        }
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct StreamTicketClaims {
    pub session_id: String,
    pub user_id: String,
    pub destination: String,
    pub mode: StreamMode,
    pub room_id: Option<String>,
    pub quality: StreamQuality,
    pub rtmp_targets: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTicketPayload {
    session_id: Option<String>,
    user_id: Option<String>,
    destination: Option<String>,
    mode: Option<String>,
    room_id: Option<String>,
    quality: Option<String>,
    rtmp_targets: Option<Vec<String>>,
    rtmp_target: Option<String>,
    exp: Option<u64>,
}

/// Verifies the signature and claims but reports expiry instead of rejecting it, so a
/// client can re-attach to a session that is still live after its ticket aged out.
/// Returns `(claims, expired)`.
pub fn verify_stream_ticket_allow_expired(
    token: &str,
    secret: &str,
) -> Result<(StreamTicketClaims, bool), String> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = false;
    validation.required_spec_claims.clear();

    let key = DecodingKey::from_secret(secret.as_bytes())
        .map_err(|e| format!("Invalid stream ticket secret: {e}"))?;
    let decoded = decode::<RawTicketPayload>(token, &key, &validation)
        .map_err(|e| format!("Invalid stream ticket: {e}"))?;

    let payload = decoded.claims;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let expired = payload.exp.is_some_and(|exp| exp <= now);
    let session_id = payload
        .session_id
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Invalid stream ticket claims: missing sessionId".to_string())?;
    let user_id = payload
        .user_id
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Invalid stream ticket claims: missing userId".to_string())?;

    let mut rtmp_targets = Vec::new();
    if let Some(list) = payload.rtmp_targets {
        for item in list {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                rtmp_targets.push(trimmed.to_string());
            }
        }
    } else if let Some(single) = payload.rtmp_target {
        let trimmed = single.trim();
        if !trimmed.is_empty() {
            rtmp_targets.push(trimmed.to_string());
        }
    }

    if rtmp_targets.is_empty() {
        return Err("No RTMP targets in stream ticket".to_string());
    }

    let quality = match payload.quality.as_deref() {
        Some("1080p30") => StreamQuality::P1080_30,
        Some("720p60") => StreamQuality::P720_60,
        _ => StreamQuality::P720_30,
    };

    let mode = match payload.mode.as_deref() {
        Some("browser") => StreamMode::Browser,
        Some("native") => StreamMode::Native,
        _ => StreamMode::Cloud,
    };

    let claims = StreamTicketClaims {
        session_id,
        user_id,
        destination: payload.destination.unwrap_or_else(|| "youtube".to_string()),
        mode,
        room_id: payload.room_id.filter(|r| !r.trim().is_empty()),
        quality,
        rtmp_targets,
    };
    Ok((claims, expired))
}
