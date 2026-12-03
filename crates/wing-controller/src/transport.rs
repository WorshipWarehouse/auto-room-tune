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
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwing::{NodeType as LwNodeType, WingConsole, WingNodeData, WingNodeDef, WingResponse};
use serde::{Deserialize, Serialize};

use crate::WingError;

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

pub struct LibwingTransport {
    session: Option<LiveSession>,
}

impl Default for LibwingTransport {
    fn default() -> Self {
        Self { session: None }
    }
}

impl LibwingTransport {
    pub fn new() -> Self {
        Self::default()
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
        Ok(())
    }

    fn disconnect(&mut self) {
        self.session.take();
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
}
