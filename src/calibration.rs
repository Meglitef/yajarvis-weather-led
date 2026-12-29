use crate::framebuffer::{LOGO_START, PANEL_LED_COUNT};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

pub const CALIBRATION_FILE: &str = "calibration.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Direct,
    Mirror,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuickZone {
    FullPanel,
    LeftCorner,
    Center,
    RightCorner,
    Logo,
}

impl QuickZone {
    pub fn indices(self) -> &'static [usize] {
        match self {
            Self::FullPanel => &[0, 83],
            Self::LeftCorner => &[0, 13],
            Self::Center => &[35, 48],
            Self::RightCorner => &[70, 83],
            Self::Logo => &[LOGO_START, 88],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CalibrationData {
    pub orientation: Orientation,
    pub logo_enabled: bool,
    pub logo_mirror: bool,
    pub map: Vec<usize>,
    pub dead: Vec<bool>,
}

impl Default for CalibrationData {
    fn default() -> Self {
        Self {
            orientation: Orientation::Direct,
            logo_enabled: false,
            logo_mirror: false,
            map: (0..PANEL_LED_COUNT).collect(),
            dead: vec![false; PANEL_LED_COUNT],
        }
    }
}

impl CalibrationData {
    pub fn load_or_default(dir: &Path) -> Self {
        let path = dir.join(CALIBRATION_FILE);
        let Ok(content) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let Ok(mut data) = serde_json::from_str::<Self>(&content) else {
            return Self::default();
        };
        data.normalize();
        data
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let path = dir.join(CALIBRATION_FILE);
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, json)
    }

    pub fn normalize(&mut self) {
        if self.map.len() != PANEL_LED_COUNT {
            self.map = (0..PANEL_LED_COUNT).collect();
        }
        for idx in &mut self.map {
            if *idx >= PANEL_LED_COUNT {
                *idx = 0;
            }
        }
        if self.dead.len() != PANEL_LED_COUNT {
            self.dead = vec![false; PANEL_LED_COUNT];
        }
    }

    pub fn reset_map(&mut self) {
        self.orientation = Orientation::Direct;
        self.logo_mirror = false;
        self.map = (0..PANEL_LED_COUNT).collect();
        self.dead = vec![false; PANEL_LED_COUNT];
    }

    pub fn set_single_mapping(&mut self, logical_idx: usize, physical_idx: usize) -> bool {
        if logical_idx >= PANEL_LED_COUNT || physical_idx >= PANEL_LED_COUNT {
            return false;
        }
        self.map[logical_idx] = physical_idx;
        self.dead[logical_idx] = false;
        true
    }

    pub fn mark_dead(&mut self, logical_idx: usize, is_dead: bool) -> bool {
        if logical_idx >= PANEL_LED_COUNT {
            return false;
        }
        self.dead[logical_idx] = is_dead;
        true
    }

    pub fn physical_index(&self, logical_idx: usize, extra_mirror: bool) -> Option<usize> {
        if logical_idx >= PANEL_LED_COUNT || self.dead.get(logical_idx).copied().unwrap_or(false) {
            return None;
        }
        let mut idx = self.map.get(logical_idx).copied().unwrap_or(logical_idx) % PANEL_LED_COUNT;
        let mirrored = matches!(self.orientation, Orientation::Mirror) ^ extra_mirror;
        if mirrored {
            idx = (PANEL_LED_COUNT - 1) - idx;
        }
        Some(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_save_load_and_mirror() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("yajarvis_cal_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let mut cal = CalibrationData::default();
        cal.orientation = Orientation::Mirror;
        cal.logo_enabled = true;
        assert!(cal.set_single_mapping(0, 5));
        assert!(cal.mark_dead(2, true));

        cal.save(&dir).unwrap();
        let loaded = CalibrationData::load_or_default(&dir);

        assert_eq!(loaded, cal);
        assert_eq!(
            loaded.physical_index(0, false),
            Some(PANEL_LED_COUNT - 1 - 5)
        );
        assert_eq!(loaded.physical_index(2, false), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
