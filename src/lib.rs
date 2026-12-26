use futures::future::join_all;
use serde::{Deserialize, Serialize};
use std::time::Instant;
use url::Url;
use wasm_bindgen::JsValue;
use worker::{
    event, Env, Fetch, Method, Request, RequestInit, Response, Result, ScheduleContext,
    ScheduledEvent,
};

const SNAPSHOT_KEY: &str = "snapshot";

#[derive(Clone, Debug, Deserialize, Serialize)]
struct MonitorConfig {
    id: String,
    name: String,
    url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Condition {
    Up { status_code: u16 },
    Slow { status_code: u16, latency_ms: u64 },
    Faulty { status_code: u16 },
    Silent { error: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MonitorResult {
    id: String,
    name: String,
    url: String,
    condition: Condition,
    latency_ms: Option<u64>,
    checked_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Snapshot {
    checked_at: String,
    slow_threshold_ms: u64,
    monitors: Vec<MonitorResult>,
}

#[event(fetch, respond_with_errors)]
async fn fetch_handler(req: Request, env: Env, _ctx: worker::Context) -> Result<Response> {
    let router = worker::Router::new()
        .get_async("/", |_req, _ctx| async move {
            Response::from_html(include_str!("../static/index.html"))
        })
        .get_async("/api/status", |_req, ctx| async move {
            let kv = ctx.kv("PULSE_STATE")?;
            match kv.get(SNAPSHOT_KEY).text().await? {
                Some(json) => Response::from_json(&serde_json::from_str::<Snapshot>(&json)?),
                None => Response::from_json(&serde_json::json!({
                    "checked_at": null,
                    "slow_threshold_ms": 1200,
                    "monitors": []
                })),
            }
        })
        .get("/health", |_req, _ctx| Response::ok("ok"));
    router.run(req, env).await
}

#[event(scheduled)]
async fn scheduled_handler(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) -> Result<()> {
    run_checks(env).await
}

fn configured_threshold(env: &Env) -> Result<u64> {
    let value = env.var("SLOW_THRESHOLD_MS")?.to_string();
    let parsed = value.parse::<u64>().map_err(|err| worker::Error::RustError(format!("SLOW_THRESHOLD_MS must be an integer: {err}")))?;
    Ok(parsed.max(1))
}

fn configured_monitors(env: &Env) -> Result<Vec<MonitorConfig>> {
    let raw = env.var("MONITORS")?.to_string();
    let monitors: Vec<MonitorConfig> = serde_json::from_str(&raw)
        .map_err(|err| worker::Error::RustError(format!("Invalid MONITORS JSON: {err}")))?;
    if monitors.len() > 20 {
        return Err(worker::Error::RustError("A maximum of 20 monitors is supported in this starter".into()));
    }
    let mut ids = std::collections::BTreeSet::new();
    for monitor in &monitors {
        if !ids.insert(monitor.id.as_str()) {
            return Err(worker::Error::RustError(format!("Duplicate monitor id: {}", monitor.id)));
        }
        if monitor.id.trim().is_empty() || monitor.name.trim().is_empty() {
            return Err(worker::Error::RustError("Monitor id and name must not be empty".into()));
        }
        let parsed = Url::parse(&monitor.url)
            .map_err(|err| worker::Error::RustError(format!("Invalid URL for {}: {err}", monitor.id)))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(worker::Error::RustError(format!("Only HTTP(S) URLs are allowed: {}", monitor.id)));
        }
    }
    Ok(monitors)
}

async fn check_one(monitor: MonitorConfig, threshold: u64) -> MonitorResult {
    let checked_at = js_sys::Date::new_0().to_iso_string().into();
    let started = Instant::now();
    let result = async {
        let request = Request::new(&monitor.url, Method::Get)?;
        let response = Fetch::Request(request).send().await?;
        let status = response.status_code();
        let latency = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let condition = classify_response(status, latency, threshold);
        Ok::<(Condition, Option<u64>), worker::Error>((condition, Some(latency)))
    }.await;

    let (condition, latency_ms) = match result {
        Ok(value) => value,
        Err(error) => (Condition::Silent { error: error.to_string().chars().take(180).collect() }, None),
    };
    MonitorResult { id: monitor.id, name: monitor.name, url: monitor.url, condition, latency_ms, checked_at }
}

async fn run_checks(env: Env) -> Result<()> {
    let monitors = configured_monitors(&env)?;
    let threshold = configured_threshold(&env)?;
    let kv = env.kv("PULSE_STATE")?;

    // Run endpoint checks concurrently; all targets come from deployment configuration,
    // never from an unauthenticated request parameter.
    let checks = monitors.into_iter().map(|monitor| check_one(monitor, threshold));
    let results = join_all(checks).await;
    let previous_json = kv.get(SNAPSHOT_KEY).text().await?;
    let previous = previous_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Snapshot>(raw).ok());

    for current in &results {
        if let Some(old) = previous.as_ref().and_then(|snapshot| snapshot.monitors.iter().find(|item| item.id == current.id)) {
            if !same_state(&old.condition, &current.condition) {
                send_transition_alert(&env, old, current).await?;
            }
        }
    }

    let snapshot = Snapshot {
        checked_at: js_sys::Date::new_0().to_iso_string().into(),
        slow_threshold_ms: threshold,
        monitors: results,
    };
    kv.put(SNAPSHOT_KEY, serde_json::to_string(&snapshot)?)?.execute().await?;
    Ok(())
}

async fn send_transition_alert(env: &Env, old: &MonitorResult, current: &MonitorResult) -> Result<()> {
    let topic = match env.secret("NTFY_TOPIC") {
        Ok(value) => value.to_string(),
        Err(_) => String::new(),
    };
    if topic.trim().is_empty() {
        return Ok(());
    }
    let title = format!("PulseCheck: {}", current.name);
    let message = format!("{} changed from {} to {}. {}",
        current.name,
        condition_label(&old.condition),
        condition_label(&current.condition),
        current.url,
    );
    let topic_url = format!("https://ntfy.sh/{}", topic.trim().trim_matches('/'));
    let mut init = RequestInit::new();
    init.with_method(Method::Post);
    init.with_body(Some(JsValue::from_str(&message)));
    let mut request = Request::new_with_init(&topic_url, &init)?;
    request.headers_mut()?.set("Title", &title)?;
    let response = Fetch::Request(request).send().await?;
    if !(200..300).contains(&response.status_code()) {
        return Err(worker::Error::RustError(format!("ntfy returned HTTP {}", response.status_code())));
    }
    Ok(())
}

fn classify_response(status_code: u16, latency_ms: u64, threshold_ms: u64) -> Condition {
    if !(200..400).contains(&status_code) {
        Condition::Faulty { status_code }
    } else if latency_ms > threshold_ms {
        Condition::Slow { status_code, latency_ms }
    } else {
        Condition::Up { status_code }
    }
}

fn same_state(left: &Condition, right: &Condition) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

fn condition_label(condition: &Condition) -> &'static str {
    match condition {
        Condition::Up { .. } => "Operational",
        Condition::Slow { .. } => "Slow",
        Condition::Faulty { .. } => "HTTP error",
        Condition::Silent { .. } => "Unreachable",
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_response, condition_label, same_state, Condition};

    #[test]
    fn every_condition_has_a_clear_label() {
        assert_eq!(condition_label(&Condition::Up { status_code: 200 }), "Operational");
        assert_eq!(condition_label(&Condition::Slow { status_code: 200, latency_ms: 1500 }), "Slow");
        assert_eq!(condition_label(&Condition::Faulty { status_code: 503 }), "HTTP error");
        assert_eq!(condition_label(&Condition::Silent { error: "timeout".into() }), "Unreachable");
    }

    #[test]
    fn response_is_classified_as_slow_above_the_threshold() {
        assert_eq!(classify_response(200, 1501, 1200), Condition::Slow { status_code: 200, latency_ms: 1501 });
        assert_eq!(classify_response(200, 1200, 1200), Condition::Up { status_code: 200 });
        assert_eq!(classify_response(503, 40, 1200), Condition::Faulty { status_code: 503 });
    }

    #[test]
    fn latency_changes_do_not_create_repeated_slow_alerts() {
        let first = Condition::Slow { status_code: 200, latency_ms: 1400 };
        let next = Condition::Slow { status_code: 200, latency_ms: 2400 };
        assert!(same_state(&first, &next));
        assert!(!same_state(&first, &Condition::Up { status_code: 200 }));
    }

    #[test]
    fn condition_serialization_uses_explicit_state_tag() {
        let value = serde_json::to_value(Condition::Slow { status_code: 200, latency_ms: 1500 });
        assert_eq!(value.ok().and_then(|json| json.get("state").and_then(|state| state.as_str()).map(str::to_owned)), Some("slow".into()));
    }
}
