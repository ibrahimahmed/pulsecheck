# PulseCheck 2.0

A small Rust uptime monitor built for Cloudflare Workers. It checks a configured list of HTTP(S) endpoints every minute, publishes the latest results to a tiny dashboard, and sends ntfy alerts when a service changes state.

## What changed from 1.0

The old version used an always-on Axum server, Tokio loop, SQLite database, and Docker/Render deployment. That was unnecessary for a personal uptime monitor. Version 2.0 is a scheduled Cloudflare Worker with KV used only for the latest snapshot and previous state comparisons.

## Features

- Scheduled checks every minute using a Cloudflare Cron Trigger.
- Concurrent checks for up to 20 configured endpoints.
- Explicit Rust domain model: `Up`, `Slow`, `Faulty`, and `Silent`.
- **Slow-response detection:** a successful endpoint that exceeds `SLOW_THRESHOLD_MS` is marked Slow rather than healthy.
- ntfy notifications only on state transitions, so a persistent outage does not spam you every minute.
- Small read-only dashboard showing status and response time.
- No user-submitted URLs or public monitor-management API; targets are deployment configuration, reducing SSRF and abuse risk.

## Architecture

```text
Cloudflare Cron Trigger (every minute)
              |
              v
       Rust Worker checks
       configured endpoints
              |
       +------+------+
       |             |
       v             v
   Cloudflare KV   ntfy.sh
   latest state    transition alerts
       |
       v
  Read-only dashboard
```

KV stores one current snapshot. This is not a historical metrics database. A later version could add durable history if the product needs it.

## Requirements

- Rust toolchain with `wasm32-unknown-unknown` target.
- `worker-build` (`cargo install worker-build`).
- Wrangler CLI (`npm install -g wrangler`) and a Cloudflare account.

## Setup

1. Create a KV namespace:

   ```sh
   npx wrangler kv namespace create PULSE_STATE
   npx wrangler kv namespace create PULSE_STATE --preview
   ```

2. Copy the two namespace IDs printed by Wrangler into `wrangler.toml`, replacing both `REPLACE_WITH_...` values.

3. Edit `MONITORS` in `wrangler.toml`. Keep it valid JSON. Each monitor requires a unique `id`, a display `name`, and an `https://` or `http://` URL. Keep the list to 20 endpoints or fewer.

4. Set `SLOW_THRESHOLD_MS`. For example, `1200` means a successful response taking more than 1.2 seconds is marked Slow.

5. (Optional) Create an ntfy topic name and store it as a Worker secret:

   ```sh
   npx wrangler secret put NTFY_TOPIC
   ```

   Enter the topic name when prompted. The alert destination is `https://ntfy.sh/<topic>`. Treat the topic name as a secret; anyone who knows it can publish to it.

6. Build and run locally:

   ```sh
   rustup target add wasm32-unknown-unknown
   cargo install worker-build
   npx wrangler dev
   ```

7. Deploy:

   ```sh
   npx wrangler deploy
   ```

The dashboard is served at the Worker URL. `/api/status` returns the latest snapshot and `/health` returns `ok`. The first snapshot appears after the first scheduled invocation; use `npx wrangler dev --test-scheduled` for local Cron Trigger testing.

## Alert behaviour

The first check establishes a baseline and does not send a notification. After that, notifications are sent only when a monitor changes between states:

- Operational → Slow
- Slow → Operational
- Operational/Slow → HTTP error or unreachable
- HTTP error/unreachable → Operational/Slow

A change from one HTTP error code to another is also a state change in this starter and will alert. A service that remains down will not send a new alert every minute.

## Verification checklist

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --target wasm32-unknown-unknown -- -D warnings`
- [ ] `cargo test`
- [ ] `npx wrangler dev --test-scheduled` and inspect `/api/status`
- [ ] Simulate a slow endpoint and confirm it appears as Slow
- [ ] Confirm ntfy receives one alert on a state transition, not every scheduled run
- [ ] Deploy and inspect the public dashboard

## Deliberate limits

- Configuration is edited in `wrangler.toml`; there is no public add-monitor form.
- Latest state only; no historical chart or uptime SLA calculation.
- One-minute schedule; actual invocation timing is controlled by Cloudflare.
- Starter target limit is 20 endpoints. Increase it only after considering Worker subrequest and execution limits.
- This package has not been compiled or deployed in the authoring environment. Run the verification checklist before treating it as production-ready.

## License

MIT. See `LICENSE`.
