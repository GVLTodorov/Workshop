# DoorBell — Requirements

## 0. Concept

A small self-hosted service that **sends a Telegram message when an unknown device joins the home
network**. It asks the MikroTik router which devices it can see, compares them with a database of
known devices, and alerts once for each new one.

It replaces [WatchYourLAN](https://github.com/aceberg/WatchYourLAN). DoorBell never scans the
network itself, so it needs no host networking, no extra container privileges, and never puts the
host's network card into promiscuous mode.

**Status:** version 1 is built. See the [README](README.md#status).

## 1. Scope

### 1.1 Version 1

- Poll the router for devices.
- Remember known devices in SQLite.
- Send one Telegram alert per new device.
- Expose Prometheus metrics and a health endpoint.
- Show a read-only status page with the known devices.

### 1.2 Later, not in version 1

- Naming and approving devices on the web page.
- Vendor name looked up from the MAC address.
- Alert when a chosen device goes offline or comes back.
- ARP scan for devices the router cannot see (see [Section 9](#9-known-limitations)).

### 1.3 Out of scope

- Blocking devices or changing anything on the router. Access is **read-only**.
- Routers other than MikroTik.

## 2. Tech Stack

**Rust**, stable toolchain, one binary, one container.

| Need | Candidate |
| --- | --- |
| Async runtime | `tokio` |
| HTTP server (status page, `/metrics`, `/healthz`) | `axum` |
| HTTP client (Telegram) | `reqwest` with `rustls` |
| SQLite | `rusqlite` with the `bundled` feature |
| Logging | `tracing` |
| RouterOS API | own small client, with `tokio-rustls` for TLS (see [Section 10](#10-open-decisions)) |

- Commit `Cargo.lock`, and pin the toolchain in `rust-toolchain.toml`.
- No `unsafe` code in this project.
- No `unwrap()` or `expect()` on anything that comes from the network, the database, or
  configuration.

## 3. Finding Devices

### 3.1 Router connection

- Uses the classic RouterOS binary API: port `8728`, or `8729` with TLS. The existing
  [MikroTik exporter](https://github.com/GVLTodorov/Exporrters/tree/main/mikrotik) uses the same
  API and is a reference for connection settings.
- Logs in with its own RouterOS user that only has the `read` and `api` policies.
- Every connection and request has a timeout.

### 3.2 Sources

| Source | RouterOS path | Entries that count as present |
| --- | --- | --- |
| DHCP leases | `/ip/dhcp-server/lease` | `status=bound` |
| ARP table | `/ip/arp` | complete entries with a MAC address, not disabled or invalid |

- The two lists are merged by MAC address. **The MAC address identifies the device**; IP address
  and name can change.
- MAC addresses are normalised to upper case with colons before they are compared or stored.
- `INTERFACES` can limit ARP entries to chosen router interfaces, so that neighbours on the WAN
  side are not reported. `DHCP_SERVERS` does the same for leases.

### 3.3 Device name

First non-empty value of: DHCP lease comment, DHCP host name, ARP comment, `unknown`.

A device with a static IP address can still have a lease that it does not use. The comment or host
name of that lease is tried just before `unknown`, because it may be out of date. It gives only the
name: such a lease does not make a device present.

### 3.4 Failed polls

- A failed or partial poll is **never** treated as "no devices". It is logged and counted, the
  stored data stays unchanged, and the next poll runs at the normal interval.
- The service keeps running while the router is unreachable, and also starts without it.

### 3.5 Device type

A guess at whether a device is a phone, tablet, TV, PC, or camera, from two clues:

- **Name:** a known word or model, such as `LGwebOSTV` or `ThinkPad`.
- **DHCP class** (`class-id` of the lease): `android-dhcp-*` suggests a phone, and `MSFT *` a PC.

The name wins, because some cameras report the Windows class. The type is `unknown` when there is no
clue, or when one says phone and the other PC. Both clues come from the device, so the type is never
more than a hint. The network is not scanned to find out more.

## 4. Alerts

### 4.1 First run

The first successful poll saves every device as known and sends **one** summary message ("Now
watching 34 devices"), not one alert per device. The database records that this has happened, so a
restart does not repeat it.

Devices that are offline but still have a DHCP lease are saved as known too. Otherwise each of them
would send an alert when it next connects. The cost is that an unfamiliar device that already has a
lease is not reported, so the lease list should be checked before the first run. On later polls, a
lease alone means nothing: only present devices (see [Section 3.2](#32-sources)) can alert.

### 4.2 New device

- A MAC address that is not in the database triggers one alert, then counts as known. It does not
  alert again when it reconnects or changes IP address or name.
- The message contains the name, type (see [Section 3.5](#35-device-type)), IP address, MAC address,
  source, and time first seen. The name, type, IP address, and MAC address are also logged.
- If the MAC address is **randomised** (the locally administered bit is set), the message says so,
  because it may be a known phone using a new address.
- When one poll finds more than 5 new devices, they are sent as a single combined message.
  A combined message holds up to 20 devices, because Telegram limits the length of a message.

### 4.3 Delivery

- The device is saved as "alert pending" before sending, and marked as sent only after Telegram
  accepts the message. Pending alerts are retried on later polls and after a restart. A rare
  duplicate is acceptable; a lost alert is not.
- Respects Telegram's `retry_after` when rate limited.
- Device names come from the devices themselves, so they are **untrusted**: escape them for the
  Telegram parse mode and limit their length.

### 4.4 Startup

Every start sends one short message with the version, such as "DoorBell has started, version v1.2.3",
whether or not the router can be reached. If Telegram is unavailable, it is sent on a later poll. The
version is the release number from the pipeline, or `dev` for any other build.

## 5. Storage

One SQLite file in `/data`, with versioned migrations applied at startup.

| Column | Notes |
| --- | --- |
| `mac` | Primary key |
| `name` | Latest name from the router |
| `ip` | Latest IP address |
| `source` | Source that first reported it |
| `first_seen`, `last_seen` | UTC |
| `alert_state` | `baseline`, `pending`, or `sent` |
| `class_id` | Latest DHCP class, if any |

Presence history is not stored here. Prometheus keeps it, through the metrics below.

## 6. HTTP Endpoints

- `GET /`: status page for people, read-only and without scripts. It shows:
  - the most serious current problem, with its error: checking has stopped, the last check failed, or
    Telegram messages are delayed
  - how many devices are online and known, and how many alerts are waiting
  - every known device, ordered by IP address, with its name, type (see
    [Section 3.5](#35-device-type)), MAC address, last seen, and first seen. It marks randomised MAC
    addresses, and devices that alerted in the last 24 hours.

  After a failed poll it keeps showing the last known devices and says so. Device names are untrusted
  here too (see [Section 4.3](#43-delivery)).
- `GET /healthz`: `200` with `{"status":"ok"}` while the polling loop is running. It must **not**
  fail because the router or Telegram is down, since restarting the container would not help.
- `GET /metrics`: Prometheus format, sent as plain text to browsers so that they show it.

| Metric | Type | Meaning |
| --- | --- | --- |
| `doorbell_router_up` | gauge | 1 if the last poll succeeded |
| `doorbell_last_success_timestamp_seconds` | gauge | Time of the last successful poll |
| `doorbell_poll_failures_total` | counter | Failed polls |
| `doorbell_devices_known` | gauge | Devices in the database |
| `doorbell_devices_present` | gauge | Devices seen in the last successful poll |
| `doorbell_new_devices_total` | counter | New devices found |
| `doorbell_alerts_pending` | gauge | Alerts not delivered yet |
| `doorbell_alert_failures_total` | counter | Failed Telegram requests |
| `doorbell_device_present{mac,name}` | gauge | 1 for each device present now; absent devices have no series |

None of these has authentication, so the port must stay on the LAN and not be routed through
Traefik.

## 7. Configuration

Environment variables only. A missing required value or an invalid value stops the service at
startup with a clear message.

| Variable | Default | Description |
| --- | --- | --- |
| `MIKROTIK_ADDRESS` | *(required)* | Router host name or IP address |
| `MIKROTIK_USER` | *(required)* | Read-only RouterOS user |
| `MIKROTIK_PASSWORD` | *(required)* | Its password |
| `MIKROTIK_USE_TLS` | `false` | Use the encrypted API |
| `MIKROTIK_INSECURE_SKIP_VERIFY` | `false` | Accept a self-signed certificate |
| `MIKROTIK_API_PORT` | `8728`, or `8729` with TLS | API port |
| `MIKROTIK_TIMEOUT` | `10s` | Connection and request timeout |
| `POLL_INTERVAL` | `60s` | Time between polls, minimum `10s` |
| `INTERFACES` | *(all)* | Comma-separated router interfaces for ARP entries |
| `DHCP_SERVERS` | *(all)* | Comma-separated DHCP server names for leases |
| `TELEGRAM_BOT_TOKEN` | *(required)* | Bot token |
| `TELEGRAM_CHAT_ID` | *(required)* | Chat that receives the alerts |
| `LISTEN_PORT` | `8080` | Port for the status page, `/metrics`, and `/healthz` |
| `DATABASE_PATH` | `/data/doorbell.db` | SQLite file |
| `LOG_LEVEL` | `info` | `error`, `warn`, `info`, `debug` |
| `TZ` | `UTC` | Time zone for times in messages and on the status page |

Passwords and tokens must never appear in logs or error messages. The Telegram token is part of the
request URL, so HTTP client errors need the URL removed before they are logged.

## 8. Build, Test, and Deploy

### 8.1 Development

- Runs with `cargo run`, and with F5 from VS Code (`.vscode/launch.json`).
- Includes an `.env.example` with placeholder values only.

### 8.2 Tests

- **Unit:** merging sources, MAC normalisation, randomised MAC detection, name choice, message
  escaping, configuration parsing.
- **Integration:** a fake RouterOS server and a fake Telegram server, with a real SQLite file.
- These cases must be covered:
  - first run sends one summary and no device alerts
  - a new device alerts exactly once, including after a restart
  - a failed poll changes nothing
  - an alert that Telegram rejects is sent later
  - a restart before the alert was sent still delivers it
- No test needs a real router or Telegram bot.

### 8.3 Pipeline

- `.github/workflows/doorbell.yml`, following [retroboard.yml](../.github/workflows/retroboard.yml):
  runs for changes in `DoorBell/`, and tests must pass before an image is published.
- Checks: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`.
- Versions are `DoorBell-vX.Y.Z` git tags. The image is `ghcr.io/gvltodorov/workshop/doorbell`,
  tagged `X.Y.Z`, plus `latest` on `main`.
- Add DoorBell to [renovate.json](../renovate.json) and to the table in the
  [Workshop README](../README.md).

### 8.4 Container

- Multi-stage build with a minimal runtime image, running as a non-root user.
- `HEALTHCHECK` calls the binary itself (`doorbell healthcheck`), so the image needs no `curl`.
- Has a `dev.dozzle.icon` label, like the other images.
- Stops cleanly on `SIGTERM`.
- Works on a normal bridge network with all capabilities dropped. `/data` is the only writable
  path.
- Includes an example `docker-compose.yml` that reads its values from `.env`, which is never committed.
- Target: under 30 MB of memory in normal use. This is a goal to measure, not a test.

### 8.5 Replacing WatchYourLAN

Run both side by side for one week and compare the devices they find. Remove WatchYourLAN only if
DoorBell missed nothing important.

## 9. Known Limitations

- A device with a static IP address that never talks to the router will not be found.
- A phone that changes its randomised MAC address is reported as a new device.
- A device that joins and leaves between two polls is usually still found, because its lease
  remains, but this is not guaranteed.
- Someone who copies a known MAC address is not detected. DoorBell is a notification tool, not a
  security control.

## 10. Open Decisions

1. **RouterOS API client:** decided, a small client of our own ([routeros.rs](src/routeros.rs)).
   Only login and `print` are needed, and `mikrotik-rs`, the main crate with TLS support, is
   licensed under AGPL-3.0. It needs RouterOS 6.43 or newer.
2. **Bridge host table** (`/interface/bridge/host`) as a third source: it could find some devices
   that have no lease or ARP entry, but it has no IP address or name. Compare it with the other two
   on the real router first.
