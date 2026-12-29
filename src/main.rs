mod calibration;
mod config;
mod engine;
mod framebuffer;
mod panel;
mod weather;

use calibration::CalibrationData;
use config::{MAX_CHANNEL, Settings};
use engine::{LogoMode, RenderParams, WeatherEffect, WeatherEngine};
use framebuffer::{FrameBuffer, MockFb, PanelGuard, PanelState};
use jarvis_plugin_sdk::Plugin;
use jarvis_plugin_sdk::process::{HostLink, Init, serve_rpc};
use panel::{
    DEMO_STEP_SECS, DemoStep, PanelContext, RuntimeCmd, RuntimeSnapshot, demo_steps,
    handle_panel_action,
};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use weather::{WeatherState, fetch_weather};

struct WeatherLedPlugin {
    panel_ctx: PanelContext,
    snapshot: Arc<RwLock<RuntimeSnapshot>>,
    cmd_tx: mpsc::UnboundedSender<RuntimeCmd>,
    dialog_active: Arc<RwLock<bool>>,
}

impl WeatherLedPlugin {
    fn normalized_phrase(payload: &Value) -> String {
        payload
            .get("text")
            .or_else(|| payload.get("phrase"))
            .or_else(|| payload.get("command"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase()
    }

    fn is_night_msk_now() -> bool {
        let hour = Self::local_hour_for_offset(3 * 3600);
        hour >= 23 || hour < 8
    }

    fn local_hour_for_offset(utc_offset_secs: i32) -> u8 {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let local_secs = (now_secs + utc_offset_secs as i64).rem_euclid(86_400);
        (local_secs / 3600) as u8
    }

    fn is_hour_in_interval(hour: u8, start_hour: u8, end_hour: u8) -> bool {
        if start_hour == end_hour {
            return false;
        }
        if start_hour < end_hour {
            hour >= start_hour && hour < end_hour
        } else {
            hour >= start_hour || hour < end_hour
        }
    }

    fn is_starry_sky_now(utc_offset_secs: i32, start_hour: u8, end_hour: u8) -> bool {
        let local_hour = Self::local_hour_for_offset(utc_offset_secs);
        Self::is_hour_in_interval(local_hour, start_hour, end_hour)
    }

    fn parse_effect_command(phrase: &str) -> Option<WeatherEffect> {
        if phrase.starts_with("покажи ") {
            let tail = phrase.trim_start_matches("покажи ").trim();
            return WeatherEffect::from_slug(tail);
        }
        None
    }
}

impl Plugin for WeatherLedPlugin {
    fn configure(&self, settings: Map<String, Value>) {
        let parsed = Settings::from_value(Some(&Value::Object(settings)));
        if let Ok(mut guard) = self.snapshot.write() {
            guard.settings = parsed;
        }
    }

    fn tools(&self) -> Vec<Value> {
        vec![json!({
            "type": "function",
            "name": "weather_led_status",
            "description": "Возвращает текущее состояние погодной LED-подсветки Яндекс Станции 2.",
            "parameters": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        })]
    }

    fn request(
        &self,
        method: &str,
        payload: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let method = method.to_string();
        let panel_ctx = self.panel_ctx.clone();
        let snapshot = Arc::clone(&self.snapshot);
        let cmd_tx = self.cmd_tx.clone();
        let dialog_active = Arc::clone(&self.dialog_active);

        Box::pin(async move {
            match method.as_str() {
                "command" => {
                    let phrase = Self::normalized_phrase(&payload);
                    if phrase.contains("какой эффект сейчас") {
                        let effect = snapshot
                            .read()
                            .map(|s| {
                                s.override_effect
                                    .unwrap_or(s.weather.effect)
                                    .label()
                                    .to_string()
                            })
                            .unwrap_or_else(|_| "неизвестно".to_string());
                        return Ok(json!({ "reply": format!("Сейчас активен эффект: {effect}.") }));
                    }
                    if phrase.contains("выключи погодную подсветку") {
                        let _ = cmd_tx.send(RuntimeCmd::Off);
                        return Ok(json!({ "reply": "Погодная подсветка выключена." }));
                    }
                    if let Some(fx) = Self::parse_effect_command(&phrase) {
                        let _ = cmd_tx.send(RuntimeCmd::SetOverrideEffect(Some(fx)));
                        return Ok(json!({ "reply": format!("Включаю эффект: {}.", fx.label()) }));
                    }
                    Ok(Value::Null)
                }
                "tool" => {
                    let name = payload.get("name").and_then(Value::as_str).unwrap_or("");
                    if name == "weather_led_status" {
                        let snap = snapshot
                            .read()
                            .map_err(|_| "snapshot lock".to_string())?
                            .clone();
                        let active_fx = snap.override_effect.unwrap_or(snap.weather.effect).label();
                        return Ok(json!({
                            "enabled": snap.enabled,
                            "panel_state": format!("{:?}", snap.panel_state),
                            "effect": active_fx,
                            "wmo_code": snap.weather.wmo_code,
                            "temp_c": snap.weather.temp_c,
                            "wind_ms": snap.weather.wind_ms,
                            "city": snap.weather.city_label,
                            "brightness": snap.settings.brightness,
                            "stars_start_hour": snap.settings.stars_start_hour,
                            "stars_end_hour": snap.settings.stars_end_hour,
                            "max_channel": MAX_CHANNEL,
                            "last_error": snap.last_error
                        }));
                    }
                    Ok(json!({ "error": "unknown_tool" }))
                }
                "event" => {
                    let ev = payload
                        .get("event")
                        .or_else(|| payload.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match ev {
                        "dialog.listening" | "dialog.thinking" | "dialog.speaking_start" => {
                            if let Ok(mut g) = dialog_active.write() {
                                *g = true;
                            }
                        }
                        "dialog.speaking_end" | "dialog.ended" => {
                            if let Ok(mut g) = dialog_active.write() {
                                *g = false;
                            }
                        }
                        _ => {}
                    }
                    Ok(json!({ "ok": true }))
                }
                "panel.action" => handle_panel_action(&panel_ctx, &payload),
                "shutdown" => {
                    let _ = cmd_tx.send(RuntimeCmd::Off);
                    Ok(json!({ "ok": true }))
                }
                _ => Ok(Value::Null),
            }
        })
    }
}

fn data_dir_from_init(init: &Init) -> PathBuf {
    let info_val = serde_json::to_value(&init.info).unwrap_or(Value::Null);
    if let Some(dir) = info_val
        .get("data_dir")
        .or_else(|| info_val.get("plugin_dir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(dir);
    }

    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn info_city_from_init(init: &Init) -> String {
    serde_json::to_value(&init.info)
        .ok()
        .and_then(|v| {
            v.get("city")
                .and_then(Value::as_str)
                .map(str::trim)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

fn spawn_runtime_loop(
    host: HostLink,
    data_dir: PathBuf,
    snapshot: Arc<RwLock<RuntimeSnapshot>>,
    dialog_active: Arc<RwLock<bool>>,
    mut cmd_rx: mpsc::UnboundedReceiver<RuntimeCmd>,
) {
    const DEMO_STEP_DURATION: Duration = Duration::from_secs(DEMO_STEP_SECS);
    const EFFECT_TTL: Duration = Duration::from_secs(60);

    tokio::spawn(async move {
        #[cfg(target_os = "linux")]
        let (mut guard, fb_available) =
            match framebuffer::LinuxFb::open("/dev/fb0", "/sys/class/graphics/fb0") {
                Ok(fb) => (PanelGuard::new(Box::new(fb) as Box<dyn FrameBuffer>), true),
                Err(err) => {
                    eprintln!("weather-led: fallback to MockFb ({err})");
                    (
                        PanelGuard::new(Box::new(MockFb::default()) as Box<dyn FrameBuffer>),
                        false,
                    )
                }
            };

        #[cfg(not(target_os = "linux"))]
        let (mut guard, fb_available) = (
            PanelGuard::new(Box::new(MockFb::default()) as Box<dyn FrameBuffer>),
            false,
        );

        if let Ok(mut g) = snapshot.write() {
            g.fb_available = fb_available;
        }

        let mut engine = WeatherEngine::new(0x5EED_2026);
        let mut demo_queue: Vec<DemoStep> = Vec::new();
        let mut demo_index: usize = 0;
        let mut demo_step_started: Option<Instant> = None;
        let mut demo_is_day: Option<bool> = None;
        let mut override_until: Option<Instant> = None;
        let mut frame_ticker = tokio::time::interval(Duration::from_millis(33)); // ~30 FPS
        let mut last_weather_fetch = Instant::now() - Duration::from_secs(3600);

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    RuntimeCmd::RefreshWeather => {
                        last_weather_fetch = Instant::now() - Duration::from_secs(3600);
                    }
                    RuntimeCmd::Off => {
                        demo_queue.clear();
                        demo_index = 0;
                        demo_step_started = None;
                        demo_is_day = None;
                        override_until = None;
                        let _ = guard.release_if_ours();
                        if let Ok(mut g) = snapshot.write() {
                            g.enabled = false;
                            g.override_effect = None;
                            g.panel_state = PanelState::Off;
                        }
                    }
                    RuntimeCmd::ResumeWeather => {
                        demo_queue.clear();
                        demo_index = 0;
                        demo_step_started = None;
                        demo_is_day = None;
                        override_until = None;
                        if let Ok(mut g) = snapshot.write() {
                            g.enabled = true;
                            g.override_effect = None;
                        }
                    }
                    RuntimeCmd::StartEffectDemo => {
                        let list = demo_steps();
                        if let Some(&first) = list.first() {
                            demo_queue = list;
                            demo_index = 0;
                            demo_step_started = Some(Instant::now());
                            demo_is_day = Some(first.is_day);
                            override_until = None;
                            if let Ok(mut g) = snapshot.write() {
                                g.enabled = true;
                                g.override_effect = Some(first.effect);
                            }
                        }
                    }
                    RuntimeCmd::SetOverrideEffect(fx) => {
                        demo_queue.clear();
                        demo_index = 0;
                        demo_step_started = None;
                        demo_is_day = None;
                        override_until = fx.map(|_| Instant::now() + EFFECT_TTL);
                        if let Ok(mut g) = snapshot.write() {
                            g.enabled = true;
                            g.override_effect = fx;
                        }
                    }
                }
            }

            let now = Instant::now();
            if let Some(started) = demo_step_started {
                if now.duration_since(started) >= DEMO_STEP_DURATION {
                    demo_index += 1;
                    if let Some(&next_step) = demo_queue.get(demo_index) {
                        demo_step_started = Some(now);
                        demo_is_day = Some(next_step.is_day);
                        if let Ok(mut g) = snapshot.write() {
                            g.override_effect = Some(next_step.effect);
                        }
                    } else {
                        demo_queue.clear();
                        demo_index = 0;
                        demo_step_started = None;
                        demo_is_day = None;
                        if let Ok(mut g) = snapshot.write() {
                            g.override_effect = None;
                        }
                    }
                }
            } else if override_until.is_some_and(|t| now >= t) {
                override_until = None;
                if let Ok(mut g) = snapshot.write() {
                    g.override_effect = None;
                }
            }

            let (enabled, settings, cal, weather, override_effect, update_min) = {
                let g = match snapshot.read() {
                    Ok(guard_read) => guard_read,
                    Err(_) => continue,
                };
                (
                    g.enabled,
                    g.settings.clone(),
                    g.calibration.clone(),
                    g.weather.clone(),
                    g.override_effect,
                    g.settings.update_min,
                )
            };

            let fetch_interval = Duration::from_secs(update_min.clamp(5, 60) * 60);
            if enabled && last_weather_fetch.elapsed() >= fetch_interval {
                last_weather_fetch = Instant::now();
                let target_city = if settings.city.is_empty() {
                    snapshot
                        .read()
                        .ok()
                        .map(|g| g.weather.city_label.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_default()
                } else {
                    settings.city.clone()
                };

                if !target_city.is_empty() {
                    match fetch_weather(&host, &data_dir, &target_city).await {
                        Ok(fetched) => {
                            if let Ok(mut g) = snapshot.write() {
                                g.weather = fetched;
                                g.last_error = None;
                                if demo_step_started.is_none() && override_until.is_none() {
                                    g.override_effect = None;
                                }
                            }
                        }
                        Err(err) => {
                            eprintln!("weather-led: fetch error: {err}");
                            if let Ok(mut g) = snapshot.write() {
                                g.last_error = Some(err);
                            }
                        }
                    }
                }
            }

            let active_dialog = dialog_active.read().map(|d| *d).unwrap_or(false);
            guard.set_dialog_active(active_dialog, settings.yield_dialog);

            frame_ticker.tick().await;

            if !enabled {
                continue;
            }

            let active_effect = override_effect.unwrap_or(weather.effect);
            let is_demo = demo_step_started.is_some();
            let effective_is_day = match demo_is_day {
                Some(day) => day,
                None => !WeatherLedPlugin::is_starry_sky_now(
                    weather.utc_offset_secs,
                    settings.stars_start_hour,
                    settings.stars_end_hour,
                ),
            };
            let effective_wind = if is_demo {
                if matches!(active_effect, WeatherEffect::Blizzard) {
                    11.0
                } else {
                    weather.wind_ms.max(4.0)
                }
            } else {
                weather.wind_ms
            };
            let effective_intensity = if is_demo { 0.75 } else { weather.intensity };

            let params = RenderParams {
                effect: active_effect,
                intensity: effective_intensity,
                wind_ms: effective_wind,
                wind_dir_deg: weather.wind_dir_deg,
                temp_c: weather.temp_c,
                is_day: effective_is_day,
                brightness: settings.brightness,
                night_dim: settings.night_dim,
                is_night_msk: WeatherLedPlugin::is_night_msk_now(),
                mirror: settings.mirror,
                flashes: settings.flashes,
                logo_mode: LogoMode::from_setting(&settings.logo_mode),
            };
            let frame = engine.render_frame(&params, &cal);

            match guard.present_at(&frame, Instant::now(), settings.yield_dialog) {
                Ok(state) => {
                    if let Ok(mut g) = snapshot.write() {
                        g.panel_state = state;
                    }
                }
                Err(err) => {
                    eprintln!("weather-led: fb present error: {err}");
                    if let Ok(mut g) = snapshot.write() {
                        g.last_error = Some(err.to_string());
                    }
                }
            }
        }
    });
}

#[tokio::main]
async fn main() {
    let result = serve_rpc(|init: Init, host: HostLink| {
        let data_dir = data_dir_from_init(&init);
        let settings_val = Value::Object(init.settings.clone());
        let parsed = Settings::from_value(Some(&settings_val));
        let info_city = info_city_from_init(&init);
        let calibration = CalibrationData::load_or_default(&data_dir);

        let mut initial_weather = WeatherState::default();
        initial_weather.city_label = if parsed.city.is_empty() {
            info_city
        } else {
            parsed.city.clone()
        };

        let snapshot = Arc::new(RwLock::new(RuntimeSnapshot {
            enabled: true,
            panel_state: PanelState::Off,
            fb_available: false,
            last_error: None,
            weather: initial_weather,
            override_effect: None,
            settings: parsed,
            calibration,
        }));

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let panel_ctx = PanelContext {
            snapshot: Arc::clone(&snapshot),
            cmd_tx: cmd_tx.clone(),
        };
        let dialog_active = Arc::new(RwLock::new(false));

        spawn_runtime_loop(
            host,
            data_dir,
            Arc::clone(&snapshot),
            Arc::clone(&dialog_active),
            cmd_rx,
        );

        Ok(Box::new(WeatherLedPlugin {
            panel_ctx,
            snapshot,
            cmd_tx,
            dialog_active,
        }) as Box<dyn Plugin>)
    })
    .await;

    if let Err(err) = result {
        eprintln!("weather-led rpc error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::WeatherLedPlugin;

    #[test]
    fn starry_sky_interval_handles_midnight_wrap_and_disable() {
        // Интервал через полночь: 19:00..06:00
        assert!(!WeatherLedPlugin::is_hour_in_interval(18, 19, 6));
        assert!(WeatherLedPlugin::is_hour_in_interval(19, 19, 6));
        assert!(WeatherLedPlugin::is_hour_in_interval(23, 19, 6));
        assert!(WeatherLedPlugin::is_hour_in_interval(0, 19, 6));
        assert!(WeatherLedPlugin::is_hour_in_interval(5, 19, 6));
        assert!(!WeatherLedPlugin::is_hour_in_interval(6, 19, 6));

        // Обычный интервал: 20:00..23:00
        assert!(!WeatherLedPlugin::is_hour_in_interval(19, 20, 23));
        assert!(WeatherLedPlugin::is_hour_in_interval(20, 20, 23));
        assert!(!WeatherLedPlugin::is_hour_in_interval(23, 20, 23));

        // Одинаковые часы — звёздное небо отключено
        assert!(!WeatherLedPlugin::is_hour_in_interval(22, 19, 19));
    }
}
