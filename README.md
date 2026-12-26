# PulseCheck

A self-hostable website/API uptime monitor built with Rust, Axum, Tokio, SQLx and SQLite.

## Features
- Add HTTP/HTTPS endpoints to monitor
- Tokio background worker checks endpoints every 30 seconds
- Response-time measurements and status history
- Uptime percentage and latest status
- Responsive browser dashboard
- SQLite persistence; no external database required

## Run locally
Requires stable Rust.

```bash
cp .env.example .env
cargo run
```

Open http://localhost:3000.

## API
- `GET /health` — checks process and database connectivity
- `GET /api/monitors` — list monitors
- `POST /api/monitors` — `{"name":"My site","url":"https://example.com"}`
- `DELETE /api/monitors/:id` — delete monitor
- `GET /api/monitors/:id/checks` — recent check history

## Deploy to Render
1. Push this repository to GitHub.
2. In Render, choose **New → Blueprint** and connect the repository (or create a Docker Web Service).
3. Render reads `render.yaml`; review the service, region, Starter plan and 1 GB persistent disk before applying.
4. Deploy and wait for the build to finish.
5. Open the generated `https://<service>.onrender.com` URL.
6. Verify `/health`, then add a site in the dashboard.

The included Blueprint uses a paid Starter web service because SQLite needs a persistent disk to retain data across deploys/restarts. If you choose a free instance without a disk, data is ephemeral and can be lost on restart/redeploy. Render disks are available on paid services.

## Local Docker
```bash
docker build -t pulsecheck .
docker run --rm -p 10000:10000 -e PORT=10000 -v pulsecheck-data:/data pulsecheck
```

## Portfolio talking points
- Tokio background task and concurrent HTTP checks
- Async HTTP client with explicit timeouts
- SQLx persistence and runtime schema initialization
- Latency measurement and availability aggregation
- REST API and responsive dashboard
- Containerized deployment and health checks

## Security and production-hardening notes
This is a portfolio MVP, not a production-grade public monitoring service. It currently has no user authentication, per-user quotas, request rate limits, or comprehensive SSRF/DNS-rebinding protection. Do not expose it as an unrestricted public service or monitor private/internal URLs. Before opening signups, add authentication, strict destination IP validation at connection time, quotas/rate limiting, audit logging, and multi-tenant isolation.
