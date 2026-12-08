//! Safe, read-only-first Behringer WING access.
//!
//! Protocol facts used here come from the WING Remote Protocols document and
//! libwing's property map (firmware 3.0.x). Two consequences shape the design:
//!
//! * The console's property tree is dynamic. libwing's bundled map was captured
//!   with no FX model loaded, so it knows `/fx/1/mdl` but not the GEQ band
//!   parameters. The controller discovers the *actual* children of the loaded
//!   FX slot with `request_node_definition` (a read-only request) and maps the
//!   band names it finds. It never guesses ids and never rewrites the model to
//!   make properties appear.
//! * Writes are gated. Nothing in this crate changes the console until the
//!   caller calls `set_writes_enabled(true)` after an explicit confirmation.
//!   Applying a GEQ also verifies the insert assignment first, reads the
//!   current state for rollback, verifies every band read-back, and restores
//!   the previous values if a write cannot be confirmed.

mod transport;

pub use transport::{
    DiscoveredConsole, LibwingTransport, NodeDefInfo, NodeKind, NodeValue, RtaFrame, WingTransport,
};

#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use geq::{
    band_label, quantize_gain, quantize_gain_for, GeqState, GeqType, BAND_COUNT, BAND_PARAMS,
    GAIN_STEP_DB, MAX_GAIN_DB, MIN_GAIN_DB, PIA_BAND_COUNT, PIA_BAND_INDICES, PIA_BAND_PARAMS,
};
use serde::{Deserialize, Serialize};

/// The WING Compact exposes 40 channels; a full WING can expose 48. Probe the
/// larger number and skip strips the property map does not know.
pub const CHANNEL_PROBE_MAX: u8 = 48;
pub const FX_SLOT_COUNT: u8 = 16;
const READ_TOLERANCE_DB: f64 = 0.13;
/// One step of the console's preamp-gain grid. The WING snaps a half-decibel
/// request to its own resolution and reports the value it actually holds
/// (39.5 dB was read back as 40.0 dB), so a gain write is verified to within
/// one step and the read-back value is what callers use.
pub const INPUT_GAIN_TOLERANCE_DB: f64 = 0.51;

#[derive(Debug, thiserror::Error)]
pub enum WingError {
    #[error("not connected to a WING")]
    NotConnected,
    #[error("console transport error: {0}")]
    Transport(String),
    #[error("the console did not answer in time")]
    Timeout,
    #[error("the console does not expose {0}")]
    UnknownPath(String),
    #[error("the requested node was not found")]
    NotFound,
    #[error("writes are disabled; confirm the change before enabling them")]
    WritesDisabled,
    #[error("{destination} does not have {point} insert set to FX{slot}")]
    InsertNotAssigned {
        destination: String,
        point: InsertPoint,
        slot: u8,
    },
    #[error("{destination} has its {point} insert bypassed")]
    InsertBypassed {
        destination: String,
        point: InsertPoint,
    },
    #[error("FX{slot} is not a WING 31-band GEQ ({reason})")]
    GeqUnavailable { slot: u8, reason: String },
    #[error("{destination} built-in EQ is not an enabled PIA 560 ({reason})")]
    PiaUnavailable { destination: String, reason: String },
    #[error("changing a GEQ between STD and TRUE CURVE is not part of AutoEQ")]
    KindChangeUnsupported,
    #[error("the GEQ changed on the console after it was read; read it again")]
    StateChanged,
    #[error("write verification failed for {parameter}: wrote {wrote:.3}, read {read:.3}")]
    WriteVerification {
        parameter: String,
        wrote: f64,
        read: f64,
    },
    #[error("write verification failed for {parameter}: wrote {wrote:?}, read {read:?}")]
    WriteVerificationText {
        parameter: String,
        wrote: String,
        read: String,
    },
    #[error("write failed for {parameter}: {message}; rollback: {rollback}")]
    WriteFailed {
        parameter: String,
        message: String,
        rollback: String,
    },
    #[error("invalid value: {0}")]
    InvalidValue(String),
    #[error("could not restore the previous GEQ: {0}")]
    RollbackFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InsertPoint {
    Pre,
    Post,
}

impl InsertPoint {
    pub fn as_str(self) -> &'static str {
        match self {
            InsertPoint::Pre => "pre",
            InsertPoint::Post => "post",
        }
    }
}

impl std::fmt::Display for InsertPoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StripKind {
    Channel,
    Aux,
    Bus,
    Main,
    Matrix,
}

impl StripKind {
    pub fn prefix(self) -> &'static str {
        match self {
            StripKind::Channel => "ch",
            StripKind::Aux => "aux",
            StripKind::Bus => "bus",
            StripKind::Main => "main",
            StripKind::Matrix => "mtx",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StripKind::Channel => "Channel",
            StripKind::Aux => "Aux",
            StripKind::Bus => "Bus",
            StripKind::Main => "Main",
            StripKind::Matrix => "Matrix",
        }
    }

    pub fn max_index(self) -> u8 {
        match self {
            StripKind::Channel => CHANNEL_PROBE_MAX,
            StripKind::Aux => 8,
            StripKind::Bus => 16,
            StripKind::Main => 4,
            StripKind::Matrix => 8,
        }
    }

    pub fn all() -> [StripKind; 5] {
        [
            StripKind::Channel,
            StripKind::Aux,
            StripKind::Bus,
            StripKind::Main,
            StripKind::Matrix,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Destination {
    pub kind: StripKind,
    pub index: u8,
}

impl Destination {
    pub fn new(kind: StripKind, index: u8) -> Self {
        Self { kind, index }
    }

    pub fn prefix_path(&self) -> String {
        format!("/{}/{}", self.kind.prefix(), self.index)
    }
}

impl std::fmt::Display for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.kind.label(), self.index)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InsertInfo {
    pub fx: Option<u8>,
    pub on: bool,
    pub mode: Option<String>,
}

impl InsertInfo {
    pub fn is_active_on(&self, slot: u8) -> bool {
        self.fx == Some(slot) && self.on
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StripInfo {
    pub destination: Destination,
    pub name: String,
    pub pre: InsertInfo,
    pub post: InsertInfo,
}

/// Mute states captured before a measurement isolates the speaker under test.
/// Only strips that were actually changed are recorded, so restoring reverses
/// exactly this operation and never re-enables a channel the operator had
/// already muted.
#[derive(Clone, Debug, PartialEq)]
pub struct IsolationSnapshot {
    pub target: Destination,
    pub changed: Vec<(Destination, bool)>,
}

impl IsolationSnapshot {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleIdentity {
    pub host: String,
    pub name: String,
    pub firmware: String,
    pub serial: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeqSlot {
    pub slot: u8,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OscillatorState {
    pub index: u8,
    pub mode: String,
    pub frequency_hz: f64,
    pub level_db: f64,
    pub muted: bool,
    pub channel_mode: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeqWriteReceipt {
    pub slot: u8,
    pub before: GeqState,
    pub after: GeqState,
    pub bands_written: Vec<usize>,
    pub destination: Destination,
    pub point: InsertPoint,
}

/// The console-global RTA display configuration. The app changes this only
/// while a network measurement is running and restores the captured values
/// afterwards.
#[derive(Clone, Debug, PartialEq)]
pub struct RtaConfig {
    pub source: i32,
    pub tap: String,
    pub detector: String,
    pub auto_gain: i32,
    pub decay: String,
}

#[derive(Clone, Debug)]
struct GeqNodes {
    band_ids: [i32; BAND_COUNT],
    type_id: i32,
    trim_id: Option<i32>,
    trim_range: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
struct PiaNodes {
    mdl_id: i32,
    on_id: i32,
    mix_id: i32,
    /// Some PIA EQs (for example Main 2) do not expose an output gain.
    gain_id: Option<i32>,
    band_ids: [i32; PIA_BAND_COUNT],
}

pub struct WingController<T: WingTransport> {
    transport: T,
    writes_enabled: bool,
    identity: Option<ConsoleIdentity>,
    inventory: Option<Vec<StripInfo>>,
    geq_nodes: HashMap<u8, GeqNodes>,
    pia_nodes: HashMap<Destination, PiaNodes>,
}

impl<T: WingTransport> WingController<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            writes_enabled: false,
            identity: None,
            inventory: None,
            geq_nodes: HashMap::new(),
            pia_nodes: HashMap::new(),
        }
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn scan_consoles(&mut self) -> Result<Vec<DiscoveredConsole>, WingError> {
        self.transport.scan()
    }

    pub fn is_connected(&self) -> bool {
        self.transport.is_connected()
    }

    pub fn identity(&self) -> Option<&ConsoleIdentity> {
        self.identity.as_ref()
    }

    pub fn connect(&mut self, host: &str) -> Result<ConsoleIdentity, WingError> {
        self.transport.connect(host)?;
        self.writes_enabled = false;
        self.inventory = None;
        self.geq_nodes.clear();
        self.pia_nodes.clear();
        let name = self
            .read_string("/$syscfg/consolename")
            .unwrap_or_else(|_| "WING".into());
        let firmware = self
            .read_string("/$syscfg/$firmware")
            .unwrap_or_else(|_| "unknown".into());
        let serial = self
            .read_string("/$syscfg/$serial")
            .unwrap_or_else(|_| "unknown".into());
        let identity = ConsoleIdentity {
            host: host.to_string(),
            name,
            firmware,
            serial,
            model: None,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }

    pub fn adopt_discovery(&mut self, discovered: &DiscoveredConsole) {
        if let Some(identity) = &mut self.identity {
            identity.model = Some(discovered.model.clone());
            if discovered.name != "-" && !discovered.name.is_empty() {
                identity.name = discovered.name.clone();
            }
        }
    }

    pub fn disconnect(&mut self) {
        self.transport.disconnect();
        self.identity = None;
        self.inventory = None;
        self.geq_nodes.clear();
        self.pia_nodes.clear();
        self.writes_enabled = false;
    }

    /// True after the caller has explicitly confirmed that writes are allowed.
    pub fn writes_enabled(&self) -> bool {
        self.writes_enabled
    }

    pub fn set_writes_enabled(&mut self, enabled: bool) {
        self.writes_enabled = enabled;
    }

    pub fn ping(&mut self) -> Result<(), WingError> {
        self.read_string("/$syscfg/consolename").map(|_| ())
    }

    pub fn set_rta_channel(&mut self, channel: u8) -> Result<(), WingError> {
        if !(1..=48).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        self.transport.set_rta_channel(channel)
    }

    pub fn read_rta(&mut self) -> Result<RtaFrame, WingError> {
        self.transport.read_rta()
    }

    // ----------------------------------------------------------------- paths

    fn read_path(&mut self, path: &str) -> Result<NodeValue, WingError> {
        let id = self
            .transport
            .node_id(path)
            .ok_or_else(|| WingError::UnknownPath(path.to_string()))?;
        self.transport.read_value(id)
    }

    fn read_optional(&mut self, path: &str) -> Result<Option<NodeValue>, WingError> {
        let Some(id) = self.transport.node_id(path) else {
            return Ok(None);
        };
        match self.transport.read_value(id) {
            Ok(v) => Ok(Some(v)),
            Err(WingError::UnknownPath(_)) | Err(WingError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn read_string(&mut self, path: &str) -> Result<String, WingError> {
        let value = self.read_path(path)?;
        match value {
            NodeValue::Text(s) => Ok(s),
            other => Ok(other.display()),
        }
    }

    fn read_float(&mut self, path: &str) -> Result<f64, WingError> {
        self.read_path(path)?
            .as_f64()
            .ok_or_else(|| WingError::InvalidValue(format!("{path} is not numeric")))
    }

    fn read_int(&mut self, path: &str) -> Result<i32, WingError> {
        self.read_path(path)?
            .as_i32()
            .ok_or_else(|| WingError::InvalidValue(format!("{path} is not an integer")))
    }

    fn read_optional_int(&mut self, path: &str) -> Result<Option<i32>, WingError> {
        Ok(self.read_optional(path)?.and_then(|v| v.as_i32()))
    }

    // ------------------------------------------------------------- inventory

    pub fn inventory(&mut self) -> Result<Vec<StripInfo>, WingError> {
        if let Some(cached) = &self.inventory {
            return Ok(cached.clone());
        }
        let strips = self.read_inventory()?;
        self.inventory = Some(strips.clone());
        Ok(strips)
    }

    pub fn refresh_inventory(&mut self) -> Result<Vec<StripInfo>, WingError> {
        self.inventory = None;
        self.inventory()
    }

    fn read_inventory(&mut self) -> Result<Vec<StripInfo>, WingError> {
        let mut strips = Vec::new();
        for kind in StripKind::all() {
            for index in 1..=kind.max_index() {
                let dest = Destination::new(kind, index);
                let name_path = format!("{}/name", dest.prefix_path());
                if self.transport.node_id(&name_path).is_none() {
                    continue;
                }
                let name = self.read_string(&name_path)?;
                let pre = self.read_insert(&dest, InsertPoint::Pre)?;
                let post = self.read_insert(&dest, InsertPoint::Post)?;
                strips.push(StripInfo {
                    destination: dest,
                    name,
                    pre,
                    post,
                });
            }
        }
        Ok(strips)
    }

    fn read_insert(
        &mut self,
        dest: &Destination,
        point: InsertPoint,
    ) -> Result<InsertInfo, WingError> {
        let base = format!("{}/{}ins", dest.prefix_path(), point.as_str());
        let ins_path = format!("{base}/ins");
        if self.transport.node_id(&ins_path).is_none() {
            return Ok(InsertInfo::default());
        }
        let fx = parse_fx_token(&self.read_string(&ins_path)?);
        let on = self.read_optional_int(&format!("{base}/on"))?.unwrap_or(0) != 0;
        let mode = if point == InsertPoint::Post && dest.kind == StripKind::Channel {
            self.read_optional(&format!("{base}/mode"))?
                .map(|v| v.display())
        } else {
            None
        };
        Ok(InsertInfo { fx, on, mode })
    }

    pub fn destination_info(&self, dest: Destination) -> Option<&StripInfo> {
        self.inventory
            .as_ref()?
            .iter()
            .find(|s| s.destination == dest)
    }

    // ----------------------------------------------------------- GEQ access

    fn pia_eq_path(dest: Destination) -> String {
        format!("{}/eq", dest.prefix_path())
    }

    fn ensure_pia_destination(dest: Destination) -> Result<(), WingError> {
        if matches!(
            dest.kind,
            StripKind::Bus | StripKind::Main | StripKind::Matrix
        ) {
            Ok(())
        } else {
            Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: "the PIA 560 is available only on bus, matrix and main strips".into(),
            })
        }
    }

    fn pia_nodes(&mut self, dest: Destination) -> Result<PiaNodes, WingError> {
        if let Some(nodes) = self.pia_nodes.get(&dest) {
            return Ok(nodes.clone());
        }
        Self::ensure_pia_destination(dest)?;
        let eq_path = Self::pia_eq_path(dest);
        let eq_id = self
            .transport
            .node_id(&eq_path)
            .ok_or_else(|| WingError::UnknownPath(eq_path.clone()))?;
        let children = self.transport.read_children(eq_id)?;
        let find = |name: &str| {
            children
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(name))
                .map(|d| d.id)
        };
        let mdl_id = children
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("mdl"))
            .map(|d| d.id)
            .ok_or_else(|| WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: "the built-in EQ has no model parameter".into(),
            })?;
        let on_id = find("on").ok_or_else(|| WingError::PiaUnavailable {
            destination: dest.to_string(),
            reason: "the built-in EQ has no on switch".into(),
        })?;
        let mix_id = find("mix").ok_or_else(|| WingError::PiaUnavailable {
            destination: dest.to_string(),
            reason: "the built-in EQ has no mix parameter".into(),
        })?;
        let gain_id = find("gain");
        let mut band_ids = [0i32; PIA_BAND_COUNT];
        let mut missing = Vec::new();
        for (i, param) in PIA_BAND_PARAMS.iter().enumerate() {
            match find(param) {
                Some(id) => band_ids[i] = id,
                None => missing.push((*param).to_string()),
            }
        }
        if !missing.is_empty() {
            return Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: format!(
                    "the loaded EQ is not PIA 560 (missing {})",
                    missing.join(", ")
                ),
            });
        }
        let nodes = PiaNodes {
            mdl_id,
            on_id,
            mix_id,
            gain_id,
            band_ids,
        };
        self.pia_nodes.insert(dest, nodes.clone());
        Ok(nodes)
    }

    fn verify_pia(&mut self, dest: Destination) -> Result<PiaNodes, WingError> {
        let nodes = self.pia_nodes(dest)?;
        let model = self.transport.read_value(nodes.mdl_id)?.display();
        if !model.eq_ignore_ascii_case("PIA") {
            return Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: format!("model is {model:?}"),
            });
        }
        if self
            .transport
            .read_value(nodes.on_id)?
            .as_i32()
            .unwrap_or(0)
            == 0
        {
            return Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: "the built-in EQ is bypassed".into(),
            });
        }
        let mix = self
            .transport
            .read_value(nodes.mix_id)?
            .as_f64()
            .unwrap_or(100.0);
        if (mix - 100.0).abs() > 1.0 {
            return Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: format!("mix is {mix:.0}%; set it to 100%"),
            });
        }
        Ok(nodes)
    }

    pub fn read_geq_at(
        &mut self,
        slot: u8,
        destination: Destination,
    ) -> Result<GeqState, WingError> {
        if slot == 0 {
            self.read_pia(destination)
        } else {
            self.read_geq(slot)
        }
    }

    pub fn read_pia(&mut self, destination: Destination) -> Result<GeqState, WingError> {
        match self.read_pia_once(destination) {
            Ok(state) => Ok(state),
            Err(WingError::UnknownPath(_)) | Err(WingError::NotFound) => {
                self.pia_nodes.remove(&destination);
                self.read_pia_once(destination)
            }
            Err(e) => Err(e),
        }
    }

    fn read_pia_once(&mut self, destination: Destination) -> Result<GeqState, WingError> {
        let nodes = self.verify_pia(destination)?;
        let mut gains = [0.0; BAND_COUNT];
        for (band, &index) in PIA_BAND_INDICES.iter().enumerate() {
            let raw = self
                .transport
                .read_value(nodes.band_ids[band])?
                .as_f64()
                .ok_or_else(|| WingError::InvalidValue("PIA band is not numeric".into()))?;
            gains[index] = quantize_gain_for(raw, GeqType::Pia560);
        }
        let trim = match nodes.gain_id {
            Some(id) => self.transport.read_value(id)?.as_f64().unwrap_or(0.0),
            None => 0.0,
        };
        let mut state = GeqState::from_gains(gains, GeqType::Pia560);
        state.trim_db = quantize_gain_for(trim, GeqType::Pia560);
        Ok(state)
    }

    pub fn list_geq_slots(&mut self) -> Result<Vec<GeqSlot>, WingError> {
        let mut slots = Vec::new();
        for slot in 1..=FX_SLOT_COUNT {
            let path = format!("/fx/{slot}/mdl");
            if self.transport.node_id(&path).is_none() {
                continue;
            }
            let model = self.read_string(&path)?;
            if is_geq_model(&model) {
                slots.push(GeqSlot { slot, model });
            }
        }
        Ok(slots)
    }

    fn ensure_geq_model(&mut self, slot: u8) -> Result<(), WingError> {
        let model = self.read_string(&format!("/fx/{slot}/mdl"))?;
        if !is_geq_model(&model) {
            return Err(WingError::GeqUnavailable {
                slot,
                reason: format!("model is {model:?}"),
            });
        }
        Ok(())
    }

    fn geq_nodes(&mut self, slot: u8) -> Result<GeqNodes, WingError> {
        if let Some(nodes) = self.geq_nodes.get(&slot) {
            return Ok(nodes.clone());
        }
        self.ensure_geq_model(slot)?;
        let mdl_path = format!("/fx/{slot}/mdl");
        let mdl_id = self
            .transport
            .node_id(&mdl_path)
            .ok_or_else(|| WingError::UnknownPath(mdl_path.clone()))?;
        let mdl_def = self.transport.read_definition(mdl_id)?;
        let slot_id = mdl_def.parent_id;
        let slot_children = self.transport.read_children(slot_id)?;
        let group = slot_children.iter().find(|d| {
            d.kind == NodeKind::Node
                && (d.name.eq_ignore_ascii_case("geq")
                    || d.long_name.to_ascii_uppercase().contains("GRAPHIC"))
        });
        let nodes = if let Some(group) = group {
            self.transport.read_children(group.id)?
        } else {
            slot_children
        };

        let mut band_ids = [0i32; BAND_COUNT];
        let mut missing: Vec<String> = Vec::new();
        for (i, param) in BAND_PARAMS.iter().enumerate() {
            let found = nodes.iter().find(|d| {
                d.kind == NodeKind::Float
                    && (d.name.eq_ignore_ascii_case(param)
                        || d.long_name.eq_ignore_ascii_case(param))
            });
            match found {
                Some(def) => band_ids[i] = def.id,
                None => missing.push((*param).to_string()),
            }
        }
        if !missing.is_empty() {
            return Err(WingError::GeqUnavailable {
                slot,
                reason: format!(
                    "the loaded GEQ did not expose band parameters (missing {})",
                    missing.join(", ")
                ),
            });
        }
        let type_id = nodes
            .iter()
            .find(|d| d.kind == NodeKind::Enum && d.name.eq_ignore_ascii_case("type"))
            .map(|d| d.id)
            .ok_or_else(|| WingError::GeqUnavailable {
                slot,
                reason: "no GEQ type parameter".into(),
            })?;
        let trim = nodes
            .iter()
            .find(|d| d.kind == NodeKind::Float && d.name.eq_ignore_ascii_case("trim"));
        let trim_id = trim.map(|d| d.id);
        let trim_range = trim.and_then(|d| match (d.min, d.max) {
            (Some(min), Some(max)) if min < max => Some((min, max)),
            _ => None,
        });
        let result = GeqNodes {
            band_ids,
            type_id,
            trim_id,
            trim_range,
        };
        self.geq_nodes.insert(slot, result.clone());
        Ok(result)
    }

    pub fn read_geq(&mut self, slot: u8) -> Result<GeqState, WingError> {
        match self.read_geq_once(slot) {
            Ok(state) => Ok(state),
            Err(WingError::UnknownPath(_)) | Err(WingError::NotFound) => {
                // The FX model may have changed since the ids were cached.
                self.geq_nodes.remove(&slot);
                self.read_geq_once(slot)
            }
            Err(e) => Err(e),
        }
    }

    fn read_geq_once(&mut self, slot: u8) -> Result<GeqState, WingError> {
        let nodes = self.geq_nodes(slot)?;
        let kind_token = self.transport.read_value(nodes.type_id)?.display();
        let kind = GeqType::from_token(&kind_token).ok_or_else(|| WingError::GeqUnavailable {
            slot,
            reason: format!("unknown type {kind_token:?}"),
        })?;
        let mut gains = [0.0; BAND_COUNT];
        for (i, gain) in gains.iter_mut().enumerate() {
            let raw = self
                .transport
                .read_value(nodes.band_ids[i])?
                .as_f64()
                .ok_or_else(|| {
                    WingError::InvalidValue(format!("GEQ band {} is not numeric", band_label(i)))
                })?;
            *gain = quantize_gain(raw.clamp(MIN_GAIN_DB, MAX_GAIN_DB));
        }
        let trim = if let Some(id) = nodes.trim_id {
            self.transport.read_value(id)?.as_f64().unwrap_or(0.0)
        } else {
            0.0
        };
        let mut state = GeqState::from_gains(gains, kind);
        state.trim_db = trim;
        Ok(state)
    }

    pub fn verify_destination(
        &mut self,
        dest: Destination,
        point: InsertPoint,
        slot: u8,
    ) -> Result<InsertInfo, WingError> {
        if slot == 0 {
            self.verify_pia(dest)?;
            return Ok(InsertInfo {
                fx: None,
                on: true,
                mode: Some("PIA 560".into()),
            });
        }
        let info = self.read_insert(&dest, point)?;
        if info.fx != Some(slot) {
            return Err(WingError::InsertNotAssigned {
                destination: dest.to_string(),
                point,
                slot,
            });
        }
        if !info.on {
            return Err(WingError::InsertBypassed {
                destination: dest.to_string(),
                point,
            });
        }
        Ok(info)
    }

    /// Apply a GEQ and verify every changed band.
    ///
    /// Apply a GEQ only if the console still matches the state the proposal
    /// was generated from. The read and the check happen in the controller,
    /// immediately before the first write; a separate caller-side read would
    /// leave a race in which a console edit could be overwritten.
    pub fn apply_geq_verified(
        &mut self,
        slot: u8,
        expected: &GeqState,
        proposed: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        self.write_geq_if_current(slot, expected, proposed, dest, point)
    }

    /// Restore a snapshot only if the console still matches the pre-restore
    /// state that the operator reviewed.
    pub fn restore_geq_verified(
        &mut self,
        slot: u8,
        expected: &GeqState,
        snapshot: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        self.write_geq_if_current(slot, expected, snapshot, dest, point)
    }

    /// Change only the GEQ's output trim. Bands and type must still match the
    /// reviewed state, and the complete effect is re-read and verified after
    /// the write. Used by the stereo level-match workflow.
    pub fn set_geq_trim_verified(
        &mut self,
        slot: u8,
        expected: &GeqState,
        trim_db: f64,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        if !trim_db.is_finite() {
            return Err(WingError::InvalidValue("GEQ trim is not finite".into()));
        }
        if slot == 0 {
            let mut proposed = expected.clone();
            proposed.trim_db = trim_db;
            return self.write_pia_if_current(dest, expected, &proposed);
        }
        let mut proposed = expected.clone();
        proposed.trim_db = trim_db;
        self.write_geq_if_current(slot, expected, &proposed, dest, point)
    }

    /// Apply a GEQ against whatever is currently on the console. Used only by
    /// explicit restore paths/tests that do not have a reviewed expected state;
    /// normal AutoEQ apply goes through [`Self::apply_geq_verified`].
    #[cfg(test)]
    fn write_geq_verified(
        &mut self,
        slot: u8,
        proposed: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        self.verify_destination(dest, point, slot)?;
        let before = self.read_geq(slot)?;
        self.write_geq_from(slot, before, proposed, dest, point)
    }

    /// Restore a saved snapshot through the same verified write path. Test-only:
    /// production restore must supply the reviewed pre-restore state.
    #[cfg(test)]
    fn restore_geq(
        &mut self,
        slot: u8,
        snapshot: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        self.write_geq_verified(slot, snapshot, dest, point)
    }

    fn write_geq_if_current(
        &mut self,
        slot: u8,
        expected: &GeqState,
        proposed: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        if slot == 0 {
            return self.write_pia_if_current(dest, expected, proposed);
        }
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        self.verify_destination(dest, point, slot)?;
        let before = self.read_geq(slot)?;
        if !before.approx_eq(expected, READ_TOLERANCE_DB) {
            return Err(WingError::StateChanged);
        }
        self.write_geq_from(slot, before, proposed, dest, point)
    }

    fn write_pia_if_current(
        &mut self,
        dest: Destination,
        expected: &GeqState,
        proposed: &GeqState,
    ) -> Result<GeqWriteReceipt, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        if expected.kind != GeqType::Pia560 || proposed.kind != GeqType::Pia560 {
            return Err(WingError::KindChangeUnsupported);
        }
        self.verify_pia(dest)?;
        let before = self.read_pia(dest)?;
        if !before.approx_eq(expected, 0.06) {
            return Err(WingError::StateChanged);
        }
        self.write_pia_from(dest, before, proposed)
    }

    fn write_pia_from(
        &mut self,
        dest: Destination,
        before: GeqState,
        proposed: &GeqState,
    ) -> Result<GeqWriteReceipt, WingError> {
        let nodes = self.verify_pia(dest)?;
        let trim = quantize_gain_for(proposed.trim_db, GeqType::Pia560);
        let trim_changing = (trim - before.trim_db).abs() >= 0.05;
        if trim_changing && nodes.gain_id.is_none() {
            return Err(WingError::PiaUnavailable {
                destination: dest.to_string(),
                reason: "this built-in EQ has no output gain to adjust; the band correction \
                         can still be applied"
                    .into(),
            });
        }
        let mut written = Vec::new();
        for (band, &index) in PIA_BAND_INDICES.iter().enumerate() {
            let target = quantize_gain_for(proposed.gains_db[index], GeqType::Pia560);
            if (target - before.gains_db[index]).abs() < 0.05 {
                continue;
            }
            match self.write_float_verified(
                nodes.band_ids[band],
                target,
                0.06,
                &format!("PIA 560 {}", PIA_BAND_PARAMS[band]),
            ) {
                Ok(()) => written.push(index),
                Err(e) => {
                    let mut restore = written.clone();
                    restore.push(index);
                    let rollback = self.rollback_pia_summary(&nodes, &before, &restore, false);
                    return Err(WingError::WriteFailed {
                        parameter: format!("PIA 560 {} on {dest}", PIA_BAND_PARAMS[band]),
                        message: e.to_string(),
                        rollback,
                    });
                }
            }
        }

        if trim_changing {
            let gain_id = nodes.gain_id.expect("trim changes require an output gain");
            if let Err(e) = self.write_float_verified(gain_id, trim, 0.06, "PIA 560 gain") {
                let rollback = self.rollback_pia_summary(&nodes, &before, &written, true);
                return Err(WingError::WriteFailed {
                    parameter: format!("PIA 560 gain on {dest}"),
                    message: e.to_string(),
                    rollback,
                });
            }
        }

        let after = match self.read_pia(dest) {
            Ok(after) => after,
            Err(e) => {
                let rollback = self.rollback_pia_summary(&nodes, &before, &written, trim_changing);
                return Err(WingError::WriteFailed {
                    parameter: format!("PIA 560 read-back on {dest}"),
                    message: e.to_string(),
                    rollback,
                });
            }
        };
        let mut wanted = before.clone();
        for &index in &written {
            wanted.gains_db[index] = quantize_gain_for(proposed.gains_db[index], GeqType::Pia560);
        }
        if trim_changing {
            wanted.trim_db = trim;
        }
        let mismatch = PIA_BAND_INDICES.iter().find_map(|&index| {
            (!after.gains_db[index].is_finite()
                || (after.gains_db[index] - wanted.gains_db[index]).abs() > 0.06)
                .then(|| {
                    (
                        format!("PIA 560 {} on {dest}", band_label(index)),
                        format!(
                            "read-back is {:.2} dB, wanted {:.2} dB",
                            after.gains_db[index], wanted.gains_db[index]
                        ),
                    )
                })
        });
        let mismatch = mismatch.or_else(|| {
            ((after.trim_db - wanted.trim_db).abs() > 0.06).then(|| {
                (
                    format!("PIA 560 gain on {dest}"),
                    format!(
                        "read-back is {:.2} dB, wanted {:.2} dB",
                        after.trim_db, wanted.trim_db
                    ),
                )
            })
        });
        if let Some((parameter, message)) = mismatch {
            let rollback = self.rollback_pia_summary(&nodes, &before, &written, trim_changing);
            return Err(WingError::WriteFailed {
                parameter,
                message,
                rollback,
            });
        }
        Ok(GeqWriteReceipt {
            slot: 0,
            before,
            after,
            bands_written: written,
            destination: dest,
            point: InsertPoint::Post,
        })
    }

    fn rollback_pia_summary(
        &mut self,
        nodes: &PiaNodes,
        before: &GeqState,
        written: &[usize],
        restore_trim: bool,
    ) -> String {
        let mut failures = Vec::new();
        for &index in written {
            let Some(band) = PIA_BAND_INDICES.iter().position(|&i| i == index) else {
                continue;
            };
            if let Err(e) = self.write_float_verified(
                nodes.band_ids[band],
                before.gains_db[index],
                0.06,
                &format!("rollback PIA 560 {}", PIA_BAND_PARAMS[band]),
            ) {
                failures.push(format!("{}: {e}", PIA_BAND_PARAMS[band]));
            }
        }
        if restore_trim {
            if let Some(gain_id) = nodes.gain_id {
                if let Err(e) = self.write_float_verified(
                    gain_id,
                    before.trim_db,
                    0.06,
                    "rollback PIA 560 gain",
                ) {
                    failures.push(e.to_string());
                }
            }
        }
        if failures.is_empty() {
            "restored the PIA 560 bands and gain written by this operation; verify the console"
                .to_string()
        } else {
            format!("FAILED: {}", failures.join("; "))
        }
    }

    fn write_geq_from(
        &mut self,
        slot: u8,
        before: GeqState,
        proposed: &GeqState,
        dest: Destination,
        point: InsertPoint,
    ) -> Result<GeqWriteReceipt, WingError> {
        if before.kind != proposed.kind {
            return Err(WingError::KindChangeUnsupported);
        }
        if !proposed.trim_db.is_finite() {
            return Err(WingError::InvalidValue("GEQ trim is not finite".into()));
        }
        let nodes = self.geq_nodes(slot)?;
        let trim_changing = (proposed.trim_db - before.trim_db).abs() >= GAIN_STEP_DB / 2.0;
        if trim_changing && nodes.trim_id.is_none() {
            return Err(WingError::GeqUnavailable {
                slot,
                reason: "the loaded GEQ does not expose a trim parameter".into(),
            });
        }
        let trim_target = trim_changing.then(|| quantize_trim(proposed.trim_db, nodes.trim_range));
        let mut trim_written = false;
        let mut written = Vec::new();
        for i in 0..BAND_COUNT {
            let target = quantize_gain(proposed.gains_db[i]);
            if (target - before.gains_db[i]).abs() < GAIN_STEP_DB / 2.0 {
                continue;
            }
            match self.write_float_verified(
                nodes.band_ids[i],
                target,
                READ_TOLERANCE_DB,
                &format!("GEQ {}", band_label(i)),
            ) {
                Ok(()) => written.push(i),
                Err(e) => {
                    // The failed band may have partially taken before its
                    // read-back disagreed, so restore it as well.
                    let mut restore = written.clone();
                    restore.push(i);
                    let rollback = self.rollback_summary(&nodes, &before, &restore, trim_written);
                    return Err(WingError::WriteFailed {
                        parameter: format!("GEQ {} on FX{slot}", band_label(i)),
                        message: e.to_string(),
                        rollback,
                    });
                }
            }
        }

        if let (Some(trim_id), Some(trim)) = (nodes.trim_id, trim_target) {
            match self.write_float_verified(trim_id, trim, 0.11, &format!("GEQ trim on FX{slot}")) {
                Ok(()) => trim_written = true,
                Err(e) => {
                    // The trim may have partially taken before read-back
                    // disagreed, so restore it along with the bands.
                    let rollback = self.rollback_summary(&nodes, &before, &written, true);
                    return Err(WingError::WriteFailed {
                        parameter: format!("GEQ trim on FX{slot}"),
                        message: e.to_string(),
                        rollback,
                    });
                }
            }
        }

        let after = match self.read_geq(slot) {
            Ok(after) => after,
            Err(e) => {
                let rollback = self.rollback_summary(&nodes, &before, &written, trim_written);
                return Err(WingError::WriteFailed {
                    parameter: format!("GEQ read-back on FX{slot}"),
                    message: e.to_string(),
                    rollback,
                });
            }
        };

        // Verify the whole effect, not only the bands we changed: a console
        // glitch or an unexpected node alias must not leave a silent change.
        let mut wanted = before.clone();
        for &i in &written {
            wanted.gains_db[i] = quantize_gain(proposed.gains_db[i]);
        }
        if let Some(trim) = trim_target {
            wanted.trim_db = trim;
        }
        let mismatch = if after.kind != wanted.kind {
            Some((
                "GEQ type".to_string(),
                "type changed during the write".to_string(),
            ))
        } else if !after.trim_db.is_finite()
            || (after.trim_db - wanted.trim_db).abs() > READ_TOLERANCE_DB
        {
            Some((
                "GEQ trim".to_string(),
                format!(
                    "trim changed from {:.2} to {:.2} dB",
                    wanted.trim_db, after.trim_db
                ),
            ))
        } else {
            (0..BAND_COUNT)
                .find(|&i| {
                    !after.gains_db[i].is_finite()
                        || (after.gains_db[i] - wanted.gains_db[i]).abs() > READ_TOLERANCE_DB
                })
                .map(|i| {
                    (
                        format!("GEQ {} on FX{slot}", band_label(i)),
                        format!(
                            "read-back is {:.2} dB, wanted {:.2} dB",
                            after.gains_db[i], wanted.gains_db[i]
                        ),
                    )
                })
        };
        if let Some((parameter, message)) = mismatch {
            let rollback = self.rollback_summary(&nodes, &before, &written, trim_written);
            return Err(WingError::WriteFailed {
                parameter,
                message,
                rollback,
            });
        }

        Ok(GeqWriteReceipt {
            slot,
            before,
            after,
            bands_written: written,
            destination: dest,
            point,
        })
    }

    fn rollback_summary(
        &mut self,
        nodes: &GeqNodes,
        before: &GeqState,
        written: &[usize],
        restore_trim: bool,
    ) -> String {
        let mut failures = Vec::new();
        if let Err(e) = self.rollback_bands(nodes, before, written) {
            failures.push(e.to_string());
        }
        if restore_trim {
            if let Some(trim_id) = nodes.trim_id {
                if let Err(e) =
                    self.write_float_verified(trim_id, before.trim_db, 0.11, "rollback GEQ trim")
                {
                    failures.push(e.to_string());
                }
            }
        }
        if failures.is_empty() {
            "restored the bands and trim written by this operation; verify the console".to_string()
        } else {
            format!("FAILED: {}", failures.join("; "))
        }
    }

    fn write_float_verified(
        &mut self,
        id: i32,
        value: f64,
        tolerance: f64,
        parameter: &str,
    ) -> Result<(), WingError> {
        self.transport.write_float(id, value)?;
        let read = self.transport.read_value(id)?.as_f64().ok_or_else(|| {
            WingError::InvalidValue(format!("{parameter} read-back is not numeric"))
        })?;
        if !read.is_finite() || (read - value).abs() > tolerance {
            return Err(WingError::WriteVerification {
                parameter: parameter.to_string(),
                wrote: value,
                read,
            });
        }
        Ok(())
    }

    fn rollback_bands(
        &mut self,
        nodes: &GeqNodes,
        before: &GeqState,
        written: &[usize],
    ) -> Result<(), WingError> {
        let mut failures = Vec::new();
        // Try every band even if one restore fails; partial recovery is better
        // than stopping at the first error and leaving later bands changed.
        for &i in written {
            if let Err(e) = self.write_float_verified(
                nodes.band_ids[i],
                before.gains_db[i],
                READ_TOLERANCE_DB,
                &format!("rollback GEQ {}", band_label(i)),
            ) {
                failures.push(format!("{}: {e}", band_label(i)));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(WingError::RollbackFailed(failures.join("; ")))
        }
    }

    // ---------------------------------------------------------- oscillator

    pub fn read_oscillator(&mut self, index: u8) -> Result<OscillatorState, WingError> {
        if !(1..=2).contains(&index) {
            return Err(WingError::InvalidValue(format!("oscillator {index}")));
        }
        let base = format!("/io/in/OSC/{index}");
        let mode = self.read_string(&format!("{base}/osc/mode"))?;
        let frequency_hz = self.read_float(&format!("{base}/osc/f"))?;
        let level_db = self.read_float(&format!("{base}/osc/lvl"))?;
        let muted = self.read_int(&format!("{base}/mute"))? != 0;
        let channel_mode = self
            .read_optional(&format!("{base}/mode"))?
            .map(|v| v.display())
            .unwrap_or_else(|| "M".into());
        Ok(OscillatorState {
            index,
            mode,
            frequency_hz,
            level_db,
            muted,
            channel_mode,
        })
    }

    pub fn configure_oscillator(
        &mut self,
        index: u8,
        mode: &str,
        frequency_hz: f64,
        level_db: f64,
    ) -> Result<OscillatorState, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        let mode = mode.trim().to_ascii_uppercase();
        if !matches!(mode.as_str(), "SINE" | "PINK" | "WHITE") {
            return Err(WingError::InvalidValue(format!("oscillator mode {mode}")));
        }
        if !(20.0..=20_000.0).contains(&frequency_hz) {
            return Err(WingError::InvalidValue(format!(
                "frequency {frequency_hz} Hz"
            )));
        }
        if !(-40.0..=-6.0).contains(&level_db) {
            return Err(WingError::InvalidValue(format!("level {level_db} dB")));
        }
        let base = format!("/io/in/OSC/{index}");
        let mode_id = self.id_of(&format!("{base}/osc/mode"))?;
        let freq_id = self.id_of(&format!("{base}/osc/f"))?;
        let level_id = self.id_of(&format!("{base}/osc/lvl"))?;
        self.transport.write_string(mode_id, &mode)?;
        self.transport.write_float(freq_id, frequency_hz)?;
        self.transport.write_float(level_id, level_db)?;
        let state = self.read_oscillator(index)?;
        if !state.mode.eq_ignore_ascii_case(&mode) {
            return Err(WingError::WriteVerificationText {
                parameter: "oscillator mode".into(),
                wrote: mode,
                read: state.mode,
            });
        }
        if (state.frequency_hz - frequency_hz).abs() > 0.5
            || (state.level_db - level_db).abs() > 0.51
        {
            return Err(WingError::WriteVerification {
                parameter: "oscillator frequency/level".into(),
                wrote: frequency_hz,
                read: state.frequency_hz,
            });
        }
        Ok(state)
    }

    pub fn set_oscillator_muted(
        &mut self,
        index: u8,
        muted: bool,
    ) -> Result<OscillatorState, WingError> {
        // Muting is always allowed, even after the write gate closes: it is
        // the emergency stop path. Only unmuting needs a confirmed session.
        if !muted && !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        let path = format!("/io/in/OSC/{index}/mute");
        let id = self.id_of(&path)?;
        self.transport.write_int(id, i32::from(muted))?;
        let read =
            self.transport.read_value(id)?.as_i32().ok_or_else(|| {
                WingError::InvalidValue("oscillator mute is not an integer".into())
            })?;
        if (read != 0) != muted {
            return Err(WingError::WriteVerification {
                parameter: "oscillator mute".into(),
                wrote: i32::from(muted) as f64,
                read: read as f64,
            });
        }
        self.read_oscillator(index)
    }

    /// Unmute the oscillator. Only call after the measurement confirmation.
    pub fn start_oscillator(&mut self, index: u8) -> Result<OscillatorState, WingError> {
        self.set_oscillator_muted(index, false)
    }

    /// Mute the oscillator. This is the Stop Measurement emergency action.
    pub fn stop_oscillator(&mut self, index: u8) -> Result<OscillatorState, WingError> {
        self.set_oscillator_muted(index, true)
    }

    /// Read-only check of which input channels are currently fed by the
    /// oscillator. Routing itself is never changed by this application.
    pub fn oscillator_routed_channels(&mut self) -> Result<Vec<u8>, WingError> {
        let mut out = Vec::new();
        for n in 1..=CHANNEL_PROBE_MAX {
            let path = format!("/ch/{n}/in/conn/grp");
            if let Some(value) = self.read_optional(&path)? {
                if value.display().to_ascii_uppercase().contains("OSC") {
                    out.push(n);
                }
            }
        }
        Ok(out)
    }

    // --------------------------------------------------------------- RTA /
    // preamp / balance

    pub fn read_input_gain(&mut self, channel: u8) -> Result<f64, WingError> {
        if !(1..=CHANNEL_PROBE_MAX).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        self.read_float(&format!("/ch/{channel}/in/set/$g"))
    }

    pub fn set_input_gain(&mut self, channel: u8, gain_db: f64) -> Result<f64, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        if !(1..=CHANNEL_PROBE_MAX).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        let gain = ((gain_db * 2.0).round() / 2.0).clamp(-3.0, 45.5);
        let id = self.id_of(&format!("/ch/{channel}/in/set/$g"))?;
        // The console quantizes the gain to its own grid, so a write that lands
        // within one step of the request is a success; refusing it made every
        // automatic gain move above the console's half-decibel range fail.
        self.write_float_verified(id, gain, INPUT_GAIN_TOLERANCE_DB, "input preamp gain")?;
        self.read_input_gain(channel)
    }

    pub fn read_channel_pan(&mut self, channel: u8) -> Result<f64, WingError> {
        if !(1..=CHANNEL_PROBE_MAX).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        self.read_float(&format!("/ch/{channel}/pan"))
    }

    pub fn set_channel_pan(&mut self, channel: u8, pan: f64) -> Result<f64, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        if !(1..=CHANNEL_PROBE_MAX).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        let pan = pan.round().clamp(-100.0, 100.0);
        let id = self.id_of(&format!("/ch/{channel}/pan"))?;
        self.write_float_verified(id, pan, 1.1, "channel pan")?;
        self.read_channel_pan(channel)
    }

    /// Mute state of one strip, or `None` when the strip has no mute node.
    pub fn read_strip_mute(&mut self, dest: Destination) -> Result<Option<bool>, WingError> {
        Ok(self
            .read_optional_int(&format!("{}/mute", dest.prefix_path()))?
            .map(|value| value != 0))
    }

    pub fn set_strip_mute_verified(
        &mut self,
        dest: Destination,
        muted: bool,
    ) -> Result<(), WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        let path = format!("{}/mute", dest.prefix_path());
        self.write_int_verified(
            &path,
            i32::from(muted),
            &format!("{} {} mute", dest.kind.label(), dest.index),
        )?;
        Ok(())
    }

    /// Mute everything that would otherwise contribute to the microphone
    /// while the speaker under test is measured: every input channel except
    /// the reference mic and the oscillator-fed channels, and every aux, bus,
    /// main and matrix strip except the target destination.
    ///
    /// Strips the operator already muted are left alone, so restoring this
    /// snapshot only undoes what the measurement changed. A failure rolls back
    /// the mutes already written before returning.
    pub fn isolate_for_measurement(
        &mut self,
        target: Destination,
        mic_channel: u8,
        keep_channels: &[u8],
    ) -> Result<IsolationSnapshot, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        let mut snapshot = IsolationSnapshot {
            target,
            changed: Vec::new(),
        };
        let mut to_mute = Vec::new();
        for n in 1..=CHANNEL_PROBE_MAX {
            if n == mic_channel || keep_channels.contains(&n) {
                continue;
            }
            let dest = Destination::new(StripKind::Channel, n);
            if self.read_strip_mute(dest)?.is_some_and(|muted| !muted) {
                to_mute.push(dest);
            }
        }
        let strips = self.inventory()?;
        for strip in strips {
            if strip.destination.kind == StripKind::Channel || strip.destination == target {
                continue;
            }
            if self
                .read_strip_mute(strip.destination)?
                .is_some_and(|muted| !muted)
            {
                to_mute.push(strip.destination);
            }
        }
        for dest in to_mute {
            if let Err(e) = self.set_strip_mute_verified(dest, true) {
                let _ = self.restore_strip_mutes(&snapshot);
                return Err(e);
            }
            snapshot.changed.push((dest, false));
        }
        Ok(snapshot)
    }

    pub fn restore_strip_mutes(&mut self, snapshot: &IsolationSnapshot) -> Result<(), WingError> {
        let mut first_error = None;
        for (dest, muted) in snapshot.changed.iter().rev() {
            if let Err(e) = self.set_strip_mute_verified(*dest, *muted) {
                first_error.get_or_insert(e);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn read_main_balance(&mut self) -> Result<f64, WingError> {
        self.read_float("/main/1/in/set/bal")
    }

    pub fn set_main_balance(&mut self, balance_db: f64) -> Result<f64, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        let balance = (balance_db * 10.0).round() / 10.0;
        let balance = balance.clamp(-9.0, 9.0);
        let id = self.id_of("/main/1/in/set/bal")?;
        self.write_float_verified(id, balance, 0.11, "main balance")?;
        self.read_main_balance()
    }

    pub fn read_rta_config(&mut self) -> Result<RtaConfig, WingError> {
        Ok(RtaConfig {
            source: self.read_int("/cfg/rta/rtasrc")?,
            tap: self.read_string("/cfg/rta/rtatap")?,
            detector: self.read_string("/cfg/rta/rtadet")?,
            auto_gain: self.read_int("/cfg/rta/rtaauto")?,
            decay: self.read_string("/cfg/rta/rtadecay")?,
        })
    }

    /// Point the console RTA at the measurement input for the duration of a
    /// network measurement. Returns the previous configuration so the caller
    /// can restore it when the measurement stops.
    pub fn configure_rta_measurement(&mut self, channel: u8) -> Result<RtaConfig, WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        if !(1..=CHANNEL_PROBE_MAX).contains(&channel) {
            return Err(WingError::InvalidValue(format!(
                "WING input channel {channel}"
            )));
        }
        let previous = self.read_rta_config()?;
        let applied = (|| -> Result<(), WingError> {
            self.write_int_verified("/cfg/rta/rtasrc", channel as i32, "RTA source")?;
            self.write_string_verified("/cfg/rta/rtatap", "IN", "RTA source tap")?;
            self.write_string_verified("/cfg/rta/rtadet", "AVG", "RTA detector")?;
            self.write_int_verified("/cfg/rta/rtaauto", 0, "RTA auto gain")?;
            self.write_string_verified("/cfg/rta/rtadecay", "SLOW", "RTA decay")?;
            let verify = self.read_rta_config()?;
            if verify.source != channel as i32
                || !verify.tap.eq_ignore_ascii_case("IN")
                || !verify.detector.eq_ignore_ascii_case("AVG")
            {
                return Err(WingError::WriteVerificationText {
                    parameter: "RTA measurement configuration".into(),
                    wrote: format!("CH{channel} / IN / AVG"),
                    read: format!("{} / {} / {}", verify.source, verify.tap, verify.detector),
                });
            }
            Ok(())
        })();
        if let Err(error) = applied {
            // A partial RTA configuration is worse than a refused measurement:
            // put the console back before reporting the failure.
            return match self.restore_rta_config(&previous) {
                Ok(()) => Err(error),
                Err(restore) => Err(WingError::Transport(format!(
                    "{error}; restoring the previous RTA configuration failed: {restore}"
                ))),
            };
        }
        Ok(previous)
    }

    pub fn restore_rta_config(&mut self, config: &RtaConfig) -> Result<(), WingError> {
        if !self.writes_enabled {
            return Err(WingError::WritesDisabled);
        }
        self.write_int_verified("/cfg/rta/rtasrc", config.source, "RTA source")?;
        self.write_string_verified("/cfg/rta/rtatap", &config.tap, "RTA source tap")?;
        self.write_string_verified("/cfg/rta/rtadet", &config.detector, "RTA detector")?;
        self.write_int_verified("/cfg/rta/rtaauto", config.auto_gain, "RTA auto gain")?;
        self.write_string_verified("/cfg/rta/rtadecay", &config.decay, "RTA decay")?;
        Ok(())
    }

    fn write_int_verified(&mut self, path: &str, value: i32, label: &str) -> Result<(), WingError> {
        let id = self.id_of(path)?;
        self.transport.write_int(id, value)?;
        let read = self.read_int(path)?;
        if read != value {
            return Err(WingError::WriteVerification {
                parameter: label.into(),
                wrote: value as f64,
                read: read as f64,
            });
        }
        Ok(())
    }

    fn write_string_verified(
        &mut self,
        path: &str,
        value: &str,
        label: &str,
    ) -> Result<(), WingError> {
        let id = self.id_of(path)?;
        self.transport.write_string(id, value)?;
        let read = self.read_string(path)?;
        if !read.eq_ignore_ascii_case(value) {
            return Err(WingError::WriteVerificationText {
                parameter: label.into(),
                wrote: value.into(),
                read,
            });
        }
        Ok(())
    }

    fn id_of(&self, path: &str) -> Result<i32, WingError> {
        self.transport
            .node_id(path)
            .ok_or_else(|| WingError::UnknownPath(path.to_string()))
    }
}

/// GEQ trim is a 0.25 dB, -15..+15 dB parameter on the WING. Use the node's
/// advertised range when available and the hardware default otherwise.
fn quantize_trim(trim_db: f64, range: Option<(f64, f64)>) -> f64 {
    let (min, max) = range.unwrap_or((-15.0, 15.0));
    ((trim_db * 4.0).round() / 4.0).clamp(min, max)
}

fn is_geq_model(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("GEQ")
}

pub fn parse_fx_token(token: &str) -> Option<u8> {
    let upper = token.trim().to_ascii_uppercase();
    let number = upper.strip_prefix("FX")?;
    number
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=FX_SLOT_COUNT).contains(n))
}
