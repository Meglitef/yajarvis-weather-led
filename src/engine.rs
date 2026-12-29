use crate::calibration::CalibrationData;
use crate::config::MAX_CHANNEL;
use crate::framebuffer::{
    BYTES_PER_PIXEL, FB_BYTES, Frame, LOGO_START, PANEL_LED_COUNT, clamp_frame,
};

pub const GRID_W: usize = PANEL_LED_COUNT; // 84
pub const GRID_H: usize = 16;

const STORM_PERIOD_TICKS: u32 = 300; // ~10 секунд при 30 FPS (33 мс/тик)
const STORM_FIRST_FLASH_TICK: u32 = 30; // ~1 секунда после входа в грозу

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherEffect {
    Clear,
    Clouds,
    LightRain,
    Rain,
    HeavyRain,
    Storm,
    SnowLight,
    Snow,
    HeavySnow,
    Blizzard,
}

impl WeatherEffect {
    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "clear" | "ясно" => Some(Self::Clear),
            "clouds" | "облачно" => Some(Self::Clouds),
            "light_rain" | "rain_light" | "небольшой дождь" => Some(Self::LightRain),
            "rain" | "дождь" => Some(Self::Rain),
            "heavy_rain" | "rain_heavy" | "сильный дождь" | "ливень" => {
                Some(Self::HeavyRain)
            }
            "storm" | "гроза" => Some(Self::Storm),
            "snow_light" | "light_snow" | "небольшой снег" => Some(Self::SnowLight),
            "snow" | "снег" => Some(Self::Snow),
            "snow_heavy" | "heavy_snow" | "сильный снег" => Some(Self::HeavySnow),
            "blizzard" | "метель" => Some(Self::Blizzard),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "ясно",
            Self::Clouds => "облачно",
            Self::LightRain => "небольшой дождь",
            Self::Rain => "дождь",
            Self::HeavyRain => "сильный дождь",
            Self::Storm => "гроза",
            Self::SnowLight => "небольшой снег",
            Self::Snow => "снег",
            Self::HeavySnow => "сильный снег",
            Self::Blizzard => "метель",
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
    speed: f32,
    life: f32,  // < 0.0 — пауза до появления, 0.0..1.0 — активная фаза
    decay: f32, // скорость прохождения life за тик
    depth: f32, // слой яркости 0.45..=1.0
    phase: f32, // индивидуальная фаза покачивания
}

#[derive(Debug, Clone)]
struct Star {
    pos: usize,
    phase: f32,
    speed: f32,
    peak: f32,
}

pub struct WeatherEngine {
    rng: u64,
    tick: u64,
    active_effect: Option<WeatherEffect>,
    particles: Vec<Particle>,
    stars: Vec<Star>,
    storm_ticks: u32,
    storm_edge: usize,
    flash_tick: Option<u8>,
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
            tick: 0,
            active_effect: None,
            particles: Vec::with_capacity(64),
            stars: Vec::with_capacity(18),
            storm_ticks: 0,
            storm_edge: 0,
            flash_tick: None,
        };
        eng.seed_stars();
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

    fn seed_stars(&mut self) {
        self.stars.clear();
        // 16 звёзд распределены равномерно по 84 диодам с небольшим случайным сдвигом
        let count = 16usize;
        let step = GRID_W as f32 / count as f32;
        for i in 0..count {
            let jitter = self.next_f32() * (step * 0.65);
            let pos = ((i as f32 * step + jitter) as usize).min(GRID_W - 1);
            let phase = self.next_f32() * std::f32::consts::TAU;
            let speed = 0.035 + self.next_f32() * 0.075;
            let peak = 0.78 + self.next_f32() * 0.22;
            self.stars.push(Star {
                pos,
                phase,
                speed,
                peak,
            });
        }
    }

    fn seed_particles(&mut self, effect: WeatherEffect) {
        self.particles.clear();
        self.storm_ticks = 0;
        self.flash_tick = None;

        let count = match effect {
            WeatherEffect::Clear | WeatherEffect::Clouds => 0,
            WeatherEffect::LightRain => 5,
            WeatherEffect::Rain => 12,
            WeatherEffect::HeavyRain => 22,
            WeatherEffect::Storm => 28,
            WeatherEffect::SnowLight => 6,
            WeatherEffect::Snow => 15,
            WeatherEffect::HeavySnow => 42,
            WeatherEffect::Blizzard => 9, // меньше чем в Snow, но сильно быстрее
        };

        for idx in 0..count {
            let x = self.next_f32() * (GRID_W as f32);
            let phase = self.next_f32() * std::f32::consts::TAU;
            let (speed, life, decay, depth) = match effect {
                WeatherEffect::LightRain => (
                    0.04 + self.next_f32() * 0.04,
                    -self.next_f32() * 0.7 + self.next_f32() * 0.7,
                    0.022 + self.next_f32() * 0.012,
                    0.82 + self.next_f32() * 0.18,
                ),
                WeatherEffect::Rain => (
                    0.08 + self.next_f32() * 0.07,
                    self.next_f32() * 1.15 - 0.15,
                    0.030 + self.next_f32() * 0.016,
                    0.78 + self.next_f32() * 0.22,
                ),
                WeatherEffect::HeavyRain => (
                    0.15 + self.next_f32() * 0.11,
                    self.next_f32(),
                    0.042 + self.next_f32() * 0.022,
                    0.75 + self.next_f32() * 0.25,
                ),
                WeatherEffect::Storm => (
                    0.22 + self.next_f32() * 0.20,
                    self.next_f32(),
                    0.055 + self.next_f32() * 0.035,
                    0.65 + self.next_f32() * 0.35,
                ),
                WeatherEffect::SnowLight => (
                    0.030 + self.next_f32() * 0.035,
                    self.next_f32() * 1.2 - 0.2,
                    0.008 + self.next_f32() * 0.006,
                    0.78 + self.next_f32() * 0.22,
                ),
                WeatherEffect::Snow => (
                    0.055 + self.next_f32() * 0.055,
                    self.next_f32(),
                    0.010 + self.next_f32() * 0.008,
                    0.68 + self.next_f32() * 0.32,
                ),
                WeatherEffect::HeavySnow => {
                    // Два слоя глубины: дальние тусклее, ближние ярче
                    let is_front = idx % 2 == 0;
                    let depth = if is_front {
                        0.82 + self.next_f32() * 0.18
                    } else {
                        0.42 + self.next_f32() * 0.22
                    };
                    let speed = if is_front {
                        0.08 + self.next_f32() * 0.07
                    } else {
                        0.045 + self.next_f32() * 0.04
                    };
                    (
                        speed,
                        self.next_f32(),
                        0.012 + self.next_f32() * 0.010,
                        depth,
                    )
                }
                WeatherEffect::Blizzard => (
                    0.58 + self.next_f32() * 0.42,
                    self.next_f32(),
                    0.018 + self.next_f32() * 0.014,
                    0.82 + self.next_f32() * 0.18,
                ),
                WeatherEffect::Clear | WeatherEffect::Clouds => (0.0, 0.0, 0.0, 1.0),
            };
            self.particles.push(Particle {
                x,
                speed,
                life,
                decay,
                depth,
                phase,
            });
        }
    }

    fn edge_range(edge: usize) -> (usize, usize) {
        // 4 разных края панели по очереди (0..84)
        match edge % 4 {
            0 => (0, 17),
            1 => (66, 83),
            2 => (20, 37),
            _ => (46, 63),
        }
    }

    fn step_storm_lightning(&mut self, flashes: bool) -> (f32, usize) {
        if !flashes {
            self.flash_tick = None;
            return (0.0, self.storm_edge);
        }

        self.storm_ticks = self.storm_ticks.wrapping_add(1);
        let due = self.storm_ticks == STORM_FIRST_FLASH_TICK
            || (self.storm_ticks > STORM_FIRST_FLASH_TICK
                && (self.storm_ticks - STORM_FIRST_FLASH_TICK) % STORM_PERIOD_TICKS == 0);

        if due {
            self.flash_tick = Some(0);
        }

        let current_edge = self.storm_edge;
        let Some(ft) = self.flash_tick else {
            return (0.0, current_edge);
        };

        // Резкий двойной разряд молнии (~330 мс)
        let energy = match ft {
            0 | 1 => 1.0,
            2 | 3 => 0.14,
            4 | 5 => 0.96,
            6 => 0.55,
            7 => 0.25,
            8 => 0.10,
            _ => 0.0,
        };

        if ft >= 9 {
            self.flash_tick = None;
            self.storm_edge = (self.storm_edge + 1) % 4;
        } else {
            self.flash_tick = Some(ft + 1);
        }

        (energy, current_edge)
    }

    fn blend_pixel(
        grid_r: &mut [f32; GRID_W],
        grid_g: &mut [f32; GRID_W],
        grid_b: &mut [f32; GRID_W],
        idx: usize,
        color: [f32; 3],
        alpha: f32,
    ) {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.0 || idx >= GRID_W {
            return;
        }
        grid_r[idx] = grid_r[idx] * (1.0 - a) + color[0] * a;
        grid_g[idx] = grid_g[idx] * (1.0 - a) + color[1] * a;
        grid_b[idx] = grid_b[idx] * (1.0 - a) + color[2] * a;
    }

    fn draw_subpixel_dot(
        grid_r: &mut [f32; GRID_W],
        grid_g: &mut [f32; GRID_W],
        grid_b: &mut [f32; GRID_W],
        x: f32,
        color: [f32; 3],
        alpha: f32,
    ) {
        let wrapped = x.rem_euclid(GRID_W as f32);
        let i0 = (wrapped.floor() as usize) % GRID_W;
        let i1 = (i0 + 1) % GRID_W;
        let frac = wrapped - wrapped.floor();
        Self::blend_pixel(grid_r, grid_g, grid_b, i0, color, alpha * (1.0 - frac));
        Self::blend_pixel(grid_r, grid_g, grid_b, i1, color, alpha * frac);
    }

    pub fn render_frame(&mut self, params: &RenderParams, cal: &CalibrationData) -> Frame {
        self.tick = self.tick.wrapping_add(1);

        if self.active_effect != Some(params.effect) {
            self.active_effect = Some(params.effect);
            self.seed_particles(params.effect);
        }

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
        let mut apply_soft_blur = false;

        let wind_speed = params.wind_ms.clamp(0.0, 25.0);
        let dir_rad = params.wind_dir_deg.rem_euclid(360.0).to_radians();
        let raw_dir = -dir_rad.sin();
        let wind_sign = if raw_dir.abs() < 0.2 {
            1.0
        } else {
            raw_dir.signum()
        };
        let wind_factor = 1.0 + (wind_speed / 12.0).min(1.6);

        match params.effect {
            WeatherEffect::Clear => {
                if params.is_day {
                    apply_soft_blur = true;
                    for x in 0..GRID_W {
                        let xf = x as f32;
                        let sun = (-((xf - 42.0) / 14.0).powi(2)).exp();
                        grid_r[x] = (0.35 + sun * 0.65) * scale;
                        grid_g[x] = (0.20 + sun * 0.45) * scale;
                        grid_b[x] = (0.05 + sun * 0.12) * scale;
                    }
                } else {
                    // Вечер/ночь: яркие золотые мерцающие звёзды на чисто чёрном фоне
                    let t = self.tick as f32;
                    for star in &self.stars {
                        let wave = 0.5 + 0.5 * (t * star.speed + star.phase).sin();
                        let sparkle = wave.powf(2.4) * star.peak;
                        if sparkle > 0.04 {
                            let v = sparkle * scale;
                            grid_r[star.pos] = v * 1.0;
                            grid_g[star.pos] = v * 0.72;
                            grid_b[star.pos] = v * 0.08;
                        }
                    }
                }
            }
            WeatherEffect::Clouds => {
                // Текущая анимация облачности сохранена без изменений
                apply_soft_blur = true;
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
            WeatherEffect::LightRain | WeatherEffect::Rain | WeatherEffect::HeavyRain => {
                let t = self.tick as f32 * 0.02;
                let (bg_base, wait_max, drop_core, drop_halo) = match params.effect {
                    WeatherEffect::LightRain => (
                        [0.0, 0.0, 0.0], // чёрный фон
                        0.60,
                        [0.02, 0.65, 1.0],
                        [0.0, 0.34, 0.72],
                    ),
                    WeatherEffect::Rain => (
                        [0.24, 0.25, 0.27], // серо-белый фон
                        0.18,
                        [0.0, 0.60, 1.0],
                        [0.0, 0.34, 0.76],
                    ),
                    _ => (
                        [0.10, 0.10, 0.12], // тёмно-серый фон
                        0.05,
                        [0.03, 0.68, 1.0],
                        [0.0, 0.38, 0.80],
                    ),
                };

                for x in 0..GRID_W {
                    let shimmer = if matches!(params.effect, WeatherEffect::LightRain) {
                        0.0
                    } else {
                        0.015 * (x as f32 * 0.15 + t).sin()
                    };
                    grid_r[x] = (bg_base[0] + shimmer).max(0.0) * scale;
                    grid_g[x] = (bg_base[1] + shimmer).max(0.0) * scale;
                    grid_b[x] = (bg_base[2] + shimmer).max(0.0) * scale;
                }

                let core_scaled = [
                    drop_core[0] * scale,
                    drop_core[1] * scale,
                    drop_core[2] * scale,
                ];
                let halo_scaled = [
                    drop_halo[0] * scale,
                    drop_halo[1] * scale,
                    drop_halo[2] * scale,
                ];

                let mut rng = self.rng;
                for p in &mut self.particles {
                    p.life += p.decay * (0.85 + 0.25 * wind_factor);
                    if p.life >= 1.0 {
                        p.x = (Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32)
                            * (GRID_W as f32);
                        p.life =
                            -(Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32) * wait_max;
                        continue;
                    }
                    if p.life < 0.0 {
                        continue;
                    }

                    p.x = (p.x + wind_sign * p.speed * wind_factor).rem_euclid(GRID_W as f32);

                    // Быстрый удар капли + плавное затухание
                    let env = if p.life < 0.16 {
                        p.life / 0.16
                    } else {
                        (1.0 - (p.life - 0.16) / 0.84).powf(1.35)
                    };
                    let strength = (env * p.depth).clamp(0.0, 1.0);
                    let center = (p.x.round() as usize) % GRID_W;
                    let left = (center + GRID_W - 1) % GRID_W;
                    let right = (center + 1) % GRID_W;

                    // Крупная капля: яркое ядро + заметный ореол на соседних диодах
                    Self::blend_pixel(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        center,
                        core_scaled,
                        strength,
                    );
                    Self::blend_pixel(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        left,
                        halo_scaled,
                        strength * 0.58,
                    );
                    Self::blend_pixel(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        right,
                        halo_scaled,
                        strength * 0.58,
                    );

                    if matches!(params.effect, WeatherEffect::HeavyRain) {
                        let tail = if wind_sign >= 0.0 {
                            (center + GRID_W - 2) % GRID_W
                        } else {
                            (center + 2) % GRID_W
                        };
                        Self::blend_pixel(
                            &mut grid_r,
                            &mut grid_g,
                            &mut grid_b,
                            tail,
                            halo_scaled,
                            strength * 0.28,
                        );
                    }
                }
                self.rng = rng;
            }
            WeatherEffect::Storm => {
                // Тёмный сине-фиолетовый фон
                let t = self.tick as f32 * 0.03;
                for x in 0..GRID_W {
                    let wave = 0.02 * (x as f32 * 0.14 - t).sin();
                    grid_r[x] = (0.13 + wave * 0.7).max(0.0) * scale;
                    grid_g[x] = (0.04 + wave * 0.3).max(0.0) * scale;
                    grid_b[x] = (0.25 + wave).max(0.0) * scale;
                }

                // Множество мелких бело-голубых капель (1 LED)
                let drop_color = [0.64 * scale, 0.86 * scale, 1.0 * scale];
                let mut rng = self.rng;
                for p in &mut self.particles {
                    p.life += p.decay * (0.9 + 0.3 * wind_factor);
                    if p.life >= 1.0 {
                        p.x = (Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32)
                            * (GRID_W as f32);
                        p.life = 0.0;
                    }
                    p.x = (p.x + wind_sign * p.speed * wind_factor).rem_euclid(GRID_W as f32);
                    let env = (1.0 - (p.life - 0.5).abs() * 2.0).clamp(0.0, 1.0);
                    let idx = (p.x as usize) % GRID_W;
                    Self::blend_pixel(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        idx,
                        drop_color,
                        env * p.depth,
                    );
                }
                self.rng = rng;

                // Яркие резкие белые вспышки молнии по разным краям каждые 10 секунд
                let (flash, edge) = self.step_storm_lightning(params.flashes);
                if flash > 0.0 {
                    let (start, end) = Self::edge_range(edge);
                    let white = [scale, scale, scale];
                    for x in 0..GRID_W {
                        let local_alpha = if x >= start && x <= end {
                            flash
                        } else if x + 2 >= start && x <= end + 2 {
                            flash * 0.45
                        } else {
                            flash * 0.10
                        };
                        Self::blend_pixel(
                            &mut grid_r,
                            &mut grid_g,
                            &mut grid_b,
                            x,
                            white,
                            local_alpha,
                        );
                    }
                }
            }
            WeatherEffect::SnowLight | WeatherEffect::Snow | WeatherEffect::HeavySnow => {
                let t = self.tick as f32 * 0.04;
                let bg = match params.effect {
                    WeatherEffect::SnowLight => [0.0, 0.0, 0.0], // чёрный фон
                    WeatherEffect::Snow => [0.0, 0.16, 0.34],    // сине-голубой фон
                    _ => [0.02, 0.18, 0.36],                     // сине-голубой фон
                };
                for x in 0..GRID_W {
                    grid_r[x] = bg[0] * scale;
                    grid_g[x] = bg[1] * scale;
                    grid_b[x] = bg[2] * scale;
                }

                let flake_color = [0.96 * scale, 0.98 * scale, 1.0 * scale];
                let mut rng = self.rng;
                for p in &mut self.particles {
                    p.life += p.decay;
                    if p.life >= 1.0 {
                        p.x = (Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32)
                            * (GRID_W as f32);
                        p.life = if matches!(params.effect, WeatherEffect::SnowLight) {
                            -(Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32) * 0.25
                        } else {
                            0.0
                        };
                        continue;
                    }
                    if p.life < 0.0 {
                        continue;
                    }

                    let sway = (t + p.phase).sin() * 0.035;
                    let drift = wind_sign * p.speed * (0.75 + 0.35 * wind_factor);
                    p.x = (p.x + drift + sway).rem_euclid(GRID_W as f32);

                    // Мягкое появление и угасание каждой снежинки
                    let env = if p.life < 0.18 {
                        p.life / 0.18
                    } else if p.life > 0.82 {
                        (1.0 - p.life) / 0.18
                    } else {
                        1.0
                    };
                    Self::draw_subpixel_dot(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        p.x,
                        flake_color,
                        env * p.depth,
                    );
                }
                self.rng = rng;
            }
            WeatherEffect::Blizzard => {
                // Холодный фон с бегущим порывом ветра
                let t = self.tick as f32 * 0.16;
                for x in 0..GRID_W {
                    let gust = 0.035 * (x as f32 * 0.18 - wind_sign * t).sin();
                    grid_r[x] = (0.02 + gust.max(0.0) * 0.6) * scale;
                    grid_g[x] = (0.12 + gust * 0.8).max(0.0) * scale;
                    grid_b[x] = (0.28 + gust).max(0.0) * scale;
                }

                // Меньше снежинок, чем при обычном снеге, но скорость намного выше
                let head_color = [1.0 * scale, 1.0 * scale, 1.0 * scale];
                let tail_color = [0.45 * scale, 0.72 * scale, 0.95 * scale];
                let gust_mult = 1.0 + 0.35 * (self.tick as f32 * 0.09).sin().abs();
                let mut rng = self.rng;

                for p in &mut self.particles {
                    p.life += p.decay;
                    if p.life >= 1.0 {
                        p.life = 0.0;
                        p.speed =
                            0.58 + (Self::next_u32_from(&mut rng) as f32 / u32::MAX as f32) * 0.42;
                    }
                    let step = wind_sign * p.speed * (1.25 + 0.55 * wind_factor) * gust_mult;
                    p.x = (p.x + step).rem_euclid(GRID_W as f32);

                    Self::draw_subpixel_dot(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        p.x,
                        head_color,
                        p.depth,
                    );
                    Self::draw_subpixel_dot(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        p.x - wind_sign * 1.0,
                        tail_color,
                        p.depth * 0.50,
                    );
                    Self::draw_subpixel_dot(
                        &mut grid_r,
                        &mut grid_g,
                        &mut grid_b,
                        p.x - wind_sign * 2.0,
                        tail_color,
                        p.depth * 0.22,
                    );
                }
                self.rng = rng;
            }
        }

        let (out_r, out_g, out_b) = if apply_soft_blur {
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
            (blur_r, blur_g, blur_b)
        } else {
            (grid_r, grid_g, grid_b)
        };

        let mut raw = [0u8; FB_BYTES];
        let max_f = MAX_CHANNEL as f32;
        let mut sum_r = 0.0f32;
        let mut sum_g = 0.0f32;
        let mut sum_b = 0.0f32;

        for logical_x in 0..PANEL_LED_COUNT {
            let Some(phys_idx) = cal.physical_index(logical_x, params.mirror) else {
                continue;
            };
            let r = (out_r[logical_x] * max_f).round().clamp(0.0, max_f) as u8;
            let g = (out_g[logical_x] * max_f).round().clamp(0.0, max_f) as u8;
            let b = (out_b[logical_x] * max_f).round().clamp(0.0, max_f) as u8;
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
                    ((sum_r / n) * (cap / max_f)).round().min(cap) as u8,
                    ((sum_g / n) * (cap / max_f)).round().min(cap) as u8,
                    ((sum_b / n) * (cap / max_f)).round().min(cap) as u8,
                ]
            }
            LogoMode::EffectIndicator => {
                let n = PANEL_LED_COUNT as f32;
                [
                    (sum_r / n).round().min(max_f) as u8,
                    (sum_g / n).round().min(max_f) as u8,
                    (sum_b / n).round().min(max_f) as u8,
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
    fn storm_lightning_cycles_edges_every_10s_and_respects_clamp() {
        let mut engine = WeatherEngine::new(12345);
        let cal = CalibrationData::default();
        let params = RenderParams {
            effect: WeatherEffect::Storm,
            brightness: MAX_CHANNEL,
            flashes: true,
            ..RenderParams::default()
        };

        // Первая вспышка на краю 0 на тике STORM_FIRST_FLASH_TICK
        let mut first_edge = None;
        for _ in 0..STORM_FIRST_FLASH_TICK {
            let (e, edge) = engine.step_storm_lightning(true);
            if e > 0.9 {
                first_edge = Some(edge);
            }
        }
        assert_eq!(first_edge, Some(0));

        // Дожидаемся следующей вспышки через 10 секунд — должен смениться край на 1
        let mut second_edge = None;
        for _ in 0..STORM_PERIOD_TICKS {
            let (e, edge) = engine.step_storm_lightning(true);
            if e > 0.9 && edge != 0 {
                second_edge = Some(edge);
                break;
            }
        }
        assert_eq!(second_edge, Some(1));

        // Рендер всех эффектов не превышает MAX_CHANNEL и держит W = 0
        for fx in [
            WeatherEffect::Clear,
            WeatherEffect::Clouds,
            WeatherEffect::LightRain,
            WeatherEffect::Rain,
            WeatherEffect::HeavyRain,
            WeatherEffect::Storm,
            WeatherEffect::SnowLight,
            WeatherEffect::Snow,
            WeatherEffect::HeavySnow,
            WeatherEffect::Blizzard,
        ] {
            let p = RenderParams {
                effect: fx,
                is_day: fx != WeatherEffect::Clear,
                ..params
            };
            let frame = engine.render_frame(&p, &cal);
            for px in frame.chunks_exact(BYTES_PER_PIXEL) {
                assert!(px[0] <= MAX_CHANNEL);
                assert!(px[1] <= MAX_CHANNEL);
                assert!(px[2] <= MAX_CHANNEL);
                assert_eq!(px[3], 0);
            }
        }
    }

    #[test]
    fn particles_reseed_when_effect_changes() {
        let mut engine = WeatherEngine::new(42);
        let cal = CalibrationData::default();
        let _ = engine.render_frame(
            &RenderParams {
                effect: WeatherEffect::Snow,
                ..RenderParams::default()
            },
            &cal,
        );
        let snow_count = engine.particles.len();

        let _ = engine.render_frame(
            &RenderParams {
                effect: WeatherEffect::HeavySnow,
                ..RenderParams::default()
            },
            &cal,
        );
        let heavy_snow_count = engine.particles.len();

        let _ = engine.render_frame(
            &RenderParams {
                effect: WeatherEffect::Blizzard,
                ..RenderParams::default()
            },
            &cal,
        );
        let blizzard_count = engine.particles.len();

        assert!(heavy_snow_count > snow_count * 2);
        assert!(blizzard_count < snow_count);
    }
}
