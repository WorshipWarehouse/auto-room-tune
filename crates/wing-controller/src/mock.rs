//! A fake console for tests. It is compiled only under `cfg(test)` or the
//! `mock` feature (enabled by dev-dependencies), so mock values can never be
//! mistaken for live hardware data.

use std::collections::HashMap;

use geq::BAND_PARAMS;

use crate::transport::{
    DiscoveredConsole, NodeDefInfo, NodeKind, NodeValue, RtaFrame, WingTransport,
};
use crate::WingError;

pub struct MockTransport {
    connected: bool,
    values: HashMap<i32, NodeValue>,
    names: HashMap<String, i32>,
    defs: HashMap<i32, NodeDefInfo>,
    children: HashMap<i32, Vec<NodeDefInfo>>,
    next_id: i32,
    pub writes: Vec<(i32, NodeValue)>,
    /// Grid a real console snaps preamp-gain writes to, in dB. The WING does
    /// not hold every half-decibel step at high gain.
    input_gain_step_db: Option<f64>,
    /// Return a deliberately wrong value for the read-back that follows a
    /// write of this id. Reads before the write are unaffected.
    fail_after_write: Option<i32>,
    pending_readback_failure: Option<i32>,
    /// Refuse every write to this id. Used to force a rollback failure after an
    /// earlier band was already written.
    fail_writes_for: Option<i32>,
    /// Apply the next write to this id, then report a timeout instead of the
    /// acknowledgement: a reply that arrives after the transport window.
    delayed_write_reply_for: Option<i32>,
    /// Drop the console link after this many further writes, so the read-back
    /// and the rollback fail as they would on a socket that died mid-apply.
    writes_before_disconnect: Option<usize>,
    link_lost: bool,
    scanned: Vec<DiscoveredConsole>,
}

impl Default for MockTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl MockTransport {
    pub fn new() -> Self {
        Self {
            connected: false,
            values: HashMap::new(),
            names: HashMap::new(),
            defs: HashMap::new(),
            children: HashMap::new(),
            next_id: 1000,
            writes: Vec::new(),
            input_gain_step_db: None,
            fail_after_write: None,
            pending_readback_failure: None,
            fail_writes_for: None,
            delayed_write_reply_for: None,
            writes_before_disconnect: None,
            link_lost: false,
            scanned: Vec::new(),
        }
    }

    /// A small but structurally faithful console: two GEQ FX slots, channels,
    /// aux, bus, main and matrix strips, and both oscillators.
    pub fn standard() -> Self {
        let mut m = Self::new();
        m.scanned = vec![DiscoveredConsole {
            ip: "192.0.2.10".into(),
            name: "FOH".into(),
            model: "WING Compact".into(),
            serial: "TEST-0001".into(),
            firmware: "3.0.5".into(),
        }];
        let ident = m.add_node("/$syscfg/consolename", NodeValue::Text("FOH WING".into()));
        let _ = ident;
        m.add_node("/$syscfg/$firmware", NodeValue::Text("3.0.5".into()));
        m.add_node("/$syscfg/$serial", NodeValue::Text("TEST-0001".into()));

        for (n, name, fx, on) in [
            (1u8, "Lead Vocal", Some(1u8), true),
            (2, "Spare", None, false),
            (3, "OSC Feed", None, false),
        ] {
            m.add_node(&format!("/ch/{n}/name"), NodeValue::Text(name.into()));
            m.add_node(
                &format!("/ch/{n}/preins/ins"),
                NodeValue::Text("NONE".into()),
            );
            m.add_node(&format!("/ch/{n}/preins/on"), NodeValue::Integer(0));
            let token = fx
                .map(|s| format!("FX{s}"))
                .unwrap_or_else(|| "NONE".into());
            m.add_node(&format!("/ch/{n}/postins/ins"), NodeValue::Text(token));
            m.add_node(
                &format!("/ch/{n}/postins/on"),
                NodeValue::Integer(i32::from(on)),
            );
            m.add_node(
                &format!("/ch/{n}/postins/mode"),
                NodeValue::Text("FX".into()),
            );
            m.add_node(&format!("/ch/{n}/mute"), NodeValue::Integer(0));
        }
        m.add_node("/ch/3/in/conn/grp", NodeValue::Text("OSC".into()));
        // Preamp gains and an RTA configuration, so measurement preparation
        // (which reads both) can run against the mock.
        for n in 1..=3u8 {
            m.add_node(&format!("/ch/{n}/in/set/$g"), NodeValue::Float(0.0));
        }
        m.add_node("/cfg/rta/rtasrc", NodeValue::Integer(1));
        m.add_node("/cfg/rta/rtatap", NodeValue::Text("IN".into()));
        m.add_node("/cfg/rta/rtadet", NodeValue::Text("AVG".into()));
        m.add_node("/cfg/rta/rtaauto", NodeValue::Integer(0));
        m.add_node("/cfg/rta/rtadecay", NodeValue::Text("SLOW".into()));

        m.add_node("/aux/1/name", NodeValue::Text("Monitors".into()));
        m.add_node("/aux/1/preins/ins", NodeValue::Text("NONE".into()));
        m.add_node("/aux/1/preins/on", NodeValue::Integer(0));
        m.add_node("/aux/1/postins/ins", NodeValue::Text("NONE".into()));
        m.add_node("/aux/1/postins/on", NodeValue::Integer(0));
        m.add_node("/aux/1/mute", NodeValue::Integer(0));

        m.add_node("/bus/1/name", NodeValue::Text("Main PA".into()));
        m.add_node("/bus/1/preins/ins", NodeValue::Text("NONE".into()));
        m.add_node("/bus/1/preins/on", NodeValue::Integer(0));
        m.add_node("/bus/1/postins/ins", NodeValue::Text("FX2".into()));
        m.add_node("/bus/1/postins/on", NodeValue::Integer(1));
        m.add_node("/bus/1/mute", NodeValue::Integer(0));
        m.add_pia("/bus/1/eq");

        m.add_node("/main/1/name", NodeValue::Text("Main L/R".into()));
        m.add_node("/main/1/postins/ins", NodeValue::Text("NONE".into()));
        m.add_node("/main/1/postins/on", NodeValue::Integer(0));
        m.add_node("/main/1/mute", NodeValue::Integer(0));

        m.add_node("/mtx/1/name", NodeValue::Text("Delay".into()));
        m.add_node("/mtx/1/postins/ins", NodeValue::Text("NONE".into()));
        m.add_node("/mtx/1/postins/on", NodeValue::Integer(0));
        m.add_node("/mtx/1/mute", NodeValue::Integer(0));

        for slot in 1..=16u8 {
            let model = if slot <= 2 { "GEQ" } else { "NONE" };
            let mdl = m.add_node(&format!("/fx/{slot}/mdl"), NodeValue::Text(model.into()));
            if model == "GEQ" {
                m.add_geq(mdl, slot);
            }
        }

        for n in 1..=2u8 {
            m.add_node(
                &format!("/io/in/OSC/{n}/osc/mode"),
                NodeValue::Text("PINK".into()),
            );
            m.add_node(&format!("/io/in/OSC/{n}/osc/f"), NodeValue::Float(1000.0));
            m.add_node(&format!("/io/in/OSC/{n}/osc/lvl"), NodeValue::Float(-20.0));
            m.add_node(&format!("/io/in/OSC/{n}/mute"), NodeValue::Integer(0));
            m.add_node(&format!("/io/in/OSC/{n}/mode"), NodeValue::Text("M".into()));
        }
        m
    }

    fn add_geq(&mut self, mdl_id: i32, slot: u8) {
        let slot_id = 900 + slot as i32;
        let group_id = 500 + slot as i32 * 100;
        let type_id = group_id + 1;
        let trim_id = group_id + 2;
        let base_band = group_id + 10;

        self.add_def(NodeDefInfo {
            id: mdl_id,
            parent_id: slot_id,
            name: "mdl".into(),
            long_name: "MODEL".into(),
            kind: NodeKind::Enum,
            read_only: false,
            min: None,
            max: None,
            steps: None,
            items: vec!["NONE".into(), "GEQ".into()],
        });
        self.add_def(NodeDefInfo {
            id: group_id,
            parent_id: slot_id,
            name: "GEQ".into(),
            long_name: "GRAPHIC EQ".into(),
            kind: NodeKind::Node,
            read_only: false,
            min: None,
            max: None,
            steps: None,
            items: vec![],
        });
        self.add_def(NodeDefInfo {
            id: type_id,
            parent_id: group_id,
            name: "type".into(),
            long_name: "TYPE".into(),
            kind: NodeKind::Enum,
            read_only: false,
            min: None,
            max: None,
            steps: None,
            items: vec!["STD".into(), "TRU".into()],
        });
        self.add_def(NodeDefInfo {
            id: trim_id,
            parent_id: group_id,
            name: "TRIM".into(),
            long_name: "TRIM".into(),
            kind: NodeKind::Float,
            read_only: false,
            min: Some(-15.0),
            max: Some(15.0),
            steps: Some(121),
            items: vec![],
        });
        self.values.insert(type_id, NodeValue::Text("STD".into()));
        self.values.insert(trim_id, NodeValue::Float(0.0));
        for (i, param) in BAND_PARAMS.iter().enumerate() {
            let id = base_band + i as i32;
            self.add_def(NodeDefInfo {
                id,
                parent_id: group_id,
                name: (*param).into(),
                long_name: param.to_ascii_uppercase(),
                kind: NodeKind::Float,
                read_only: false,
                min: Some(-15.0),
                max: Some(15.0),
                steps: Some(121),
                items: vec![],
            });
            self.values.insert(id, NodeValue::Float(0.0));
        }
    }

    fn add_pia(&mut self, eq_path: &str) {
        self.add_pia_with_gain(eq_path, true);
    }

    pub fn add_pia_without_gain(&mut self, eq_path: &str) {
        self.add_pia_with_gain(eq_path, false);
    }

    fn add_pia_with_gain(&mut self, eq_path: &str, with_gain: bool) {
        let eq_id = self.add_node(eq_path, NodeValue::Float(0.0));
        let mdl_id = self.next_id;
        self.add_node(&format!("{eq_path}/mdl"), NodeValue::Text("PIA".into()));
        self.add_def(NodeDefInfo {
            id: mdl_id,
            parent_id: eq_id,
            name: "mdl".into(),
            long_name: "MODEL".into(),
            kind: NodeKind::Enum,
            read_only: false,
            min: None,
            max: None,
            steps: None,
            items: vec!["PIA".into()],
        });
        let mut add_float = |name: &str, value: f64, min: f64, max: f64| {
            let id = self.next_id;
            self.add_node(&format!("{eq_path}/{name}"), NodeValue::Float(value));
            self.add_def(NodeDefInfo {
                id,
                parent_id: eq_id,
                name: name.into(),
                long_name: name.to_ascii_uppercase(),
                kind: NodeKind::Float,
                read_only: false,
                min: Some(min),
                max: Some(max),
                steps: Some(241),
                items: vec![],
            });
            id
        };
        add_float("mix", 100.0, 0.0, 125.0);
        if with_gain {
            add_float("gain", 0.0, -12.0, 12.0);
        }
        for band in geq::PIA_BAND_PARAMS {
            add_float(band, 0.0, -12.0, 12.0);
        }
        let on_id = self.next_id;
        self.add_node(&format!("{eq_path}/on"), NodeValue::Integer(1));
        self.add_def(NodeDefInfo {
            id: on_id,
            parent_id: eq_id,
            name: "on".into(),
            long_name: "ON".into(),
            kind: NodeKind::Integer,
            read_only: false,
            min: Some(0.0),
            max: Some(1.0),
            steps: Some(2),
            items: vec![],
        });
    }

    fn add_node(&mut self, path: &str, value: NodeValue) -> i32 {
        let id = self.next_id;
        self.next_id += 1;
        self.names.insert(path.to_string(), id);
        self.values.insert(id, value);
        id
    }

    fn add_def(&mut self, def: NodeDefInfo) {
        self.children
            .entry(def.parent_id)
            .or_default()
            .push(def.clone());
        self.defs.insert(def.id, def);
    }

    pub fn set(&mut self, path: &str, value: NodeValue) {
        let id = self.names[path];
        self.values.insert(id, value);
    }

    pub fn band_id(&self, slot: u8, band: usize) -> i32 {
        let group_id = 500 + slot as i32 * 100;
        group_id + 10 + band as i32
    }

    pub fn pia_band_id(&self, band: usize) -> i32 {
        self.names[&format!("/bus/1/eq/{}", geq::PIA_BAND_PARAMS[band])]
    }

    /// Make preamp-gain writes snap to `step_db`, emulating firmware that
    /// keeps a coarser gain grid than the half-decibel request.
    pub fn quantize_input_gain(&mut self, step_db: f64) {
        self.input_gain_step_db = Some(step_db);
    }

    /// What the console actually keeps after a float write: preamp gain is
    /// snapped to the emulated gain grid when one is configured.
    fn console_value(&self, id: i32, value: f64) -> f64 {
        let Some(step_db) = self.input_gain_step_db else {
            return value;
        };
        let is_preamp_gain = self
            .names
            .iter()
            .any(|(path, node)| *node == id && path.ends_with("/in/set/$g"));
        if is_preamp_gain {
            (value / step_db).round() * step_db
        } else {
            value
        }
    }

    pub fn fail_readback_after_write(&mut self, id: i32) {
        self.fail_after_write = Some(id);
    }

    /// Reject every write to `id`, so the rollback after a failed read-back
    /// cannot restore that value. Emulates a console that drops the node
    /// between the write and the recovery attempt.
    pub fn fail_writes_for(&mut self, id: i32) {
        self.fail_writes_for = Some(id);
    }

    fn write_refused(&self, id: i32) -> bool {
        self.fail_writes_for == Some(id)
    }

    /// The console takes the next write to `id` but its acknowledgement does
    /// not arrive before the transport gives up.
    pub fn delay_write_reply_for(&mut self, id: i32) {
        self.delayed_write_reply_for = Some(id);
    }

    /// Keep the link for `writes` more writes, then drop it. The next read or
    /// write fails the way a live session fails when the socket closes.
    pub fn disconnect_after_writes(&mut self, writes: usize) {
        self.writes_before_disconnect = Some(writes);
    }

    fn link_error(&self) -> Result<(), WingError> {
        if self.link_lost {
            return Err(WingError::Transport("console disconnected".into()));
        }
        Ok(())
    }

    fn count_write(&mut self) {
        let Some(remaining) = self.writes_before_disconnect else {
            return;
        };
        if remaining <= 1 {
            self.link_lost = true;
            self.writes_before_disconnect = None;
        } else {
            self.writes_before_disconnect = Some(remaining - 1);
        }
    }
}

impl WingTransport for MockTransport {
    fn scan(&mut self) -> Result<Vec<DiscoveredConsole>, WingError> {
        Ok(self.scanned.clone())
    }

    fn connect(&mut self, _host: &str) -> Result<(), WingError> {
        self.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) {
        self.connected = false;
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn node_id(&self, path: &str) -> Option<i32> {
        self.names.get(path).copied()
    }

    fn read_definition(&mut self, id: i32) -> Result<NodeDefInfo, WingError> {
        self.defs
            .get(&id)
            .cloned()
            .ok_or(WingError::UnknownPath(id.to_string()))
    }

    fn read_children(&mut self, parent_id: i32) -> Result<Vec<NodeDefInfo>, WingError> {
        self.link_error()?;
        Ok(self.children.get(&parent_id).cloned().unwrap_or_default())
    }

    fn read_value(&mut self, id: i32) -> Result<NodeValue, WingError> {
        self.link_error()?;
        if self.pending_readback_failure == Some(id) {
            self.pending_readback_failure = None;
            let value = self
                .values
                .get(&id)
                .cloned()
                .unwrap_or(NodeValue::Float(0.0));
            return Ok(match value {
                NodeValue::Float(v) => NodeValue::Float(v + 0.75),
                NodeValue::Integer(v) => NodeValue::Integer(v + 1),
                NodeValue::Text(v) => NodeValue::Text(format!("{v}-stale")),
            });
        }
        self.values.get(&id).cloned().ok_or(WingError::NotFound)
    }

    fn write_float(&mut self, id: i32, value: f64) -> Result<(), WingError> {
        self.link_error()?;
        if self.write_refused(id) {
            return Err(WingError::Timeout);
        }
        self.writes.push((id, NodeValue::Float(value)));
        let stored = self.console_value(id, value);
        self.values.insert(id, NodeValue::Float(stored));
        if self.fail_after_write == Some(id) {
            self.fail_after_write = None;
            self.pending_readback_failure = Some(id);
        }
        self.count_write();
        if self.delayed_write_reply_for == Some(id) {
            self.delayed_write_reply_for = None;
            // The value was stored; only the reply was late.
            return Err(WingError::Timeout);
        }
        Ok(())
    }

    fn write_string(&mut self, id: i32, value: &str) -> Result<(), WingError> {
        self.link_error()?;
        if self.write_refused(id) {
            return Err(WingError::Timeout);
        }
        self.writes.push((id, NodeValue::Text(value.to_string())));
        self.values.insert(id, NodeValue::Text(value.to_string()));
        Ok(())
    }

    fn write_int(&mut self, id: i32, value: i32) -> Result<(), WingError> {
        self.link_error()?;
        if self.write_refused(id) {
            return Err(WingError::Timeout);
        }
        self.writes.push((id, NodeValue::Integer(value)));
        self.values.insert(id, NodeValue::Integer(value));
        Ok(())
    }

    fn set_rta_channel(&mut self, _channel: u8) -> Result<(), WingError> {
        Ok(())
    }

    fn read_rta(&mut self) -> Result<RtaFrame, WingError> {
        Err(WingError::Timeout)
    }
}
