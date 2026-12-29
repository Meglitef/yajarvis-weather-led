use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_CHANNEL: u8 = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub city: String,
    pub brightness: u8,
    pub update_min: u64,
    pub stars_start_hour: u8,
    pub stars_end_hour: u8,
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
            stars_start_hour: 19,
            stars_end_hour: 6,
            night_dim: false,
            yield_dialog: false,
            logo_mode: "Выкл".to_string(),
            mirror: false,
            flashes: true,
        }
    }
}

fn parse_u64_value(v: &Value) -> Option<u64> {
    if let Some(u) = v.as_u64() {
        return Some(u);
    }
    if let Some(i) = v.as_i64() {
        return (i >= 0).then_some(i as u64);
    }
    if let Some(f) = v.as_f64() {
        return (f.is_finite() && f >= 0.0).then_some(f.round() as u64);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u64>().ok();
    }
    None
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
        if let Some(b) = obj.get("brightness").and_then(parse_u64_value) {
            s.brightness = b.clamp(1, MAX_CHANNEL as u64) as u8;
        }
        if let Some(u) = obj.get("update_min").and_then(parse_u64_value) {
            s.update_min = u.clamp(5, 60);
        }
        if let Some(h) = obj.get("stars_start_hour").and_then(parse_u64_value) {
            s.stars_start_hour = h.min(23) as u8;
        }
        if let Some(h) = obj.get("stars_end_hour").and_then(parse_u64_value) {
            s.stars_end_hour = h.min(23) as u8;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_clamps_settings_including_starry_hours() {
        let raw = json!({
            "city": " Саранск ",
            "brightness": 300,
            "update_min": 2,
            "stars_start_hour": 21,
            "stars_end_hour": "5",
            "night_dim": true,
            "yield_dialog": false,
            "mirror": true,
            "flashes": false
        });
        let s = Settings::from_value(Some(&raw));
        assert_eq!(s.city, "Саранск");
        assert_eq!(s.brightness, MAX_CHANNEL);
        assert_eq!(s.update_min, 5);
        assert_eq!(s.stars_start_hour, 21);
        assert_eq!(s.stars_end_hour, 5);
        assert!(s.night_dim);
        assert!(!s.yield_dialog);
        assert!(s.mirror);
        assert!(!s.flashes);
    }
}
