# VantDesk (self-hosted fork)

English | [中文](README.md)

VantDesk (formerly rustdesk-server-pro) is a self-hosted remote desktop server based on the official open-source [rustdesk-server](https://github.com/rustdesk/rustdesk-server): an account system and web admin console on top of the official hbbs / hbbr; the official RustDesk client works with it without any modification.

> This project is an independent fork and is not affiliated with the official paid RustDesk Server Pro. License: AGPL-3.0, same as upstream.

📦 **[Deployment guide](docs/DEPLOY-en.md)** | 📦 **[部署文档（中文）](docs/DEPLOY.md)** | 📝 **[Changelog](CHANGELOG.md)**

| Device list | Device log |
| :---: | :---: |
| ![Console device list](docs/images/console-devices-en.png) | ![Console device log](docs/images/console-logs-en.png) |

## Quick deployment

Docker image `tesx/vantdesk` (hbbs + hbbr in one deployment, no assembly); see [Docker deployment](#docker-deployment). Binary packages are on [Releases](https://github.com/wirh/vantdesk/releases).

## Extra features over the official open-source edition

- **Account system**: registration / login (the first registered account becomes admin); console login protected by an image captcha; the official client signs in with the same account, and devices are auto-bound to their owner account
- **Web console** (default port 21114): user management, device list, server settings, API key management; device and user lists are scoped per account — regular users only see their own
- **Device groups** (device-group and user-group management; grants are scoped per connection type and enforced server-side; open mode by default, strict mode optional)

- **Generate client**: one-click generation of an official client with the server address and key pre-bound, in install mode by default (double-click installs and writes the configuration) or portable mode (double-click runs without installing); each generation yields a tokenized short download link (the full link keeps working too), and deleting the generation record invalidates the link; any signed-in user can generate for themselves
- **Manual config card + config QR code**: the console shows the ID server / relay server / API server / key directly, so existing official clients can join by filling in the four values; the Android client imports the config by scanning the QR code
- **One-click copy config**: generates a config string in the same format as the official Pro console's — paste it into the official client to import
- **Audit logs**: connection audit, file-transfer audit and alarm audit, all exportable to CSV under the current filter; an in-progress session can be force-disconnected from the console
- **Log management**: a fully instrumented operation log (logins, settings changes, client generations and more; filterable and clearable); a device log records when each device comes online and goes offline
- **Address book sync**: the client address book syncs with the account, and devices bound to the account are merged into it automatically
- **API keys**: API keys with the `rdt_` prefix; the server only stores their SHA-256 hash; keys can carry a remark and are managed in the console
- **Security hardening**: brute-force lockout on login (locks the public IP the client connected from first, falling back to the account when no public IP is available; IP lock and account lock can be toggled independently), an open-registration switch, separate listeners for the management plane and client endpoints (`--console-listen`), optional HTTPS (`--tls-cert` / `--tls-key`)
- **Heartbeat strategy push**: optionally pushes "allow remote config modification" to clients
- **Require-login switch**: when on, clients that have not logged in cannot establish connections; server-side validation errors deny by default, and tokens of disabled accounts stop working
- **SSO sign-in**: OIDC (Keycloak, Authentik, Microsoft Entra ID, etc.) and LDAP/AD domain accounts for both the console and the client; auto-provisioning on first sign-in, admin-group and AD-group mapping synced to user groups; off by default, existing sign-in unaffected
- **PostgreSQL support**: SQLite by default with zero configuration; one-click migration to PostgreSQL from Server Configuration (account and device data together, automatic rollback on failure, original SQLite files kept for switching back), or set `DATABASE_URL` directly

| Device groups | Database |
| :---: | :---: |
| ![Device groups](docs/images/console-groups-en.png) | ![Database](docs/images/console-database-en.png) |

- **Device groups and authorization policy**: group devices and grant access to users or user groups per connection type (remote control, file transfer, port forwarding, terminal, camera), enforced server-side; open mode by default leaves existing connections unaffected, with an optional strict mode
- **Geo-nearest multi-relay selection**: optional MaxMind city-level GeoIP database (`geoip-city.mmdb`); picks the nearest relay by the summed geographic distance to both peers, falling back to the official round-robin when the database is missing or coordinates cannot be resolved
- **Relay node management**: a resident agent (relay-agent) runs on each relay host; the console generates a one-time registration link to enroll it; the server pushes the keypair and config (port, speed limits, restart) over encrypted channels; nodes self-report their public IP, the console shows node details, and a node can be added to or removed from the relay rotation list manually — effective immediately, no restart needed; running `relay-agent update` on the relay host updates hbbr and relay-agent from the command line (verify, replace, restart, rollback on failure)
- **Main-deployment relay key validation**: the main deployment's hbbr runs with `-k -`, so clients with a mismatched key are refused on relay
- **KX encryption on the 21116 control channel**: secure_tcp KX v0 encrypts login traffic; old clients can still connect in plaintext
- **Online one-click update**: check GitHub Releases from the console, read the full changelog, download and stage, auto-replace on restart (hbbs and hbbr are replaced together); opt in to preview releases with the "check for preview versions" checkbox
- **Template download**: hbbs has a built-in downloader that fetches the latest official client as the generation template; a global "Mirror acceleration" switch in Server Configuration (off: direct download only; on: download via acceleration mirrors with slow-source failover) is shared by template download and one-click update
- **Other-platform download links**: official macOS / Linux / Android / iOS download links, plus a mirror-acceleration checkbox
- **Device remarks**: editable remarks in the device list (admins edit any device, users their own), stored separately so heartbeats never overwrite them; notifications carry the remark (hostname when no remark is set)
- **Reverse-proxy source IP**: a "Trust reverse-proxy forwarding headers" switch in Server Configuration (off by default); enable it when the console is reached through a WAF / reverse proxy so logs, notifications, and lockout use the real source IP from X-Forwarded-For
- **Notifications**: one-way ServerChan / DingTalk / Feishu / WeCom (group bot and self-built app) / WeChat Official Account template-message push for login, device online/offline, and new-device events; master switch in Server Configuration, off by default, with test send; each of the six apps has its own switch and disabled apps are not sent to
- **Email configuration and alerts**: a dedicated Email Configuration page under Server Configuration for the SMTP host / port / encryption (SSL/TLS, STARTTLS, or none) / username / password / sender, with the password stored encrypted and never echoed back; email alerts are the seventh notification channel, with multiple recipients for login, device online/offline, and new-device events and a test send; binding an email address in the profile takes effect only after a verification code confirms ownership, and admins see the address and its verification state in the user list; "Forgot password" on the sign-in page requires the built-in graphic captcha before a code is sent, and resets the password with a 6-digit code sent to the verified mailbox (10-minute validity, anti-bombing rate limits, all sessions revoked on reset, entry hidden until SMTP is configured)

- **Console navigation**: Overview, Server Configuration (Basic / Database / Security / Single Sign-On (SSO) / Enterprise LDAP/AD / Email Configuration / Notifications / Generate Client / API keys), User Management (User Groups / Permissions / User List), Device Management (Device Groups / Device List / Relay Nodes), Audit Management (Audit Records / Log Management), each sub-item on its own page; console IP/port editable in Basic Configuration (trial-bind validated, applies on restart)
- **Console experience**: Chinese/English switch (Chinese by default; the choice is remembered); light / dark / follow-system themes; user avatars (a preset is assigned randomly once and stored, replaceable or uploadable); a global search in the top bar; a responsive layout (the sidebar collapses to an icon rail on narrow screens and to a drawer on phones); the current section is written to the address bar hash, so a refresh keeps your place
- **Windows service support**: `winservice/` provides the rdsvc.exe service host and management scripts to register hbbs / hbbr as auto-start Windows services
- **Docker deployment**: s6 and classic images (published to Docker Hub and GHCR), with docker-compose and Kubernetes examples included
- **ARM64 support**: aarch64 glibc and musl static packages; the musl build runs on OpenWrt soft-routers
- **Runtime files stay put**: everything the server produces at runtime (databases, logs, keys, etc.) lands in the server program's own directory

| Area | Official open-source edition | This project |
| --- | --- | --- |
| Accounts | None | Registration / login; the first registered account is admin; the client and the console share accounts |
| Admin UI | None | Web console (port 21114 by default): overview, devices, user management, API keys, client generation, server settings |
| Device ownership | None | Devices auto-bind to the account on client login; device / user lists are scoped per account |
| Client distribution | Fill in the server address and key by hand | Console-generated pre-bound packages + tokenized download links, or fill in the four values from the manual config card |
| API | None | `rdt_`-prefixed Token API (only SHA-256 hashes stored); programmable device queries and more |
| Security | Key only | Brute-force lockout on login (account + IP), registration switch, separate listener for the management plane, optional HTTPS |
| Strategy push | None | Heartbeat pushes "allow remote config modification" |
| Multi-relay routing | Round-robin | Optional geo-nearest: with a MaxMind city database, picks the nearest relay by the distance to both peers; falls back to round-robin without one |
| Windows deployment | Start the processes by hand | Windows service host (winservice/), registrable as an auto-start service |
| Runtime files | Partly written to the OS user directory | Everything lands in the server program's own directory, so the whole directory can be migrated |

## Screenshots

> The screenshots below come from a local demo instance (sample data; the public address is the reserved example domain server.example.com).

| Login page | Overview |
| :---: | :---: |
| ![Console login page](docs/images/console-login-en.png)<br>Image captcha, switchable to text questions; brute-force lockout on login | ![Console overview](docs/images/console-overview-en.png)<br>Registered users / bound devices / registered terminals |
| **Device list** | **Generate client** |
| ![Device list](docs/images/console-devices-en.png)<br>Devices auto-bind to their owner account after the client signs in, via heartbeat; online status, version and last seen at a glance | ![Generate client](docs/images/console-generate-en.png)<br>One-click generation of an official client with the server address and key pre-bound, encoded into the filename; install mode by default — double-click installs and writes the configuration — or portable mode; downloads use tokenized links that stop working when the record is deleted. The lower half is the manual config card for existing official clients |
| **Server configuration** | **Device log** |
| ![Server configuration](docs/images/console-settings-en.png)<br>Public address, API address override, template mirror, open registration switch, allow-remote-config-modification push, currently effective ports | ![Device log](docs/images/console-logs-en.png)<br>The Device Log view of the Log Management page: each device's online and offline events, with offline inferred from the last heartbeat |

## Ports (defaults; all changeable via startup flags)

| Port | Purpose |
| --- | --- |
| 21114 / TCP | API and web console (the console can be split onto its own address with `--console-listen`) |
| 21115 / TCP | NAT type test |
| 21116 / TCP + UDP | ID registration and punch-hole signaling (UDP must be open) |
| 21117 / TCP | Relay forwarding |
| 21118 / TCP | WebSocket (ID) |
| 21119 / TCP | WebSocket (relay) |

## Quick start

See [docs/DEPLOY-en.md](docs/DEPLOY-en.md) for deployment, upgrades, and per-version change notes. On Ubuntu, register the system service (start on boot, restart on crash) with `sudo ./install-service.sh` in the program directory; remove it with `sudo ./uninstall-service.sh`; check status and logs with `systemctl status rustdesk-server-pro` / `journalctl -u rustdesk-server-pro -f`.

## Relay nodes and distributed deployment

### Relay nodes

A relay node is a machine running hbbr, plus a resident agent (relay-agent). hbbr never connects to hbbs, so the agent handles registration, heartbeats, config updates, and supervising the local hbbr process.

- **Registration**: the console's Devices page generates a one-time registration link (valid 24 hours by default, shown only once); on the relay host, run `relay-agent register --link <link>`. Registration uses an HMAC challenge-response, and the server returns the node id, the server keypair, and the initial config encrypted with AES-256-GCM. Treat the link as a credential — delete it once used.
- **Key validation**: the agent starts hbbr as `hbbr -p <port> -k -`, forcing client key validation (without `-k`, hbbr validates no keys at all); if the key file is missing, it refuses to start hbbr — a keyless relay is never served.
- **Heartbeat and config**: the agent reports status every 20 seconds (encrypted, then signed); the console can push the listen port and three speed limits (a port change restarts hbbr; a speed-limit-only change applies live), and can restart hbbr remotely. Deleting a node revokes it: the agent stops heartbeating, hbbr keeps serving.
- **Console view**: admins see a relay sub-table on the Devices page: online/offline (judged by the last heartbeat within 90 seconds), address, versions, sessions, and throughput. Address display priority: registered address > agent-reported public IP > heartbeat source IP.
- **Registration is not rotation**: registration only establishes management — it does not add the node to the relay rotation list, which comes solely from the main server's `RELAY_SERVERS` startup parameter (below). Admins can add or remove a node on its relay detail page with the "Add to rotation / Remove from rotation" button — one click takes effect immediately and updates server.env; deleting a node removes it from the rotation list too.
- **Relay command-line update**: the server never pushes binaries to relays; run `relay-agent update` on the relay host (add `--mirror` for acceleration mirrors) to download, verify, replace hbbr and relay-agent, and restart, with automatic rollback on failure and credentials/keys preserved. Older relay-agent builds have no such command and need one manual replacement first.

### Distributed deployment

One main server (hbbs + API + console) plus relay nodes spread across sites or VPS hosts:

1. Deploy the main server as usual.
2. On each relay host, install and register relay-agent per the "Relay deployment and updates" section below. The relay port must be reachable from both peers (default 21117 TCP, WebSocket at port +2; forward the port if behind NAT); the agent reaches the main server's API (default 21114) over an outbound connection, so registration and heartbeats work from behind NAT.
3. Add the relay addresses, comma-separated, to `RELAY_SERVERS` in the main server's `server.env` (public IPs or publicly resolvable domains; a port may be included, default 21117), then restart the server (rdsvc reads server.env only at service start — restart the service, not just hbbs).
4. Leave the client's relay field empty — there is no need to fill in relay addresses per client: hbbs picks one relay from the rotation list by the distance to both peers (round-robin without a GeoIP database) and hands it out. The client relay field holds a single address, and filling it in overrides the server's assignment and pins that relay; generated clients carry the main server's relay address, which likewise pins them to the main server.
5. Optional: for globally distributed relays, drop a MaxMind city database (`geoip-city.mmdb`) into the main server's directory (or point `RELAY_GEOIP_DB` at it) to enable nearest-relay selection (below); the startup log line `relay geo selection: enabled` confirms it.

Full steps and the registration/heartbeat protocol: the v36 section of [docs/DEPLOY-en.md](docs/DEPLOY-en.md) and [relayagent/README.md](relayagent/README.md).

### Relay deployment and updates

- **Deploy**: each platform has its own relay package (`vantdesk-relay-*`) with hbbr, relay-agent, and install scripts. Linux: unzip, run `install-relay.sh` (installs the `rustdesk-relay-agent` systemd service), then `relay-agent register --link <link>`, then `systemctl start rustdesk-relay-agent`. Windows: unzip, run `install-service.bat` (registers the `RustDeskRelayAgent` service), then `relay-agent.exe register --link <link>`, then `service.bat start`. ARM soft-routers use the linux-aarch64-musl relay package (hbbr and agent are both statically linked). Only the agent starts hbbr — never start hbbr directly with systemd or rdsvc, or two processes will fight over the port.
- **Update**: stop the agent service; download the relay package for the new version from the GitHub release; unzip it to a temp directory; copy the new hbbr and relay-agent over the package directory (`agent.json`, `relay.env`, `id_ed25519`, and logs stay untouched — no re-registration needed); start the service. Relayed sessions on that node drop for a few seconds. Check the release notes: some versions need no relay update at all, and when only the agent changed, swapping relay-agent alone is enough.

### Relay allocation logic

hbbs only hands out relay addresses — it counts no sessions and does no pairing; pairing happens in hbbr.

- **Candidate list**: the list comes only from the `--relay-servers` startup parameter (`RELAY_SERVERS`), comma-separated, read at hbbs startup; registered relay nodes do not join it automatically, and a hand edit needs an hbbs restart; adding or removing through the console updates server.env and the live list together, taking effect immediately.
- **Health checks**: with 2 or more relays, hbbs TCP-probes each one every 3 seconds (3-second timeout); only reachable relays enter the allocation list, and if all probes fail the previous list is kept, not cleared. With a single relay there is no probing — it is always used.
- **When it is assigned**: when a controller asks hbbs to punch a hole to a peer, hbbs picks one relay by both peers' public IPs and writes it into the punch-hole message forwarded to the controlled peer; if direct connection fails, both peers go to that relay to pair.
- **Selection policy** (several relays): with a GeoIP database loaded, hbbs picks the relay minimizing the summed great-circle distance to both peers; relays within 1.3× + 250 km of the best form a near set that is rotated through. Without a database, when a peer cannot be located (private addresses, etc.), or when no relay can be located, it falls back to plain round-robin.
- **Client-side precedence** (verified against the official client 1.5.0 source): a client's own relay setting wins; if empty, the client uses the address hbbs assigned; if that is empty too, it uses the ID server's address with port +1 (21117 by default — the main server's own relay). Generated clients and clients with a relay filled in use their own relay; when neither side has one set, hbbs's single assigned address makes both peers pair at the same relay.
- **LAN cases**: when the controlled peer is on the LAN, hbbs hands out the server's LAN address; when one side is on the LAN and the other is not, relay is forced.

## Docker deployment

```bash
docker run -d --name rustdesk-pro \
  -p 21114:21114 -p 21115:21115 -p 21116:21116 -p 21116:21116/udp \
  -p 21117:21117 -p 21118:21118 -p 21119:21119 \
  -v rustdesk-pro-data:/data \
  -e RELAY=<your-server-address> \
  ghcr.io/wirh/vantdesk:latest
```

The all-in-one image runs hbbs + hbbr together; the classic image (`ghcr.io/wirh/vantdesk-classic`) runs one service per container — use it with the `docker-compose.yml` at the repo root. Docker Hub publishes the same images: `tesx/vantdesk` and `tesx/vantdesk-classic`. See [docs/DEPLOY-en.md](docs/DEPLOY-en.md) for the full deployment guide.

Runtime data lives in the `/data` volume (all-in-one image) or the mounted directory (classic image). Images v46 and earlier wrote the data into `/usr/bin` inside the container; before upgrading to v46.1, copy the old data out following the migration steps in [docs/DEPLOY-en.md](docs/DEPLOY-en.md), or it is lost when the container is recreated.

## Build

```bash
git submodule update --init --recursive
cargo build --release
```

This produces hbbs, hbbr, and rustdesk-utils. The Windows service host lives in `winservice/` and is built with Go.

Upstream base for this fork: rustdesk-server commit `873230e` (hbbs 1.1.17-dev).

## License

[AGPL-3.0](LICENSE). Based on the official open-source RustDesk server — thanks to the RustDesk team.
