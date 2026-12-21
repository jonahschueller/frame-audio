use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceId, Host};

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    /// Stable id (`DeviceId` in its `Display` form), safe to persist.
    pub id: String,
    pub name: String,
    pub input_channels: u16,
    pub output_channels: u16,
    pub input_rate: Option<u32>,
    pub output_rate: Option<u32>,
}

impl DeviceInfo {
    fn from_device(device: &Device) -> Option<Self> {
        let id = device.id().ok()?.to_string();
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| id.clone());
        let input = device.default_input_config().ok();
        let output = device.default_output_config().ok();
        Some(Self {
            id,
            name,
            input_channels: input.as_ref().map_or(0, |c| c.channels()),
            output_channels: output.as_ref().map_or(0, |c| c.channels()),
            input_rate: input.map(|c| c.sample_rate()),
            output_rate: output.map(|c| c.sample_rate()),
        })
    }
}

pub fn list(host: &Host) -> Vec<DeviceInfo> {
    let mut out: Vec<DeviceInfo> = host
        .devices()
        .map(|it| it.filter_map(|d| DeviceInfo::from_device(&d)).collect())
        .unwrap_or_default();
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

pub fn by_id(host: &Host, id: &str) -> Option<Device> {
    let id: DeviceId = id.parse().ok()?;
    host.device_by_id(&id)
}

/// Resolves a user-supplied device reference: an exact id, else a
/// case-insensitive substring of the device name.
pub fn find<'a>(devices: &'a [DeviceInfo], query: &str) -> Option<&'a DeviceInfo> {
    let q = query.to_lowercase();
    devices
        .iter()
        .find(|d| d.id == query)
        .or_else(|| devices.iter().find(|d| d.name.to_lowercase() == q))
        .or_else(|| devices.iter().find(|d| d.name.to_lowercase().contains(&q)))
}

/// Selectable input channel sets for a device: stereo pairs first, then
/// each channel on its own (mono, sent to both output sides).
pub fn channel_options(channels: u16) -> Vec<Vec<u16>> {
    let mut opts: Vec<Vec<u16>> = (0..channels / 2).map(|p| vec![p * 2, p * 2 + 1]).collect();
    opts.extend((0..channels).map(|c| vec![c]));
    opts
}

/// Human label for a 0-based channel set, e.g. `[2, 3]` -> "3–4".
pub fn channel_label(channels: &[u16]) -> String {
    channels
        .iter()
        .map(|c| (c + 1).to_string())
        .collect::<Vec<_>>()
        .join("–")
}
