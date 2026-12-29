use crate::calibration::CalibrationData;
use crate::config::MAX_CHANNEL;
use crate::framebuffer::{
    BYTES_PER_PIXEL, FB_BYTES, Frame, LOGO_START, PANEL_LED_COUNT, clamp_frame,
};

pub const GRID_W: usize = PANEL_LED_COUNT; // 84
pub const GRID_H: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherEffect {
    Clear,
    Clouds,
    Rain,
    SnowLight,
    Snow,
    Blizzard,
    Storm,
}

impl WeatherEffect {
    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "clear" | "ясно" => Some(Self::Clear),
            "clouds" | "облачно" => Some(Self::Clouds),
            "rain" | "дождь" => Some(Self::Rain),
            "snow_light" | "небольшой снег" => Some(Self::SnowLight),
            "snow" | "снег" => Some(Self::Snow),
            "blizzard" | "метель" => Some(Self::Blizzard),
            "storm" | "гроза" => Some(Self::Storm),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "ясно",
            Self::Clouds => "облачно",
            Self::Rain => "дождь",
            Self::SnowLight => "небольшой снег",
            Self::Snow => "снег",
            Self::Blizzard => "метель",
            Self::Storm => "гроза",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RenderParams {
    pub effect: WeatherEffect,
    pub intensity: f32,    // 0.0..=1.0
    pub wind_ms: f32,      // м/с
    pub wind_dir_deg: f32, // 0..=360
    pub temp_c: f32,       // °C
    pub is_day: bool,
    pub brightness: u8, // 1..=30
    pub night_dim: bool,
    pub is_night_msk: bool,
    pub mirror: bool,
    pub flashes: bool,
    pub logo_mode: LogoMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoMode {
    Off,
    SoftWeather,
    EffectIndicator,
}

impl LogoMode {
    pub fn from_setting(s: &str) -> Self {
        match s.trim() {
            "Мягкий фон погоды" => Self::SoftWeather,
            "Индикатор эффекта" => Self::EffectIndicator,
            _ => Self::Off,
        }
    }
}

impl Default for RenderParams {
    fn default() -> Self {
        Self {
            effect: WeatherEffect::Clear,
            intensity: 0.5,
            wind_ms: 2.0,
            wind_dir_deg: 180.0,
            temp_c: 10.0,
            is_day: true,
            brightness: 18,
            night_dim: true,
            is_night_msk: false,
            mirror: false,
            flashes: true,
            logo_mode: LogoMode::Off,
        }
    }
}

#[derive(Debug, Clone)]
struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    size: f32,
}

pub struct WeatherEngine {
    rng: u64,
    flash_rng: u64,
    tick: u64,
    particles: Vec<Particle>,
    flash_energy: f32,
}

impl WeatherEngine {
    pub fn new(seed: u64) -> Self {
        let base = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        let mut eng = Self {
            rng: base,
            flash_rng: base ^ 0xA5A5_A5A5_5A5A_5A5A,
            tick: 0,
            particles: Vec::with_capacity(128),
            flash_energy: 0.0,
        };
        eng.seed_particles(WeatherEffect::Clear, 0.5, 2.0, 180.0);
        eng
    }

    fn next_u32_from(state: &mut u64) -> u32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        (x >> 32) as u32
    }

    fn next_f32(&mut self) -> f32 {
        (Self::next_u32_from(&mut self.rng) as f32) / (u32::MAX as f32)
    }

    pub(crate) fn step_flash_with_threshold(
        &mut self,
        flashes: bool,
        trigger_threshold: f32,
    ) -> f32 {
        if !flashes {
            self.flash_energy = 0.0;
            return 0.0;
        }
        let roll = (Self::next_u32_from(&mut self.flash_rng) as f32) / (u32::MAX as f32);
        if self.flash_energy <= 0.05 && roll < trigger_threshold {
            self.flash_energy = 1.0;
        }
        let current = self.flash_energy;
        if self.flash_energy > 0.0 {
            self.flash_energy *= 0.72;
            if self.flash_energy < 0.005 {
                self.flash_energy = 0.0;
            }
        }
        current
    }

    fn seed_particles(
        &mut self,
        effect: WeatherEffect,
        intensity: f32,
        wind_ms: f32,
        wind_dir_deg: f32,
    ) {
        let count = match effect {
            WeatherEffect::Clear | WeatherEffect::Clouds => 0,
            WeatherEffect::SnowLight => 18 + (intensity * 18.0) as usize,
            WeatherEffect::Snow => 36 + (intensity * 36.0) as usize,
            WeatherEffect::Rain => 32 + (intensity * 44.0) as usize,
            WeatherEffect::Blizzard => 56 + (intensity * 48.0) as usize,
            WeatherEffect::Storm => 48 + (intensity * 48.0) as usize,
        };

        let dir_sign = if (wind_dir_deg % 360.0) < 180.0 {
            1.0
        } else {
            -1.0
        };
        let wind_vx = dir_sign * (wind_ms.clamp(0.0, 25.0) * 0.45);

        self.particles.clear();
        for _ in 0..count {
            let x = self.next_f32() * (GRID_W as f32);
            let y = self.next_f32() * (GRID_H as f32);
            let (vx, vy, size) = match effect {
                WeatherEffect::Rain | WeatherEffect::Storm => {
                    (wind_vx * 0.3, 1.4 + self.next_f32() * 1.2, 1.0)
                }
                WeatherEffect::SnowLight => (wind_vx * 0.15, 0.25 + self.next_f32() * 0.25, 0.8),
                WeatherEffect::Snow => (wind_vx * 0.25, 0.45 + self.next_f32() * 0.55, 1.2),
                WeatherEffect::Blizzard => {
                    (wind_vx + dir_sign * 1.8, 1.1 + self.next_f32() * 1.1, 1.3)
                }
                WeatherEffect::Clear | WeatherEffect::Clouds => (0.0, 0.0, 1.0),
            };
            self.particles.push(Particle { x, y, vx, vy, size });
        }
    }

    pub fn render_frame(&mut self, params: &RenderParams, cal: &CalibrationData) -> Frame {
        self.tick = self.tick.wrapping_add(1);
        let eff_brightness = if params.night_dim && params.is_night_msk {
            params.brightness.min(6)
        } else {
            params.brightness
        }
        .min(MAX_CHANNEL) as f32;

        let scale = (eff_brightness / MAX_CHANNEL as f32).clamp(0.0, 1.0);
        let cold_bias = if params.temp_c < 0.0 { 1.0 } else { 0.0 };

        let mut grid_r = [0.0f32; GRID_W];
        let mut grid_g = [0.0f32; GRID_W];
        let mut grid_b = [0.0f32; GRID_W];

        match params.effect {
            WeatherEffect::Clear => {
                let t = self.tick as f32 * 0.04;
                for x in 0..GRID_W {
                    let xf = x as f32;
                    if params.is_day {
                        let sun = (-((xf - 42.0) / 14.0).powi(2)).exp();
                        grid_r[x] = (0.35 + sun * 0.65) * scale;
                        grid_g[x] = (0.20 + sun * 0.45) * scale;
                        grid_b[x] = (0.05 + sun * 0.12) * scale;
                    } else {
                        let star = ((xf * 1.7 + t * 2.1).sin() * (xf * 0.6 - t).cos()).max(0.0);
                        let twinkle = if star > 0.72 {
                            (star - 0.72) * 3.5
                        } else {
                            0.05
                        };
                        grid_r[x] = (0.08 + twinkle * 0.5) * scale;
                        grid_g[x] = (0.10 + twinkle * 0.6) * scale;
                        grid_b[x] = (0.22 + twinkle * 0.78) * scale;
                    }
                }
            }
            WeatherEffect::Clouds => {
                let t = self.tick as f32 * 0.025;
                let amp = (0.35 + params.intensity.clamp(0.0, 1.0) * 0.65) * scale;
                for x in 0..GRID_W {
                    let xf = x as f32;
                    let wave =
                        (0.5 + 0.3 * (xf * 0.09 + t).sin() + 0.2 * (xf * 0.19 - t * 0.7).cos())
                            .clamp(0.0, 1.0);
                    let v = wave * amp;
                    grid_r[x] = v * (0.65 - cold_bias * 0.1);
                    grid_g[x] = v * 0.75;
                    grid_b[x] = v * (0.92 + cold_bias * 0.08);
                }
            }
            WeatherEffect::Rain
            | WeatherEffect::SnowLight
            | WeatherEffect::Snow
            | WeatherEffect::Blizzard
            | WeatherEffect::Storm => {
                let wobble_t = self.tick as f32 * 0.08;
                let is_snow = matches!(
                    params.effect,
                    WeatherEffect::SnowLight | WeatherEffect::Snow
                );
                let grid_w_f = GRID_W as f32;
                let grid_h_f = GRID_H as f32;

                // Направление ветра в градусах (0..360): в метеорологии ветер дует *из* указанного направления,
                // поэтому вектор переноса на ленте берём с противоположным знаком по синусу.
                let dir_rad = params.wind_dir_deg.rem_euclid(360.0).to_radians();
                let wind_speed = params.wind_ms.clamp(0.0, 25.0);
                let wind_push = -dir_rad.sin() * (wind_speed * 0.14);
                let gust_boost = if matches!(params.effect, WeatherEffect::Blizzard) {
                    wind_push * 1.35 + wind_push.signum() * 0.65
                } else {
                    wind_push
                };
                let blend = if matches!(params.effect, WeatherEffect::Blizzard) {
                    0.16
                } else {
                    0.08
                };

                let mut rng = self.rng;
                let next_f32 = |state: &mut u64| -> f32 {
                    let mut x = *state;
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    *state = x;
                    (x >> 32) as f32 / (u32::MAX as f32)
                };

                for i in 0..self.particles.len() {
                    let (px, py, pvx, pvy, psize) = {
                        let p = &self.particles[i];
                        (p.x, p.y, p.vx, p.vy, p.size)
                    };

                    let base_vx = match params.effect {
                        WeatherEffect::Rain | WeatherEffect::Storm => gust_boost * 0.45,
                        WeatherEffect::SnowLight => gust_boost * 0.35,
                        WeatherEffect::Snow => gust_boost * 0.55,
                        WeatherEffect::Blizzard => gust_boost,
                        WeatherEffect::Clear | WeatherEffect::Clouds => 0.0,
                    };
                    let smooth_vx = pvx + (base_vx - pvx) * blend;

                    let sway = if is_snow {
                        (wobble_t + py * 0.5).sin() * 0.25
                    } else {
                        0.0
                    };
                    let mut nx = px + smooth_vx + sway;
                    let mut ny = py + pvy;

                    if nx < 0.0 {
                        nx += grid_w_f;
                    } else if nx >= grid_w_f {
                        nx -= grid_w_f;
                    }
                    if ny >= grid_h_f {
                        ny = 0.0;
                        nx = next_f32(&mut rng) * grid_w_f;
                    }

                    {
                        let p = &mut self.particles[i];
                        p.x = nx;
                        p.y = ny;
                        p.vx = smooth_vx;
                    }

                    let col = (nx as usize).min(GRID_W - 1);
                    let weight = (1.0 - (ny / grid_h_f) * 0.35) * psize * scale;
                    match params.effect {
                        WeatherEffect::Rain => {
                            grid_r[col] += weight * 0.25;
                            grid_g[col] += weight * 0.65;
                            grid_b[col] += weight * 1.0;
                        }
                        WeatherEffect::Storm => {
                            grid_r[col] += weight * 0.30;
                            grid_g[col] += weight * 0.55;
                            grid_b[col] += weight * 1.0;
                        }
                        WeatherEffect::SnowLight | WeatherEffect::Snow => {
                            grid_r[col] += weight * 0.85;
                            grid_g[col] += weight * 0.92;
                            grid_b[col] += weight * 1.0;
                        }
                        WeatherEffect::Blizzard => {
                            grid_r[col] += weight * 0.75;
                            grid_g[col] += weight * 0.88;
                            grid_b[col] += weight * 1.0;
                        }
                        _ => {}
                    }
                }
                self.rng = rng;

                if matches!(params.effect, WeatherEffect::Storm) {
                    let flash = self.step_flash_with_threshold(params.flashes, 0.015);
                    if flash > 0.0 {
                        for x in 0..GRID_W {
                            grid_r[x] += flash * scale * 0.9;
                            grid_g[x] += flash * scale * 0.95;
                            grid_b[x] += flash * scale * 1.0;
                        }
                    }
                }
            }
        }

        // Лёгкое горизонтальное размытие на ±1 столбец
        let mut blur_r = grid_r;
        let mut blur_g = grid_g;
        let mut blur_b = grid_b;
        for x in 0..GRID_W {
            let l = x.saturating_sub(1);
            let r = (x + 1).min(GRID_W - 1);
            blur_r[x] = grid_r[x] * 0.6 + (grid_r[l] + grid_r[r]) * 0.2;
            blur_g[x] = grid_g[x] * 0.6 + (grid_g[l] + grid_g[r]) * 0.2;
            blur_b[x] = grid_b[x] * 0.6 + (grid_b[l] + grid_b[r]) * 0.2;
        }

        let mut raw = [0u8; FB_BYTES];
        let max_f = MAX_CHANNEL as f32;
        let mut sum_r = 0.0f32;
        let mut sum_g = 0.0f32;
        let mut sum_b = 0.0f32;

        for logical_x in 0..PANEL_LED_COUNT {
            let Some(phys_idx) = cal.physical_index(logical_x, params.mirror) else {
                continue;
            };
            let r = (blur_r[logical_x] * max_f).clamp(0.0, max_f) as u8;
            let g = (blur_g[logical_x] * max_f).clamp(0.0, max_f) as u8;
            let b = (blur_b[logical_x] * max_f).clamp(0.0, max_f) as u8;
            sum_r += r as f32;
            sum_g += g as f32;
            sum_b += b as f32;

            let base = phys_idx * BYTES_PER_PIXEL;
            raw[base] = r;
            raw[base + 1] = g;
            raw[base + 2] = b;
            raw[base + 3] = 0;
        }

        // Логотип 84..=88
        let logo_rgb = match params.logo_mode {
            LogoMode::Off => [0u8, 0u8, 0u8],
            LogoMode::SoftWeather => {
                let cap = 8.0_f32.min(max_f);
                let n = PANEL_LED_COUNT as f32;
                [
                    ((sum_r / n) * (cap / max_f)).min(cap) as u8,
                    ((sum_g / n) * (cap / max_f)).min(cap) as u8,
                    ((sum_b / n) * (cap / max_f)).min(cap) as u8,
                ]
            }
            LogoMode::EffectIndicator => {
                let n = PANEL_LED_COUNT as f32;
                [
                    (sum_r / n).min(max_f) as u8,
                    (sum_g / n).min(max_f) as u8,
                    (sum_b / n).min(max_f) as u8,
                ]
            }
        };

        for offset in 0..5 {
            let idx = LOGO_START + offset;
            let base = idx * BYTES_PER_PIXEL;
            raw[base] = logo_rgb[0];
            raw[base + 1] = logo_rgb[1];
            raw[base + 2] = logo_rgb[2];
            raw[base + 3] = 0;
        }

        clamp_frame(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storm_flash_triggers_decays_and_respects_clamp() {
        let mut engine = WeatherEngine::new(12345);
        let cal = CalibrationData::default();
        let params = RenderParams {
            effect: WeatherEffect::Storm,
            brightness: MAX_CHANNEL,
            flashes: true,
            ..RenderParams::default()
        };

        // Порог 1.0 гарантированно запускает вспышку на первом шаге
        let peak = engine.step_flash_with_threshold(true, 1.0);
        assert!((peak - 1.0).abs() < f32::EPSILON);

        // Следующие шаги с порогом 0.0 проверяют затухание без новых вспышек
        let decay_1 = engine.step_flash_with_threshold(true, 0.0);
        let decay_2 = engine.step_flash_with_threshold(true, 0.0);
        assert!(decay_1 < peak && decay_1 > 0.70);
        assert!(decay_2 < decay_1);

        // При выключенных flashes энергия сбрасывается в 0
        let off = engine.step_flash_with_threshold(false, 1.0);
        assert_eq!(off, 0.0);

        // Рендер кадра не превышает MAX_CHANNEL и держит W = 0
        let frame = engine.render_frame(&params, &cal);
        for px in frame.chunks_exact(BYTES_PER_PIXEL) {
            assert!(px[0] <= MAX_CHANNEL);
            assert!(px[1] <= MAX_CHANNEL);
            assert!(px[2] <= MAX_CHANNEL);
            assert_eq!(px[3], 0);
        }
    }
}
