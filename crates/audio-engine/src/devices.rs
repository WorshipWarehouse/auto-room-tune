//! Input-device enumeration. With the intended rig the capture endpoint is the
//! WING's USB audio interface, whose channels carry WING input channels. The app
//! still enumerates every CoreAudio input so another interface can be used, and
//! never assumes that a console strip is audible without an explicit selection.

use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

use crate::AudioError;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDeviceInfo {
    /// Host-provided stable identifier, used for persistence.
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub default_sample_rate: u32,
    pub sample_format: String,
    pub manufacturer: Option<String>,
}

pub fn input_devices() -> Result<Vec<InputDeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());

    let devices = host
        .input_devices()
        .map_err(|e| AudioError::Host(e.to_string()))?;

    let mut out = Vec::new();
    for device in devices {
        let id = match device.id() {
            Ok(id) => id.to_string(),
            Err(_) => continue,
        };
        let description = device.description().ok();
        let name = description
            .as_ref()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|| device.to_string());
        let manufacturer = description.and_then(|d| d.manufacturer().map(str::to_string));
        let (channels, sample_rate, sample_format) = match device.default_input_config() {
            Ok(cfg) => (
                cfg.channels(),
                cfg.sample_rate(),
                format!("{:?}", cfg.sample_format()),
            ),
            Err(_) => (0, 0, "unavailable".into()),
        };
        out.push(InputDeviceInfo {
            is_default: default_id.as_deref() == Some(id.as_str()),
            id,
            name,
            channels,
            default_sample_rate: sample_rate,
            sample_format,
            manufacturer,
        });
    }

    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

/// The default input endpoint, if macOS has one.
pub fn default_input_id() -> Option<String> {
    let host = cpal::default_host();
    host.default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string())
}
