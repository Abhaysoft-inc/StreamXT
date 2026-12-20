//! WebRTC plumbing: the codecs we offer and how a peer connection is built.

use anyhow::Result;
use webrtc::api::APIBuilder;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MIME_TYPE_H264, MIME_TYPE_OPUS, MediaEngine};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::rtp_transceiver::RTCPFeedback;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType};

pub(super) fn h264() -> RTCRtpCodecCapability {
    let fb = |typ: &str, parameter: &str| RTCPFeedback { typ: typ.into(), parameter: parameter.into() };
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_H264.to_owned(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".into(),
        rtcp_feedback: vec![fb("goog-remb", ""), fb("ccm", "fir"), fb("nack", ""), fb("nack", "pli")],
    }
}

pub(super) fn opus() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        rtcp_feedback: vec![],
    }
}

pub(super) async fn new_peer_connection() -> Result<RTCPeerConnection> {
    crate::install_crypto();
    // H.264 + Opus only: every browser has both, and H.264 decodes cheaply everywhere.
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters { capability: h264(), payload_type: 102, ..Default::default() },
        RTPCodecType::Video,
    )?;
    media.register_codec(
        RTCRtpCodecParameters { capability: opus(), payload_type: 111, ..Default::default() },
        RTPCodecType::Audio,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let mut settings = SettingEngine::default();
    settings.set_network_types(vec![NetworkType::Udp4]);
    settings.set_ip_filter(Box::new(|ip| match ip {
        std::net::IpAddr::V4(v4) => !v4.is_link_local(),
        std::net::IpAddr::V6(_) => false,
    }));
    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_setting_engine(settings)
        .build();
    let config = RTCConfiguration {
        ice_servers: vec![RTCIceServer {
            urls: vec!["stun:stun.l.google.com:19302".into(), "stun:stun1.l.google.com:19302".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    Ok(api.new_peer_connection(config).await?)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
    use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
    use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;

    use super::*;

    /// Our peer connection setup completes DTLS against a plain webrtc-rs answerer.
    /// (It once hung there: rustls had no crypto provider and the handshake task panicked.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loopback_call_connects() {
        let a = Arc::new(new_peer_connection().await.unwrap());
        let audio = Arc::new(TrackLocalStaticRTP::new(opus(), "audio".into(), "s".into()));
        let video = Arc::new(TrackLocalStaticRTP::new(h264(), "video".into(), "s".into()));
        a.add_track(audio).await.unwrap();
        a.add_track(video).await.unwrap();
        let b = Arc::new(new_peer_connection().await.unwrap());
        b.add_transceiver_from_kind(RTPCodecType::Audio, None).await.unwrap();
        b.add_transceiver_from_kind(RTPCodecType::Video, None).await.unwrap();

        let offer = a.create_offer(None).await.unwrap();
        let mut done = a.gathering_complete_promise().await;
        a.set_local_description(offer).await.unwrap();
        let _ = done.recv().await;
        let offer = a.local_description().await.unwrap();
        b.set_remote_description(offer).await.unwrap();
        let answer = b.create_answer(None).await.unwrap();
        let mut done = b.gathering_complete_promise().await;
        b.set_local_description(answer).await.unwrap();
        let _ = done.recv().await;
        let answer = b.local_description().await.unwrap();
        a.set_remote_description(answer).await.unwrap();
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if a.connection_state() == RTCPeerConnectionState::Connected {
                return;
            }
        }
        panic!("call never connected (a={}, b={})", a.connection_state(), b.connection_state());
    }
}
