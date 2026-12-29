use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_CHANNEL: u8 = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub city: String,
    pub brightness: u8,
    pub update_min: u64,
    pub night_dim: bool,
    pub yield_dialog: bool,
    pub logo_mode: String,
    pub mirror: bool,
    pub flashes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            city: String::new(),
            brightness: 18,
            update_min: 15,
            night_dim: true,
            yield_dialog: true,
            logo_mode: "Выкл".to_string(),
            mirror: false,
            flashes: true,
        }
    }
}

impl Settings {
    pub fn from_value(val: Option<&Value>) -> Self {
        let mut s = Self::default();
        let Some(obj) = val.and_then(|v| v.as_object()) else {
            return s;
        };

        if let Some(city) = obj.get("city").and_then(|v| v.as_str()) {
            s.city = city.trim().to_string();
        }
        if let Some(b) = obj.get("brightness").and_then(|v| v.as_u64()) {
            s.brightness = (b as u8).clamp(1, MAX_CHANNEL);
        }
        if let Some(u) = obj.get("update_min").and_then(|v| v.as_u64()) {
            s.update_min = u.clamp(5, 60);
        }
        if let Some(v) = obj.get("night_dim").and_then(|v| v.as_bool()) {
            s.night_dim = v;
        }
        if let Some(v) = obj.get("yield_dialog").and_then(|v| v.as_bool()) {
            s.yield_dialog = v;
        }
        if let Some(v) = obj.get("logo_mode").and_then(|v| v.as_str()) {
            s.logo_mode = v.to_string();
        }
        if let Some(v) = obj.get("mirror").and_then(|v| v.as_bool()) {
            s.mirror = v;
        }
        if let Some(v) = obj.get("flashes").and_then(|v| v.as_bool()) {
            s.flashes = v;
        }

        s
    }
}
