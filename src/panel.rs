use crate::calibration::CalibrationData;
use crate::config::Settings;
use crate::engine::WeatherEffect;
use crate::framebuffer::PanelState;
use crate::weather::WeatherState;
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

pub const DEMO_STEP_SECS: u64 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoStep {
    pub effect: WeatherEffect,
    pub is_day: bool,
    pub label: &'static str,
}

#[derive(Debug, Clone)]
pub enum RuntimeCmd {
    RefreshWeather,
    Off,
    ResumeWeather,
    StartEffectDemo,
    SetOverrideEffect(Option<WeatherEffect>),
}

#[derive(Debug, Clone)]
pub struct RuntimeSnapshot {
    pub enabled: bool,
    pub panel_state: PanelState,
    pub fb_available: bool,
    pub last_error: Option<String>,
    pub weather: WeatherState,
    pub override_effect: Option<WeatherEffect>,
    pub settings: Settings,
    pub calibration: CalibrationData,
}

#[derive(Clone)]
pub struct PanelContext {
    pub snapshot: Arc<RwLock<RuntimeSnapshot>>,
    pub cmd_tx: mpsc::UnboundedSender<RuntimeCmd>,
}

pub fn demo_steps() -> Vec<DemoStep> {
    vec![
        DemoStep {
            effect: WeatherEffect::Clear,
            is_day: true,
            label: "Ясно (день)",
        },
        DemoStep {
            effect: WeatherEffect::Clear,
            is_day: false,
            label: "Ясно (вечер — звёзды)",
        },
        DemoStep {
            effect: WeatherEffect::Clouds,
            is_day: true,
            label: "Облачно",
        },
        DemoStep {
            effect: WeatherEffect::LightRain,
            is_day: true,
            label: "Небольшой дождь",
        },
        DemoStep {
            effect: WeatherEffect::Rain,
            is_day: true,
            label: "Дождь",
        },
        DemoStep {
            effect: WeatherEffect::HeavyRain,
            is_day: true,
            label: "Сильный дождь",
        },
        DemoStep {
            effect: WeatherEffect::Storm,
            is_day: true,
            label: "Гроза",
        },
        DemoStep {
            effect: WeatherEffect::SnowLight,
            is_day: true,
            label: "Небольшой снег",
        },
        DemoStep {
            effect: WeatherEffect::Snow,
            is_day: true,
            label: "Снег",
        },
        DemoStep {
            effect: WeatherEffect::HeavySnow,
            is_day: true,
            label: "Сильный снег",
        },
        DemoStep {
            effect: WeatherEffect::Blizzard,
            is_day: true,
            label: "Метель",
        },
    ]
}

fn demo_sequence_text(steps: &[DemoStep]) -> String {
    steps
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}. {}", i + 1, s.label))
        .collect::<Vec<_>>()
        .join(", ")
}

fn trim_message(msg: String) -> String {
    if msg.chars().count() <= 500 {
        return msg;
    }
    let mut out: String = msg.chars().take(497).collect();
    out.push_str("...");
    out
}

pub fn handle_panel_action(ctx: &PanelContext, payload: &Value) -> Result<Value, String> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    match action {
        "check" => {
            #[cfg(target_os = "linux")]
            let sysfs_ok = {
                let sysfs = std::path::Path::new("/sys/class/graphics/fb0");
                let attrs = [
                    ("name", "YNDX LED screen"),
                    ("virtual_size", "89,1"),
                    ("bits_per_pixel", "32"),
                    ("stride", "356"),
                ];
                attrs.iter().all(|(k, exp)| {
                    std::fs::read_to_string(sysfs.join(k))
                        .map(|s| s.trim() == *exp)
                        .unwrap_or(false)
                })
            };
            #[cfg(not(target_os = "linux"))]
            let sysfs_ok = false;

            let snap = ctx
                .snapshot
                .read()
                .map_err(|_| "snapshot lock".to_string())?
                .clone();
            let msg = format!(
                "Проверка панели: fb0={}, sysfs={}, лимит={}..=30, W=0, состояние={:?}.",
                if snap.fb_available {
                    "ok"
                } else {
                    "mock/нет"
                },
                if sysfs_ok {
                    "ok"
                } else {
                    "проверка на arm64"
                },
                0,
                snap.panel_state
            );
            Ok(json!({ "message": trim_message(msg) }))
        }
        "test-effects" => {
            let steps = demo_steps();
            let seq = demo_sequence_text(&steps);
            let _ = ctx.cmd_tx.send(RuntimeCmd::StartEffectDemo);
            Ok(json!({
                "message": trim_message(format!(
                    "Тест эффектов ({} x {DEMO_STEP_SECS} с): {seq}. Затем возврат к погоде.",
                    steps.len()
                ))
            }))
        }
        "refresh-weather" => {
            let _ = ctx.cmd_tx.send(RuntimeCmd::RefreshWeather);
            Ok(json!({ "message": "Запущено фоновое обновление погоды Open-Meteo." }))
        }
        "resume-weather" => {
            let _ = ctx.cmd_tx.send(RuntimeCmd::ResumeWeather);
            Ok(json!({ "message": "Возвращена автоматическая анимация погоды." }))
        }
        "status" => {
            let snap = ctx
                .snapshot
                .read()
                .map_err(|_| "snapshot lock".to_string())?
                .clone();
            let active_fx = snap.override_effect.unwrap_or(snap.weather.effect).label();
            let err_part = snap.last_error.as_deref().unwrap_or("нет");
            let city = if snap.weather.city_label.is_empty() {
                "не задан"
            } else {
                snap.weather.city_label.as_str()
            };
            let msg = format!(
                "Статус: включено={}, режим={:?}, эффект={}, WMO={}, {:.1}°C, ветер {:.1} м/с, город={}, яркость={}, звёзды={:02}:00–{:02}:00, ошибка={}.",
                snap.enabled,
                snap.panel_state,
                active_fx,
                snap.weather.wmo_code,
                snap.weather.temp_c,
                snap.weather.wind_ms,
                city,
                snap.settings.brightness,
                snap.settings.stars_start_hour,
                snap.settings.stars_end_hour,
                err_part
            );
            Ok(json!({ "message": trim_message(msg) }))
        }
        _ => Ok(json!({ "message": "Неизвестное действие панели." })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_action_demo_and_resume_flow() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let snap = Arc::new(RwLock::new(RuntimeSnapshot {
            enabled: true,
            panel_state: PanelState::Showing,
            fb_available: false,
            last_error: None,
            weather: WeatherState::default(),
            override_effect: None,
            settings: Settings::default(),
            calibration: CalibrationData::default(),
        }));
        let ctx = PanelContext {
            snapshot: snap,
            cmd_tx: tx,
        };

        assert_eq!(demo_steps().len(), 11);

        let demo_resp = handle_panel_action(&ctx, &json!({ "action": "test-effects" })).unwrap();
        assert!(demo_resp.get("prompt").is_none());
        assert!(
            demo_resp["message"]
                .as_str()
                .unwrap_or("")
                .contains("11. Метель")
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            RuntimeCmd::StartEffectDemo
        ));

        let resume_resp =
            handle_panel_action(&ctx, &json!({ "action": "resume-weather" })).unwrap();
        assert!(resume_resp.get("prompt").is_none());
        assert!(matches!(rx.try_recv().unwrap(), RuntimeCmd::ResumeWeather));

        for removed in ["off", "calibrate", "calibrate-full"] {
            let resp = handle_panel_action(&ctx, &json!({ "action": removed })).unwrap();
            assert!(resp.get("prompt").is_none());
            assert!(rx.try_recv().is_err());
        }
    }
}
