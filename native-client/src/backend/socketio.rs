//! A minimal Socket.IO v5 / Engine.IO v4 client over a raw WebSocket: just what the ingest
//! protocol needs (auth handshake, events in both directions, binary events, heartbeats).
//!
//! Owning the socket directly matters here: media and heartbeats share one connection, and
//! heartbeat replies must not queue behind megabytes of video on a slow uplink, or the server
//! drops the connection exactly when the network is struggling. The writer task always sends
//! control frames first.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug)]
pub enum Incoming {
    Event(String, Value),
    /// The connection is gone (network error, server close, or namespace disconnect).
    Closed(String),
}

enum Outgoing {
    Text(String),
    Binary { header: String, data: Bytes, sent: Option<oneshot::Sender<()>> },
}

/// Sending half; cheap to clone.
#[derive(Clone)]
pub struct Sender {
    control: mpsc::UnboundedSender<Outgoing>,
    data: mpsc::Sender<Outgoing>,
    /// `""` for the default namespace, else `"/name,"` (Socket.IO's packet prefix).
    ns: String,
}

impl Sender {
    pub fn emit(&self, event: &str, payload: Option<Value>) -> Result<()> {
        let body = match payload {
            Some(p) => serde_json::to_string(&(event, p))?,
            None => serde_json::to_string(&[event])?,
        };
        self.control.send(Outgoing::Text(format!("42{}{body}", self.ns))).map_err(|_| anyhow!("socket closed"))
    }

    /// Sends `bytes` as a binary event and waits until the WebSocket has written it, so the
    /// caller feels the uplink's real speed (that is the congestion signal).
    pub async fn emit_binary(&self, event: &str, data: Bytes) -> Result<()> {
        let header = format!(
            "451-{}{}",
            self.ns,
            serde_json::to_string(&(event, serde_json::json!({ "_placeholder": true, "num": 0 })))?
        );
        let (tx, rx) = oneshot::channel();
        self.data
            .send(Outgoing::Binary { header, data, sent: Some(tx) })
            .await
            .map_err(|_| anyhow!("socket closed"))?;
        rx.await.map_err(|_| anyhow!("socket closed"))
    }
}

/// `http(s)://host:port` → `ws(s)://host:port/socket.io/?EIO=4&transport=websocket`.
fn ws_url(base: &str) -> Result<String> {
    let mut url = url::Url::parse(base.trim_end_matches('/')).context("invalid ingest URL")?;
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => bail!("unsupported ingest URL scheme {other}"),
    };
    url.set_scheme(scheme).map_err(|_| anyhow!("invalid ingest URL"))?;
    url.set_path("/socket.io/");
    url.set_query(Some("EIO=4&transport=websocket"));
    Ok(url.to_string())
}

/// Connects to the default namespace with `auth` and waits for the server to accept it.
pub async fn connect(base: &str, auth: Value) -> Result<(Sender, mpsc::UnboundedReceiver<Incoming>)> {
    connect_ns(base, "/", auth).await
}

/// Connects to namespace `ns` (e.g. `/p2p`) with `auth`.
pub async fn connect_ns(base: &str, ns: &str, auth: Value) -> Result<(Sender, mpsc::UnboundedReceiver<Incoming>)> {
    let ns_prefix = if ns.is_empty() || ns == "/" { String::new() } else { format!("{ns},") };
    let url = ws_url(base)?;
    let (ws, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(&url))
        .await
        .map_err(|_| anyhow!("timed out connecting to {base}"))?
        .with_context(|| format!("connecting to {base}"))?;
    let (mut sink, mut stream) = ws.split();

    // Engine.IO open packet: 0{"sid":..,"pingInterval":..,"pingTimeout":..}
    let open = next_text(&mut stream).await?;
    if !open.starts_with('0') {
        bail!("unexpected Engine.IO handshake: {open}");
    }

    sink.send(Message::text(format!("40{ns_prefix}{}", serde_json::to_string(&auth)?))).await?;
    loop {
        let msg = next_text(&mut stream).await?;
        if msg == "2" {
            sink.send(Message::text("3")).await?;
        } else if msg.starts_with(&format!("40{ns_prefix}")) {
            break;
        } else if let Some(err) = msg.strip_prefix("44") {
            let err = err.strip_prefix(&ns_prefix).unwrap_or(err);
            let reason = serde_json::from_str::<Value>(err)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| err.to_string());
            bail!("server refused the connection: {reason}");
        }
    }

    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Outgoing>();
    let (data_tx, mut data_rx) = mpsc::channel::<Outgoing>(2);
    let (in_tx, in_rx) = mpsc::unbounded_channel::<Incoming>();

    // Writer: control frames always jump the media queue.
    let in_tx_w = in_tx.clone();
    tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                biased;
                m = control_rx.recv() => m,
                m = data_rx.recv() => m,
            };
            let Some(out) = next else { break };
            let result = match out {
                Outgoing::Text(t) => sink.send(Message::text(t)).await,
                Outgoing::Binary { header, data, sent } => {
                    // Placeholder packet and its attachment must be adjacent.
                    let r = match sink.feed(Message::text(header)).await {
                        Ok(()) => sink.send(Message::binary(data)).await,
                        Err(e) => Err(e),
                    };
                    if let Some(s) = sent {
                        let _ = s.send(());
                    }
                    r
                }
            };
            if let Err(e) = result {
                let _ = in_tx_w.send(Incoming::Closed(format!("send failed: {e}")));
                break;
            }
        }
        let _ = sink.close().await;
    });

    // Reader: heartbeats and events.
    let control_r = control_tx.clone();
    let ns_r = ns_prefix.clone();
    tokio::spawn(async move {
        let reason = loop {
            match stream.next().await {
                Some(Ok(Message::Text(t))) => {
                    let t = t.as_str();
                    match t.as_bytes().first() {
                        Some(b'2') if t.len() == 1 => {
                            let _ = control_r.send(Outgoing::Text("3".into()));
                        }
                        Some(b'1') => break "server closed the connection".to_string(),
                        Some(b'4') => {
                            if let Some(rest) = t.strip_prefix("42") {
                                let Some(rest) = rest.strip_prefix(ns_r.as_str()) else { continue };
                                let json = rest.trim_start_matches(|c: char| c.is_ascii_digit());
                                if let Ok(Value::Array(mut arr)) = serde_json::from_str::<Value>(json)
                                    && !arr.is_empty()
                                    && let Value::String(name) = arr.remove(0)
                                {
                                    let payload = arr.into_iter().next().unwrap_or(Value::Null);
                                    let _ = in_tx.send(Incoming::Event(name, payload));
                                }
                            } else if t.strip_prefix("41").is_some_and(|r| r.starts_with(ns_r.as_str())) {
                                break "server disconnected this client".to_string();
                            }
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    break frame.map(|f| f.reason.to_string()).unwrap_or_else(|| "closed".into());
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => break e.to_string(),
                None => break "connection ended".to_string(),
            }
        };
        let _ = in_tx.send(Incoming::Closed(reason));
    });

    Ok((Sender { control: control_tx, data: data_tx, ns: ns_prefix }, in_rx))
}

async fn next_text<S>(stream: &mut S) -> Result<String>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
            Err(_) => bail!("server did not answer the handshake"),
            Ok(None) => bail!("connection closed during handshake"),
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(Some(Ok(Message::Text(t)))) => return Ok(t.to_string()),
            Ok(Some(Ok(Message::Close(_)))) => bail!("connection closed during handshake"),
            Ok(Some(Ok(_))) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ws_url;

    #[test]
    fn builds_engine_io_url() {
        assert_eq!(
            ws_url("http://localhost:3001/").unwrap(),
            "ws://localhost:3001/socket.io/?EIO=4&transport=websocket"
        );
        assert_eq!(
            ws_url("https://ingest.example.com").unwrap(),
            "wss://ingest.example.com/socket.io/?EIO=4&transport=websocket"
        );
    }
}
