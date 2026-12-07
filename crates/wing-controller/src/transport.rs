//! Console transport abstraction.
//!
//! `WingTransport` is deliberately low level: it deals in node ids, not WING
//! paths. The controller resolves paths (statically for ordinary properties,
//! dynamically for the loaded GEQ's children) and every test uses a mock.
//!
//! The live transport owns a reader thread because libwing's `read()` blocks
//! until the console sends something. Bounding each request matters: without
//! it, a console that is reachable but silent would block the WING worker
//! forever.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwing::{NodeType as LwNodeType, WingConsole, WingNodeData, WingNodeDef, WingResponse};
use serde::{Deserialize, Serialize};

use crate::WingError;

/// One WING RTA snapshot read over the native metering stream. The console
/// sends 120 one-twelfth-octave bands; values are signed 16-bit words scaled by
/// 128, not the /256 used by ordinary level meters.
#[derive(Clone, Debug, PartialEq)]
pub struct RtaFrame {
    pub bands_db: Vec<f64>,
    /// Selected input channel's pre-fader level in dB, when the meter group
    /// was requested alongside the spectrum.
    pub input_db: f64,
    pub seq: u64,
    /// WING input channel this subscription is measuring. A frame read just
    /// before a channel change must not be accepted as the new channel's data.
    pub channel: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Node,
    Float,
    Integer,
    String,
    Enum,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeValue {
    Float(f64),
    Integer(i32),
    Text(String),
}

impl NodeValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            NodeValue::Float(v) => Some(*v),
            NodeValue::Integer(v) => Some(*v as f64),
            NodeValue::Text(_) => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            NodeValue::Integer(v) => Some(*v),
            NodeValue::Float(v) => Some(*v as i32),
            NodeValue::Text(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            NodeValue::Text(v) => Some(v),
            _ => None,
        }
    }

    pub fn display(&self) -> String {
        match self {
            NodeValue::Float(v) => format!("{v:.2}"),
            NodeValue::Integer(v) => v.to_string(),
            NodeValue::Text(v) => v.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeDefInfo {
    pub id: i32,
    pub parent_id: i32,
    pub name: String,
    pub long_name: String,
    pub kind: NodeKind,
    pub read_only: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub steps: Option<i32>,
    pub items: Vec<String>,
}

impl NodeDefInfo {
    fn from_libwing(def: &WingNodeDef) -> Self {
        let kind = match def.node_type {
            LwNodeType::Node => NodeKind::Node,
            LwNodeType::LinearFloat
            | LwNodeType::LogarithmicFloat
            | LwNodeType::FaderLevel
            | LwNodeType::FloatEnum => NodeKind::Float,
            LwNodeType::Integer => NodeKind::Integer,
            LwNodeType::String => NodeKind::String,
            LwNodeType::StringEnum => NodeKind::Enum,
        };
        let (min, max) = match (def.min_float, def.max_float, def.min_int, def.max_int) {
            (Some(a), Some(b), _, _) => (Some(a as f64), Some(b as f64)),
            (_, _, Some(a), Some(b)) => (Some(a as f64), Some(b as f64)),
            _ => (None, None),
        };
        Self {
            id: def.id,
            parent_id: def.parent_id,
            name: def.name.clone(),
            long_name: def.long_name.clone(),
            kind,
            read_only: def.read_only,
            min,
            max,
            steps: def.steps,
            items: def
                .string_enum
                .as_ref()
                .map(|items| items.iter().map(|i| i.item.clone()).collect())
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredConsole {
    pub ip: String,
    pub name: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
}

pub trait WingTransport {
    fn scan(&mut self) -> Result<Vec<DiscoveredConsole>, WingError>;
    fn connect(&mut self, host: &str) -> Result<(), WingError>;
    fn disconnect(&mut self);
    fn is_connected(&self) -> bool;
    /// Static path lookup. `None` means libwing's property map does not know
    /// the path (which is expected for a dynamic FX model subtree).
    fn node_id(&self, path: &str) -> Option<i32>;
    fn read_definition(&mut self, id: i32) -> Result<NodeDefInfo, WingError>;
    fn read_children(&mut self, parent_id: i32) -> Result<Vec<NodeDefInfo>, WingError>;
    fn read_value(&mut self, id: i32) -> Result<NodeValue, WingError>;
    fn write_float(&mut self, id: i32, value: f64) -> Result<(), WingError>;
    fn write_string(&mut self, id: i32, value: &str) -> Result<(), WingError>;
    fn write_int(&mut self, id: i32, value: i32) -> Result<(), WingError>;
    /// Restart the RTA meter subscription for a WING input channel (1-based).
    fn set_rta_channel(&mut self, channel: u8) -> Result<(), WingError>;
    /// Latest RTA snapshot, if the console has sent one since the subscription
    /// started. This never blocks on the console.
    fn read_rta(&mut self) -> Result<RtaFrame, WingError>;
}

enum ReaderEvent {
    Response(WingResponse),
    Failed(String),
}

struct LiveSession {
    console: WingConsole,
    rx: Receiver<ReaderEvent>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl LiveSession {
    fn start(console: WingConsole) -> Self {
        let mut reader_console = console.clone();
        let (tx, rx): (Sender<ReaderEvent>, Receiver<ReaderEvent>) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let reader = std::thread::Builder::new()
            .name("wing-reader".into())
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    match reader_console.read() {
                        Ok(response) => {
                            if tx.send(ReaderEvent::Response(response)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(ReaderEvent::Failed(err.to_string()));
                            break;
                        }
                    }
                }
            })
            .ok();
        Self {
            console,
            rx,
            stop,
            reader,
        }
    }

    fn drain(&self) {
        while self.rx.try_recv().is_ok() {}
    }

    fn take_until<T>(
        &self,
        deadline: Instant,
        mut extract: impl FnMut(&WingResponse) -> Option<T>,
        until_end: bool,
    ) -> Result<T, WingError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(WingError::Timeout);
            }
            match self.rx.recv_timeout(remaining) {
                Ok(ReaderEvent::Response(response)) => {
                    if let Some(value) = extract(&response) {
                        return Ok(value);
                    }
                    if until_end && matches!(response, WingResponse::RequestEnd) {
                        return Err(WingError::NotFound);
                    }
                }
                Ok(ReaderEvent::Failed(message)) => {
                    return Err(WingError::Transport(message));
                }
                Err(RecvTimeoutError::Timeout) => return Err(WingError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(WingError::Transport("console reader stopped".into()))
                }
            }
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Do not join: the reader may be inside a blocking read for up to the
        // console's keep-alive period. It owns a socket clone and exits then.
        self.reader.take();
    }
}

struct RtaSubscription {
    latest: Arc<Mutex<Option<RtaFrame>>>,
    error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    _reader: Option<JoinHandle<()>>,
}

/// Decode one RTA subscription frame. The console sends 120 RTA words followed
/// by one ordinary channel-meter group; RTA words are scaled by 128, channel
/// levels by 256. A short frame is ignored rather than partially decoded.
fn decode_rta_frame(values: &[i16], seq: u64, channel: u8) -> Option<RtaFrame> {
    if values.len() < 128 {
        return None;
    }
    let bands_db = values[..120]
        .iter()
        .map(|v| *v as f64 / 128.0)
        .collect::<Vec<_>>();
    // The channel-meter group follows the RTA group. libwing's channel layout
    // (as used by wingmeters) puts input L/R at offsets 2 and 3 within the
    // eight-word group, so the first 120 RTA words are followed by two
    // padding/other words and then the two input levels.
    let input_db = (values[122] as f64 / 256.0).max(values[123] as f64 / 256.0);
    Some(RtaFrame {
        bands_db,
        input_db,
        seq,
        channel,
    })
}

impl RtaSubscription {
    fn start(host: String, channel: u8) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let latest_thread = latest.clone();
        let error_thread = error.clone();
        let stop_thread = stop.clone();
        let index = channel.saturating_sub(1).min(47);
        let reader = std::thread::Builder::new()
            .name("wing-rta".into())
            .spawn(move || {
                // Use a dedicated console connection for metering. In libwing
                // 1.0.6 every clone shares the control socket, and dropping a
                // clone shuts that socket down. If the meter subscription ran
                // on the control connection, a rejected subscription or a
                // failed meter read would close console control too, surfacing
                // as a broken pipe on the next liveness check.
                let mut console = match WingConsole::connect(Some(&host)) {
                    Ok(console) => console,
                    Err(e) => {
                        *error_thread.lock().unwrap() = Some(format!("meter connection: {e}"));
                        return;
                    }
                };
                if let Err(e) =
                    console.request_meter(&[libwing::Meter::Rta, libwing::Meter::Channel(index)])
                {
                    *error_thread.lock().unwrap() = Some(format!("meter subscription: {e}"));
                    return;
                }
                let mut seq = 0u64;
                while !stop_thread.load(Ordering::Relaxed) {
                    match console.read_meters() {
                        Ok((_id, values)) => {
                            let Some(frame) = decode_rta_frame(&values, seq + 1, channel) else {
                                continue;
                            };
                            seq += 1;
                            *latest_thread.lock().unwrap() = Some(frame);
                        }
                        Err(e) => {
                            *error_thread.lock().unwrap() = Some(e.to_string());
                            break;
                        }
                    }
                }
            })
            .ok();
        Self {
            latest,
            error,
            stop,
            _reader: reader,
        }
    }

    fn latest(&self) -> Result<RtaFrame, WingError> {
        if let Some(message) = self.error.lock().unwrap().clone() {
            return Err(WingError::Transport(format!("RTA stream: {message}")));
        }
        self.latest
            .lock()
            .unwrap()
            .clone()
            .ok_or(WingError::Timeout)
    }
}

impl Drop for RtaSubscription {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct LibwingTransport {
    session: Option<LiveSession>,
    rta: Option<RtaSubscription>,
    rta_channel: u8,
    host: Option<String>,
}

impl Default for LibwingTransport {
    fn default() -> Self {
        Self {
            session: None,
            rta: None,
            rta_channel: 1,
            host: None,
        }
    }
}

impl LibwingTransport {
    pub fn new() -> Self {
        Self {
            session: None,
            rta: None,
            rta_channel: 1,
            host: None,
        }
    }

    fn session(&mut self) -> Result<&mut LiveSession, WingError> {
        self.session.as_mut().ok_or(WingError::NotConnected)
    }
}

fn node_value(data: &WingNodeData) -> NodeValue {
    if data.has_string() {
        NodeValue::Text(data.get_string())
    } else if data.has_float() {
        NodeValue::Float(data.get_float() as f64)
    } else {
        NodeValue::Integer(data.get_int())
    }
}

impl WingTransport for LibwingTransport {
    fn scan(&mut self) -> Result<Vec<DiscoveredConsole>, WingError> {
        let devices = WingConsole::scan(true).map_err(|e| WingError::Transport(e.to_string()))?;
        Ok(devices
            .into_iter()
            .map(|d| DiscoveredConsole {
                ip: d.ip,
                name: d.name,
                model: d.model,
                serial: d.serial,
                firmware: d.firmware,
            })
            .collect())
    }

    fn connect(&mut self, host: &str) -> Result<(), WingError> {
        self.disconnect();
        let console = WingConsole::connect(Some(host)).map_err(|e| {
            WingError::Transport(format!("could not open a session with {host}: {e}"))
        })?;
        self.session = Some(LiveSession::start(console));
        self.host = Some(host.to_string());
        // The RTA subscription starts when the caller supplies its channel.
        // Opening it here would briefly subscribe the default channel, then
        // replace it with the configured one on the next command.
        Ok(())
    }

    fn disconnect(&mut self) {
        self.rta = None;
        self.session.take();
        self.host = None;
    }

    fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    fn node_id(&self, path: &str) -> Option<i32> {
        WingConsole::name_to_id(path)
    }

    fn read_definition(&mut self, id: i32) -> Result<NodeDefInfo, WingError> {
        let session = self.session()?;
        session.drain();
        session
            .console
            .request_node_definition(id)
            .map_err(|e| WingError::Transport(e.to_string()))?;
        let deadline = Instant::now() + Duration::from_secs(3);
        session
            .take_until(
                deadline,
                |response| match response {
                    WingResponse::NodeDef(def) if def.id == id => {
                        Some(NodeDefInfo::from_libwing(def))
                    }
                    _ => None,
                },
                true,
            )
            .map_err(|e| match e {
                WingError::NotFound => WingError::UnknownPath(id.to_string()),
                other => other,
            })
    }

    fn read_children(&mut self, parent_id: i32) -> Result<Vec<NodeDefInfo>, WingError> {
        let session = self.session()?;
        session.drain();
        session
            .console
            .request_node_definition(parent_id)
            .map_err(|e| WingError::Transport(e.to_string()))?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut out = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(WingError::Timeout);
            }
            match session.rx.recv_timeout(remaining) {
                Ok(ReaderEvent::Response(WingResponse::NodeDef(def)))
                    if def.parent_id == parent_id =>
                {
                    out.push(NodeDefInfo::from_libwing(&def));
                }
                Ok(ReaderEvent::Response(WingResponse::RequestEnd)) => return Ok(out),
                Ok(ReaderEvent::Response(_)) => {}
                Ok(ReaderEvent::Failed(message)) => return Err(WingError::Transport(message)),
                Err(RecvTimeoutError::Timeout) => return Err(WingError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(WingError::Transport("console reader stopped".into()))
                }
            }
        }
    }

    fn read_value(&mut self, id: i32) -> Result<NodeValue, WingError> {
        let session = self.session()?;
        session.drain();
        session
            .console
            .request_node_data(id)
            .map_err(|e| WingError::Transport(e.to_string()))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        session
            .take_until(
                deadline,
                |response| match response {
                    WingResponse::NodeData(rid, data) if *rid == id => Some(node_value(data)),
                    _ => None,
                },
                false,
            )
            .map_err(|e| match e {
                WingError::NotFound => WingError::UnknownPath(id.to_string()),
                other => other,
            })
    }

    fn write_float(&mut self, id: i32, value: f64) -> Result<(), WingError> {
        let session = self.session()?;
        session
            .console
            .set_float(id, value as f32)
            .map_err(|e| WingError::Transport(e.to_string()))
    }

    fn write_string(&mut self, id: i32, value: &str) -> Result<(), WingError> {
        let session = self.session()?;
        session
            .console
            .set_string(id, value)
            .map_err(|e| WingError::Transport(e.to_string()))
    }

    fn write_int(&mut self, id: i32, value: i32) -> Result<(), WingError> {
        let session = self.session()?;
        session
            .console
            .set_int(id, value)
            .map_err(|e| WingError::Transport(e.to_string()))
    }

    fn set_rta_channel(&mut self, channel: u8) -> Result<(), WingError> {
        let host = self.host.clone().ok_or(WingError::NotConnected)?;
        self.rta_channel = channel;
        self.rta = Some(RtaSubscription::start(host, channel));
        Ok(())
    }

    fn read_rta(&mut self) -> Result<RtaFrame, WingError> {
        self.rta.as_ref().ok_or(WingError::NotConnected)?.latest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_rta_words_and_channel_level() {
        let mut values = vec![0i16; 128];
        for (i, value) in values.iter_mut().take(120).enumerate() {
            *value = -7680 + i as i16; // -60 dB plus one raw step per band
        }
        values[120] = i16::MAX; // unrelated channel words must not become input level
        values[121] = i16::MAX;
        values[122] = -4096; // -16 dB at /256
        values[123] = -8192; // -32 dB
        let frame = decode_rta_frame(&values, 9, 7).expect("full frame decodes");
        assert_eq!(frame.seq, 9);
        assert_eq!(frame.channel, 7);
        assert_eq!(frame.bands_db.len(), 120);
        assert!((frame.bands_db[0] + 60.0).abs() < 1e-9);
        assert!((frame.input_db + 16.0).abs() < 1e-9);
    }

    #[test]
    fn ignores_short_rta_frames() {
        assert!(decode_rta_frame(&vec![0; 120], 1, 1).is_none());
        assert!(decode_rta_frame(&vec![0; 127], 1, 1).is_none());
    }
}
