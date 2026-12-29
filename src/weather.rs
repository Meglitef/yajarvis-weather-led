use crate::engine::WeatherEffect;
use jarvis_plugin_sdk::process::HostLink;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;
use url::Url;

pub const ALLOWED_HOSTS: &[&str] = &["api.open-meteo.com", "geocoding-api.open-meteo.com"];
pub const GEO_CACHE_FILE: &str = "geo-cache.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Coords {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeatherState {
    pub effect: WeatherEffect,
    pub wmo_code: i64,
    pub intensity: f32,
    pub wind_ms: f32,
    pub wind_dir_deg: f32,
    pub temp_c: f32,
    pub is_day: bool,
    pub utc_offset_secs: i32,
    pub city_label: String,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            effect: WeatherEffect::Clear,
            wmo_code: 0,
            intensity: 0.3,
            wind_ms: 0.0,
            wind_dir_deg: 0.0,
            temp_c: 15.0,
            is_day: true,
            utc_offset_secs: 3 * 3600,
            city_label: String::new(),
        }
    }
}

/// Проверяет, что URL использует https и указывает строго на разрешённый хост Open-Meteo.
pub fn validate_allowed_url(raw_url: &str) -> Result<Url, String> {
    let url = Url::parse(raw_url).map_err(|e| format!("invalid url: {e}"))?;
    if url.scheme() != "https" {
        return Err(format!("disallowed scheme: {}", url.scheme()));
    }
    let host = url.host_str().unwrap_or("");
    if !ALLOWED_HOSTS.contains(&host) {
        return Err(format!("disallowed host: {host}"));
    }
    Ok(url)
}

/// Пытается разобрать строку координат вида "53.2, 45.0" или "53.2 45.0".
pub fn parse_coords(input: &str) -> Option<Coords> {
    let cleaned = input.trim().replace(';', ",");
    let parts: Vec<&str> = if cleaned.contains(',') {
        cleaned.split(',').map(str::trim).collect()
    } else {
        cleaned.split_whitespace().collect()
    };
    if parts.len() != 2 {
        return None;
    }
    let lat = parts[0].parse::<f64>().ok()?;
    let lon = parts[1].parse::<f64>().ok()?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Coords { lat, lon })
}

/// Маппинг WMO-кода и метеоданных Open-Meteo в эффект и интенсивность.
pub fn map_wmo_to_effect(
    wmo_code: i64,
    precipitation_mm: f32,
    snowfall_cm: f32,
    wind_ms: f32,
) -> (WeatherEffect, f32) {
    let is_snow_code = matches!(wmo_code, 71..=77 | 85..=86);
    if (is_snow_code || snowfall_cm > 0.0) && wind_ms >= 7.0 && !matches!(wmo_code, 95 | 96 | 99) {
        let base = if snowfall_cm > 0.0 {
            (snowfall_cm / 4.0).clamp(0.45, 1.0)
        } else {
            0.7
        };
        return (WeatherEffect::Blizzard, base);
    }

    match wmo_code {
        0 => (WeatherEffect::Clear, 0.25),
        1 | 2 => (WeatherEffect::Clouds, 0.35),
        3 | 45 | 48 => (WeatherEffect::Clouds, 0.85),
        51..=57 | 61 | 66 | 80 => {
            let inten = if precipitation_mm > 0.0 {
                (precipitation_mm / 2.5).clamp(0.2, 0.55)
            } else {
                0.35
            };
            (WeatherEffect::LightRain, inten)
        }
        63 | 67 | 81 => {
            let inten = if precipitation_mm > 0.0 {
                (precipitation_mm / 5.0).clamp(0.45, 0.85)
            } else {
                0.65
            };
            (WeatherEffect::Rain, inten)
        }
        65 | 82 => {
            let inten = (precipitation_mm / 6.0).clamp(0.8, 1.0);
            (WeatherEffect::HeavyRain, inten)
        }
        71 | 77 | 85 => {
            let inten = if snowfall_cm > 0.0 {
                (snowfall_cm / 2.0).clamp(0.25, 0.55)
            } else {
                0.35
            };
            (WeatherEffect::SnowLight, inten)
        }
        73 => {
            let inten = if snowfall_cm > 0.0 {
                (snowfall_cm / 3.0).clamp(0.5, 0.8)
            } else {
                0.65
            };
            (WeatherEffect::Snow, inten)
        }
        75 | 86 => {
            let inten = if snowfall_cm > 0.0 {
                (snowfall_cm / 4.0).clamp(0.8, 1.0)
            } else {
                0.9
            };
            (WeatherEffect::HeavySnow, inten)
        }
        95 | 96 | 99 => {
            let inten = (precipitation_mm / 5.0).clamp(0.75, 1.0);
            (WeatherEffect::Storm, inten)
        }
        _ => (WeatherEffect::Clouds, 0.4),
    }
}

/// Безопасный разбор JSON-ответа /v1/forecast без паник при отсутствии полей.
pub fn parse_forecast_json(body: &Value, city_label: String) -> Result<WeatherState, String> {
    let current = body
        .get("current")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing current object in forecast".to_string())?;

    let wmo_code = current
        .get("weather_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let temp_c = current
        .get("temperature_2m")
        .and_then(Value::as_f64)
        .unwrap_or(15.0) as f32;
    let wind_ms = current
        .get("wind_speed_10m")
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let wind_dir_deg = current
        .get("wind_direction_10m")
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let precipitation = current
        .get("precipitation")
        .or_else(|| current.get("rain"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let snowfall = current
        .get("snowfall")
        .and_then(Value::as_f64)
        .unwrap_or(0.0) as f32;
    let utc_offset_secs = body
        .get("utc_offset_seconds")
        .and_then(Value::as_i64)
        .unwrap_or(3 * 3600) as i32;

    let is_day = if let Some(flag) = current.get("is_day").and_then(Value::as_i64) {
        flag != 0
    } else {
        infer_is_day_from_daily(body, current.get("time").and_then(Value::as_str)).unwrap_or(true)
    };

    let (effect, intensity) = map_wmo_to_effect(wmo_code, precipitation, snowfall, wind_ms);

    Ok(WeatherState {
        effect,
        wmo_code,
        intensity,
        wind_ms,
        wind_dir_deg,
        temp_c,
        is_day,
        utc_offset_secs,
        city_label,
    })
}

fn infer_is_day_from_daily(body: &Value, current_time: Option<&str>) -> Option<bool> {
    let now = current_time?;
    let daily = body.get("daily")?;
    let sunrise = daily.get("sunrise")?.as_array()?.first()?.as_str()?;
    let sunset = daily.get("sunset")?.as_array()?.first()?.as_str()?;
    Some(now >= sunrise && now <= sunset)
}

/// Разбор ответа геокодера Open-Meteo с выбором первого подходящего результата.
pub fn parse_geocoding_json(body: &Value) -> Result<(Coords, String), String> {
    let results = body
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| "city not found in geocoding response".to_string())?;
    let first = results
        .first()
        .ok_or_else(|| "empty geocoding results".to_string())?;

    let lat = first
        .get("latitude")
        .and_then(Value::as_f64)
        .ok_or_else(|| "missing latitude".to_string())?;
    let lon = first
        .get("longitude")
        .and_then(Value::as_f64)
        .ok_or_else(|| "missing longitude".to_string())?;
    let name = first
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok((Coords { lat, lon }, name))
}

/// Загружает кеш координат из ./geo-cache.json.
pub fn load_geo_cache(dir: &Path) -> HashMap<String, Coords> {
    let path = dir.join(GEO_CACHE_FILE);
    let Ok(text) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_geo_cache(dir: &Path, cache: &HashMap<String, Coords>) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create data dir error: {e}"))?;
    let path = dir.join(GEO_CACHE_FILE);
    let json = serde_json::to_string_pretty(cache).map_err(|e| format!("geo cache json: {e}"))?;
    fs::write(path, json).map_err(|e| format!("write geo cache: {e}"))
}

/// Собирает reqwest::Client по маршруту, который вернул host.network().await.
pub async fn build_client_from_host(host: &HostLink) -> Result<reqwest::Client, String> {
    let net_val = serde_json::to_value(host.network().await).unwrap_or(Value::Null);
    if let Some(err) = net_val.get("error").and_then(Value::as_str) {
        return Err(format!("host network unavailable: {err}"));
    }

    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(12));

    if let Some(socks_addr) = net_val.get("socks").and_then(Value::as_str)
        && !socks_addr.is_empty()
    {
        let proxy_url = if socks_addr.contains("://") {
            socks_addr.to_string()
        } else {
            format!("socks5h://{socks_addr}")
        };
        let mut proxy =
            reqwest::Proxy::all(&proxy_url).map_err(|e| format!("invalid socks proxy: {e}"))?;
        let user = net_val.get("user").and_then(Value::as_str).unwrap_or("");
        let pass = net_val.get("pass").and_then(Value::as_str).unwrap_or("");
        if !user.is_empty() || !pass.is_empty() {
            proxy = proxy.basic_auth(user, pass);
        }
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|e| format!("failed to build http client: {e}"))
}

/// Выполняет полный цикл: город/координаты -> (геокодинг + кеш) -> Open-Meteo /v1/forecast.
pub async fn fetch_weather(
    host: &HostLink,
    data_dir: &Path,
    city_or_coords: &str,
) -> Result<WeatherState, String> {
    let trimmed = city_or_coords.trim();
    if trimmed.is_empty() {
        return Err("city or coordinates not set".to_string());
    }

    let client = build_client_from_host(host).await?;
    let (coords, label) = if let Some(parsed) = parse_coords(trimmed) {
        (parsed, format!("{:.2}, {:.2}", parsed.lat, parsed.lon))
    } else {
        let mut cache = load_geo_cache(data_dir);
        let key = trimmed.to_lowercase();
        if let Some(cached) = cache.get(&key).copied() {
            (cached, trimmed.to_string())
        } else {
            let mut geo_url =
                validate_allowed_url("https://geocoding-api.open-meteo.com/v1/search")?;
            geo_url
                .query_pairs_mut()
                .append_pair("name", trimmed)
                .append_pair("count", "10")
                .append_pair("language", "ru")
                .append_pair("format", "json");

            let resp = client
                .get(geo_url)
                .send()
                .await
                .map_err(|e| format!("geocoding request failed: {e}"))?;
            let json: Value = resp
                .json()
                .await
                .map_err(|e| format!("geocoding json parse failed: {e}"))?;
            let (found, name) = parse_geocoding_json(&json)?;
            cache.insert(key, found);
            let _ = save_geo_cache(data_dir, &cache);
            (
                found,
                if name.is_empty() {
                    trimmed.to_string()
                } else {
                    name
                },
            )
        }
    };

    let mut url = validate_allowed_url("https://api.open-meteo.com/v1/forecast")?;
    url.query_pairs_mut()
        .append_pair("latitude", &coords.lat.to_string())
        .append_pair("longitude", &coords.lon.to_string())
        .append_pair(
            "current",
            "temperature_2m,apparent_temperature,weather_code,wind_speed_10m,wind_direction_10m,precipitation,rain,snowfall,is_day",
        )
        .append_pair(
            "daily",
            "sunrise,sunset,weather_code,precipitation_probability_max",
        )
        .append_pair("timezone", "auto")
        .append_pair("forecast_days", "1")
        .append_pair("wind_speed_unit", "ms");

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("forecast request failed: {e}"))?;
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("forecast json parse failed: {e}"))?;

    parse_forecast_json(&json, label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_only_allowed_https_hosts() {
        assert!(validate_allowed_url("https://api.open-meteo.com/v1/forecast").is_ok());
        assert!(validate_allowed_url("https://geocoding-api.open-meteo.com/v1/search").is_ok());
        assert!(validate_allowed_url("http://api.open-meteo.com/v1/forecast").is_err());
        assert!(validate_allowed_url("https://evil.example.com/v1/forecast").is_err());
    }

    #[test]
    fn parses_coords_safely() {
        let c = parse_coords("53.2, 45.0").unwrap();
        assert!((c.lat - 53.2).abs() < 1e-6);
        assert!((c.lon - 45.0).abs() < 1e-6);
        assert!(parse_coords("120.0, 45.0").is_none());
        assert!(parse_coords("Саранск").is_none());
    }

    #[test]
    fn maps_wmo_codes_and_blizzard_threshold() {
        assert_eq!(map_wmo_to_effect(0, 0.0, 0.0, 1.0).0, WeatherEffect::Clear);
        assert_eq!(map_wmo_to_effect(2, 0.0, 0.0, 2.0).0, WeatherEffect::Clouds);
        assert_eq!(
            map_wmo_to_effect(61, 1.0, 0.0, 3.0).0,
            WeatherEffect::LightRain
        );
        assert_eq!(map_wmo_to_effect(63, 2.5, 0.0, 4.0).0, WeatherEffect::Rain);
        assert_eq!(
            map_wmo_to_effect(65, 6.0, 0.0, 5.0).0,
            WeatherEffect::HeavyRain
        );
        assert_eq!(
            map_wmo_to_effect(71, 0.0, 0.5, 2.0).0,
            WeatherEffect::SnowLight
        );
        assert_eq!(map_wmo_to_effect(73, 0.0, 1.5, 3.0).0, WeatherEffect::Snow);
        assert_eq!(
            map_wmo_to_effect(75, 0.0, 3.5, 3.0).0,
            WeatherEffect::HeavySnow
        );
        assert_eq!(
            map_wmo_to_effect(95, 3.0, 0.0, 12.0).0,
            WeatherEffect::Storm
        );
        // Снег при ветре >= 7 м/с превращается в метель, а дождь остаётся дождём
        assert_eq!(
            map_wmo_to_effect(73, 0.0, 1.5, 8.5).0,
            WeatherEffect::Blizzard
        );
        assert_eq!(map_wmo_to_effect(63, 2.0, 0.0, 7.0).0, WeatherEffect::Rain);
    }

    #[test]
    fn parses_forecast_fixture_and_daytime_fallback() {
        let fixture = json!({
            "utc_offset_seconds": 10800,
            "current": {
                "time": "2026-12-29T13:00",
                "temperature_2m": -6.5,
                "weather_code": 73,
                "wind_speed_10m": 8.2,
                "wind_direction_10m": 240.0,
                "snowfall": 1.8
            },
            "daily": {
                "sunrise": ["2026-12-29T08:10"],
                "sunset": ["2026-12-29T16:00"]
            }
        });

        let state = parse_forecast_json(&fixture, "Саранск".to_string()).unwrap();
        assert_eq!(state.effect, WeatherEffect::Blizzard);
        assert_eq!(state.wmo_code, 73);
        assert!(state.is_day);
        assert_eq!(state.utc_offset_secs, 10800);
        assert_eq!(state.city_label, "Саранск");
        assert!((state.temp_c + 6.5).abs() < 1e-4);
    }

    #[test]
    fn parses_geocoding_fixture_and_cache_roundtrip() {
        let fixture = json!({
            "results": [
                { "name": "Саранск", "latitude": 54.1838, "longitude": 45.1749 }
            ]
        });
        let (coords, name) = parse_geocoding_json(&fixture).unwrap();
        assert_eq!(name, "Саранск");

        let mut dir = std::env::temp_dir();
        dir.push(format!("yajarvis_geo_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let mut cache = HashMap::new();
        cache.insert("саранск".to_string(), coords);
        save_geo_cache(&dir, &cache).unwrap();

        let loaded = load_geo_cache(&dir);
        assert_eq!(loaded.get("саранск").copied(), Some(coords));

        let _ = fs::remove_dir_all(&dir);
    }
}
