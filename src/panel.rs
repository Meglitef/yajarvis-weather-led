use crate::calibration::{CalibrationData, Orientation, QuickZone};
use crate::config::{MAX_CHANNEL, Settings};
use crate::engine::WeatherEffect;
use crate::framebuffer::{FB_BYTES, Frame, LED_COUNT, LOGO_START, PANEL_LED_COUNT, PanelState};
use crate::weather::WeatherState;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum RuntimeCmd {
    RefreshWeather,
    Off,
    ResumeWeather,
    SetOverrideEffect(Option<WeatherEffect>),
    SetCalibrationPreview(Option<Frame>),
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
    pub data_dir: std::path::PathBuf,
    pub snapshot: Arc<RwLock<RuntimeSnapshot>>,
    pub cmd_tx: mpsc::UnboundedSender<RuntimeCmd>,
    pub cal_cursor: Arc<RwLock<usize>>,
}

fn trim_message(msg: String) -> String {
    if msg.chars().count() <= 500 {
        return msg;
    }
    let mut out: String = msg.chars().take(497).collect();
    out.push_str("...");
    out
}

fn zone_preview_frame(start: usize, end: usize, level: u8) -> Frame {
    let mut frame = [0u8; FB_BYTES];
    let cap = level.min(MAX_CHANNEL);
    for idx in start..=end.min(LED_COUNT - 1) {
        let base = idx * 4;
        frame[base] = cap;
        frame[base + 1] = cap;
        frame[base + 2] = cap;
        frame[base + 3] = 0;
    }
    frame
}

fn single_led_frame(idx: usize, level: u8) -> Frame {
    zone_preview_frame(idx, idx, level)
}

fn parse_step_and_value(payload: &Value) -> (String, String) {
    let step = payload
        .get("step")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let raw_val = payload
        .get("value")
        .or_else(|| payload.get("effect"))
        .or_else(|| payload.get("mode"));
    let value = match raw_val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    };
    (step, value)
}

fn is_stop_or_resume_value(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "" | "стоп" | "stop" | "авто" | "auto" | "погода" | "weather" | "вернуть погоду"
    )
}

pub fn handle_panel_action(ctx: &PanelContext, payload: &Value) -> Result<Value, String> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let (step, value) = parse_step_and_value(payload);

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
            if step.is_empty() && value.is_empty() {
                return Ok(json!({
                    "message": "Выберите эффект для ручного теста (лимит канала <= 30, автовозврат через 60 с).",
                    "prompt": {
                        "step": "fx_choice",
                        "type": "select",
                        "label": "Эффект",
                        "options": [
                            "ясно",
                            "облачно",
                            "дождь",
                            "небольшой снег",
                            "снег",
                            "метель",
                            "гроза",
                            "Вернуть погоду",
                            "Стоп"
                        ]
                    }
                }));
            }
            if step == "fx_choice" || step.is_empty() {
                if is_stop_or_resume_value(&value) {
                    let _ = ctx.cmd_tx.send(RuntimeCmd::ResumeWeather);
                    return Ok(json!({ "message": "Ручной тест остановлен, возврат к погоде." }));
                }
                if let Some(fx) = WeatherEffect::from_slug(&value.to_lowercase()) {
                    let _ = ctx.cmd_tx.send(RuntimeCmd::SetOverrideEffect(Some(fx)));
                    return Ok(json!({
                        "message": trim_message(format!(
                            "Включён тестовый эффект: {} (автовозврат через 60 с).",
                            fx.label()
                        ))
                    }));
                }
                return Ok(json!({ "message": "Неизвестный эффект. Выберите пункт из списка." }));
            }
            Ok(json!({ "message": "Неизвестный шаг теста." }))
        }
        "calibrate" => {
            handle_quick_calibration(&ctx.data_dir, &ctx.snapshot, &ctx.cmd_tx, &step, &value)
        }
        "calibrate-full" => handle_full_calibration(
            &ctx.data_dir,
            &ctx.snapshot,
            &ctx.cmd_tx,
            &ctx.cal_cursor,
            &step,
            &value,
        ),
        "refresh-weather" => {
            let _ = ctx.cmd_tx.send(RuntimeCmd::RefreshWeather);
            Ok(json!({ "message": "Запущено фоновое обновление погоды Open-Meteo." }))
        }
        "resume-weather" => {
            let _ = ctx.cmd_tx.send(RuntimeCmd::ResumeWeather);
            Ok(json!({ "message": "Возвращена автоматическая анимация погоды." }))
        }
        "off" => {
            let _ = ctx.cmd_tx.send(RuntimeCmd::Off);
            Ok(json!({ "message": "Подсветка остановлена, свой кадр освобождён." }))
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
                "Статус: включено={}, режим={:?}, эффект={}, WMO={}, {:.1}°C, ветер {:.1} м/с, город={}, яркость={}, ошибка={}.",
                snap.enabled,
                snap.panel_state,
                active_fx,
                snap.weather.wmo_code,
                snap.weather.temp_c,
                snap.weather.wind_ms,
                city,
                snap.settings.brightness,
                err_part
            );
            Ok(json!({ "message": trim_message(msg) }))
        }
        _ => Ok(json!({ "message": "Неизвестное действие панели." })),
    }
}

fn handle_quick_calibration(
    data_dir: &Path,
    snapshot: &Arc<RwLock<RuntimeSnapshot>>,
    cmd_tx: &mpsc::UnboundedSender<RuntimeCmd>,
    step: &str,
    value: &str,
) -> Result<Value, String> {
    let preview_level = snapshot
        .read()
        .map(|s| s.settings.brightness.min(18))
        .unwrap_or(12);

    match step {
        "" => {
            let idx = QuickZone::FullPanel.indices();
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(Some(zone_preview_frame(
                idx[0],
                idx[1],
                preview_level,
            ))));
            Ok(json!({
                "message": "Шаг 1/3: подсвечена вся основная панель (0..83, автовозврат через 90 с). Подтвердите зону.",
                "prompt": {
                    "step": "cal_group",
                    "type": "select",
                    "label": "Какая зона загорелась?",
                    "options": ["Вся панель", "Левый угол", "Центр", "Правый угол", "Логотип 84-88"]
                }
            }))
        }
        "cal_group" => {
            let zone = match value {
                "Левый угол" => QuickZone::LeftCorner,
                "Центр" => QuickZone::Center,
                "Правый угол" => QuickZone::RightCorner,
                "Логотип 84-88" => QuickZone::Logo,
                _ => QuickZone::FullPanel,
            };
            let idx = zone.indices();
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(Some(zone_preview_frame(
                idx[0],
                idx[1],
                preview_level,
            ))));
            Ok(json!({
                "message": "Шаг 2/3: проверьте направление бегущего маркера и выберите ориентацию (автовозврат через 90 с).",
                "prompt": {
                    "step": "cal_orient",
                    "type": "select",
                    "label": "Ориентация панели",
                    "options": [
                        "Прямо",
                        "Отразить панель",
                        "Отразить логотип",
                        "Погасить логотип",
                        "Сбросить карту"
                    ]
                }
            }))
        }
        "cal_orient" => {
            let mut cal = snapshot
                .read()
                .map(|s| s.calibration.clone())
                .unwrap_or_default();
            match value {
                "Отразить панель" => cal.orientation = Orientation::Mirror,
                "Отразить логотип" => {
                    cal.logo_enabled = true;
                    cal.logo_mirror = true;
                }
                "Погасить логотип" => {
                    cal.logo_enabled = false;
                    cal.logo_mirror = false;
                }
                "Сбросить карту" => cal.reset_map(),
                _ => cal.orientation = Orientation::Direct,
            }
            cal.save(data_dir)
                .map_err(|e| format!("save calibration: {e}"))?;
            if let Ok(mut guard) = snapshot.write() {
                guard.calibration = cal;
            }
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(None));
            Ok(json!({
                "message": "Шаг 3/3: быстрая калибровка сохранена в calibration.json, возврат к погоде."
            }))
        }
        _ => {
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(None));
            Ok(json!({ "message": "Калибровка завершена." }))
        }
    }
}

fn handle_full_calibration(
    data_dir: &Path,
    snapshot: &Arc<RwLock<RuntimeSnapshot>>,
    cmd_tx: &mpsc::UnboundedSender<RuntimeCmd>,
    cal_cursor: &Arc<RwLock<usize>>,
    step: &str,
    value: &str,
) -> Result<Value, String> {
    let total_leds = LOGO_START + 5;
    let preview_level = snapshot
        .read()
        .map(|s| s.settings.brightness.min(20))
        .unwrap_or(15);

    match step {
        "" => {
            if let Ok(mut cur) = cal_cursor.write() {
                *cur = 0;
            }
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(Some(single_led_frame(
                0,
                preview_level,
            ))));
            Ok(json!({
                "message": format!("Поштучная калибровка: шаг 1/{total_leds}, зажжён физический LED 0. Введите логический индекс 0..83, 'skip' или 'save'."),
                "prompt": {
                    "step": "cal_index",
                    "type": "text",
                    "label": "Индекс 0..83 / skip / save"
                }
            }))
        }
        "cal_index" => {
            let trimmed = value.trim();
            if trimmed.eq_ignore_ascii_case("save") {
                let cal = snapshot
                    .read()
                    .map(|s| s.calibration.clone())
                    .unwrap_or_default();
                cal.save(data_dir)
                    .map_err(|e| format!("save calibration: {e}"))?;
                let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(None));
                return Ok(json!({ "message": "Карта светодиодов сохранена, возврат к погоде." }));
            }

            let current_phys = cal_cursor.read().map(|c| *c % total_leds).unwrap_or(0);
            let mut status_note = String::new();

            if trimmed.eq_ignore_ascii_case("skip") {
                if let Ok(mut guard) = snapshot.write() {
                    let _ = guard
                        .calibration
                        .mark_dead(current_phys % PANEL_LED_COUNT, true);
                }
                status_note = format!("LED {current_phys} пропущен. ");
            } else if let Ok(logical) = trimmed.parse::<usize>() {
                if logical < PANEL_LED_COUNT {
                    if let Ok(mut guard) = snapshot.write() {
                        let _ = guard
                            .calibration
                            .set_single_mapping(logical, current_phys % PANEL_LED_COUNT);
                    }
                    status_note = format!("LED {current_phys} -> логический {logical}. ");
                } else {
                    status_note = format!("Индекс {logical} вне диапазона 0..83. ");
                }
            }

            let next_phys = (current_phys + 1) % total_leds;
            if let Ok(mut cur) = cal_cursor.write() {
                *cur = next_phys;
            }
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(Some(single_led_frame(
                next_phys,
                preview_level,
            ))));
            Ok(json!({
                "message": format!(
                    "{status_note}Шаг {}/{total_leds}: зажжён физический LED {next_phys}. Введите индекс 0..83, 'skip' или 'save'.",
                    next_phys + 1
                ),
                "prompt": {
                    "step": "cal_index",
                    "type": "text",
                    "label": "Индекс 0..83 / skip / save"
                }
            }))
        }
        _ => {
            let _ = cmd_tx.send(RuntimeCmd::SetCalibrationPreview(None));
            Ok(json!({ "message": "Поштучная калибровка завершена." }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_action_flow_and_mock_fb_off() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("yajarvis_panel_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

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
            data_dir: dir.clone(),
            snapshot: snap.clone(),
            cmd_tx: tx,
            cal_cursor: Arc::new(RwLock::new(0)),
        };

        let test_resp = handle_panel_action(&ctx, &json!({ "action": "test-effects" })).unwrap();
        assert_eq!(test_resp["prompt"]["step"], "fx_choice");

        let _ = handle_panel_action(
            &ctx,
            &json!({ "action": "test-effects", "step": "fx_choice", "value": "дождь" }),
        )
        .unwrap();
        assert!(matches!(
            rx.try_recv().unwrap(),
            RuntimeCmd::SetOverrideEffect(Some(WeatherEffect::Rain))
        ));

        // Возврат к автоматической анимации погоды через resume-weather
        let resume_resp =
            handle_panel_action(&ctx, &json!({ "action": "resume-weather" })).unwrap();
        assert!(
            resume_resp["message"]
                .as_str()
                .unwrap_or("")
                .contains("погоды")
        );
        assert!(matches!(rx.try_recv().unwrap(), RuntimeCmd::ResumeWeather));

        // Быстрая калибровка сохраняет ориентацию в calibration.json
        let _ = handle_panel_action(&ctx, &json!({ "action": "calibrate" })).unwrap();
        let _ = rx.try_recv();
        let _ = handle_panel_action(
            &ctx,
            &json!({ "action": "calibrate", "step": "cal_group", "value": "Вся панель" }),
        )
        .unwrap();
        let _ = rx.try_recv();
        let _ = handle_panel_action(
            &ctx,
            &json!({ "action": "calibrate", "step": "cal_orient", "value": "Отразить панель" }),
        )
        .unwrap();
        let _ = rx.try_recv();
        assert_eq!(
            snap.read().unwrap().calibration.orientation,
            Orientation::Mirror
        );

        // off отправляет команду освобождения кадра
        let _ = handle_panel_action(&ctx, &json!({ "action": "off" })).unwrap();
        assert!(matches!(rx.try_recv().unwrap(), RuntimeCmd::Off));

        // Повторный resume-weather после off также отправляет RuntimeCmd::ResumeWeather
        let _ = handle_panel_action(&ctx, &json!({ "action": "resume-weather" })).unwrap();
        assert!(matches!(rx.try_recv().unwrap(), RuntimeCmd::ResumeWeather));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
