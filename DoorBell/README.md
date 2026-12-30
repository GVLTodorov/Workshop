<div align="center">
  <img src="icon.svg" alt="DoorBell" width="120" height="120" />

  # DoorBell

  <em>Sends a Telegram message when an unknown device joins the home network.</em>

  [![CI](https://github.com/GVLTodorov/Workshop/actions/workflows/doorbell.yml/badge.svg)](https://github.com/GVLTodorov/Workshop/actions/workflows/doorbell.yml)
</div>

---

DoorBell asks a MikroTik router which devices it can see, compares them with the ones it already
knows, and alerts once for each new one. It never scans the network itself. See [reqs.md](reqs.md)
for the full requirements.

## Status

Version 1 is built: it polls the router, remembers devices, and sends alerts. Still to do is the
one-week comparison with WatchYourLAN ([reqs.md, Section 8.5](reqs.md#85-replacing-watchyourlan)).

## How it alerts

- **Every start:** a short message with the version, or `dev` if it isn't a released image.
- **First run:** every connected device counts as known, and so does every device that has a DHCP
  lease but is offline. You get one summary message. Look through the router's lease list before
  this, because DoorBell won't tell you about anything that is already in it.
- **New device:** one message with its name, type, IP address, MAC address, source, and time first
  seen. It never alerts again, even if it leaves and returns or changes its name or address. The log
  gets a line with the same details.
- **Type:** a guess at whether it is a phone, tablet, TV, PC, or camera, from its name and what it
  tells the DHCP server. Without a clear clue it is `unknown`.
- **More than 5 waiting at once:** combined messages, with up to 20 devices in each.
- **Telegram unreachable:** the alert stays in the database and is retried on every poll, also after
  a restart.

To make DoorBell treat every device as unknown again, stop it and delete the database file.

## Status page

Open the service's address in a browser. The page shows whether the router and Telegram work, with
the error if one doesn't, and lists every known device: its probable type, who is online, when the others were last seen,
and which ones are new in the last 24 hours. It reloads every 30 seconds.

It can't change anything and has no login, so keep the port on the LAN.

## Router setup

DoorBell needs RouterOS 6.43 or newer and its own read-only user:

```
/user group add name=doorbell policy=read,api
/user add name=doorbell group=doorbell password=<password>
```

- **Set `INTERFACES` to your LAN bridge**, usually `bridge`. Otherwise the provider's gateway, on the
  WAN interface, can be reported as a device.
- **Without TLS the password crosses the LAN unencrypted.** For `MIKROTIK_USE_TLS=true`, the router's
  `api-ssl` service must be enabled and have a certificate. If that certificate is self-signed, also
  set `MIKROTIK_INSECURE_SKIP_VERIFY=true`.

## Telegram setup

1. Send `/newbot` to [@BotFather](https://t.me/BotFather). The token it returns is
   `TELEGRAM_BOT_TOKEN`.
2. Send your new bot any message. A bot can't start a conversation itself.
3. Open `https://api.telegram.org/bot<token>/getUpdates`. The `id` under `chat` is
   `TELEGRAM_CHAT_ID`.

## Quick start

### Local

Requires [rustup](https://rustup.rs), which installs the version pinned in
[rust-toolchain.toml](rust-toolchain.toml), and a C compiler for the bundled SQLite.

Copy [.env.example](.env.example) to `.env` and fill it in. DoorBell reads only environment
variables, so load the file first:

```bash
set -a; source .env; set +a
cargo run
```

```powershell
Get-Content .env | Where-Object { $_ -match '^\w+=' } | ForEach-Object {
    $name, $value = $_ -split '=', 2
    Set-Item "Env:$name" $value
}
cargo run
```

In VS Code, open this folder and press **F5**. It loads `.env` itself and needs the CodeLLDB
extension.

### Docker

Copy [.env.example](.env.example) to `.env` and fill it in. [docker-compose.yml](docker-compose.yml)
reads the router, Telegram, and `INTERFACES` values from it. Then:

```bash
docker compose up -d --build
```

The status page is then on <http://localhost:8142>, and the metrics are on
<http://localhost:8142/metrics>. To use another port, set `HOST_PORT` in `.env`.

## Project structure

```
migrations/          SQLite schema, applied in order at startup
src/main.rs          Startup, shutdown, and the healthcheck command
src/config.rs        Environment variables
src/monitor.rs       Polling loop, and when to send what
src/router.rs        Which devices are present: DHCP leases merged with ARP entries
src/kind.rs          What a device probably is: phone, tablet, TV, PC, or camera
src/routeros.rs      RouterOS API client: login and print only
src/telegram.rs      Telegram client
src/message.rs       Text of the messages, and escaping of device names
src/storage.rs       SQLite
src/http.rs          The HTTP server: status page, /healthz, and /metrics
src/page.rs          HTML of the status page, styled by page.css
src/status.rs        What the polling loop tells the status page
src/metrics.rs       Prometheus metrics
src/healthcheck.rs   Client side of /healthz, for the container
tests/               Integration tests, with a fake router and Telegram in tests/support
```

## Checks

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The [pipeline](../.github/workflows/doorbell.yml) runs the same commands.
